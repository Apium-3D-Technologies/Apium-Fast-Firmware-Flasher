use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::{CommandFactory, Parser, Subcommand};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use object::{
    Architecture, BinaryFormat, Object, elf,
    read::elf::{Dyn, ProgramHeader},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use afk::{VERSION, cli::Cli};

#[path = "xtask/blink.rs"]
mod blink;

const TARGETS: &[&str] = &[
    "x86_64-pc-windows-msvc",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "armv7-unknown-linux-musleabihf",
];

#[derive(Parser)]
struct Arguments {
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    Setup {
        #[arg(long)]
        target: Option<String>,
    },
    Build {
        #[arg(long)]
        target: Option<String>,
    },
    Bundle {
        #[arg(long)]
        target: Option<String>,
    },
    /// Build standalone test firmware. Pass -- --all, -- --list, or -- --CONTROLLER.
    BuildFirmware {
        #[arg(last = true)]
        targets: Vec<String>,
    },
    Dev {
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    Man {
        #[arg(long, default_value = "target/man")]
        out: PathBuf,
    },
    CheckTag {
        tag: String,
    },
    Verify {
        #[arg(long)]
        target: String,
        binary: PathBuf,
    },
    Smoke {
        #[arg(long)]
        target: String,
        binary: PathBuf,
    },
}

#[derive(Deserialize)]
struct Artifact {
    url: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    source_root: String,
    source: Artifact,
    upstream: BTreeMap<String, Artifact>,
}

struct Workspace {
    root: PathBuf,
    work: PathBuf,
    host: String,
    manifest: Manifest,
}

struct Helper {
    directory: PathBuf,
    source_archive: PathBuf,
    hashes: String,
}

fn main() -> Result<()> {
    let args = Arguments::parse();
    match args.action {
        Action::Man { out } => man_pages(&out),
        Action::BuildFirmware { targets } => blink::build(&targets),
        Action::CheckTag { tag } => {
            ensure!(
                tag == format!("v{VERSION}"),
                "Tag `{tag}` does not match Cargo version {VERSION}."
            );
            Ok(())
        }
        Action::Verify { target, binary } => {
            ensure!(
                TARGETS.contains(&target.as_str()),
                "Unsupported release target: {target}"
            );
            verify_binary(&binary, &target)
        }
        action => Workspace::new()?.run(action),
    }
}

impl Workspace {
    fn new() -> Result<Self> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let work = root.join("target").join("afk");
        fs::create_dir_all(&work)?;
        let host = output(Command::new("rustc").arg("-vV"))?
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .ok_or_else(|| anyhow!("Could not determine the Rust host triple."))?
            .to_owned();
        let manifest = toml::from_str(include_str!("../../resources/helpers.toml"))?;
        Ok(Self {
            root,
            work,
            host,
            manifest,
        })
    }

    fn run(&self, action: Action) -> Result<()> {
        match action {
            Action::Setup { target } => {
                let target = self.target(target)?;
                self.check_tools(&target, false)?;
                let helper = self.prepare(&target)?;
                println!("Prepared {} for {target}.", helper.directory.display());
            }
            Action::Build { target } => {
                let target = self.target(target)?;
                self.check_tools(&target, false)?;
                let helper = self.prepare(&target)?;
                let executable = self.build(&target, &helper)?;
                println!("{}", executable.display());
            }
            Action::Bundle { target } => {
                let target = self.target(target)?;
                self.check_tools(&target, false)?;
                let helper = self.prepare(&target)?;
                let executable = self.build(&target, &helper)?;
                self.smoke(&target, &executable, Some(&helper))?;
                let archive = self.package(&target, &executable, &helper)?;
                println!("{}", archive.display());
            }
            Action::Smoke { target, binary } => {
                let target = self.target(Some(target))?;
                ensure!(
                    target == self.target(None)?,
                    "Run this smoke test on a native {target} host."
                );
                verify_binary(&binary, &target)?;
                self.smoke(&target, &binary, None)?;
            }
            Action::Dev { args } => {
                let target = self.host.clone();
                let helper_target = self.target(None)?;
                let helper_target =
                    if target.ends_with("linux-gnu") || target.ends_with("linux-gnueabihf") {
                        helper_target
                    } else {
                        self.target(Some(target))?
                    };
                self.check_tools(&helper_target, true)?;
                let helper = self.prepare(&helper_target)?;
                let status = Command::new("cargo")
                    .current_dir(&self.root)
                    .env("AFK_AVRDUDE_DIR", &helper.directory)
                    .args(["run", "--locked", "--bin", "afk", "--"])
                    .args(args)
                    .status()?;
                if !status.success() {
                    std::process::exit(status.code().unwrap_or(1));
                }
            }
            _ => unreachable!("this action does not need build tools"),
        }
        Ok(())
    }

    fn target(&self, target: Option<String>) -> Result<String> {
        let host = &self.host;
        let target = target.unwrap_or_else(|| {
            if host.contains("linux") {
                if host.starts_with("armv7-") {
                    "armv7-unknown-linux-musleabihf".into()
                } else {
                    host.strip_suffix("-gnu")
                        .map_or_else(|| host.clone(), |stem| format!("{stem}-musl"))
                }
            } else {
                host.clone()
            }
        });
        ensure!(
            TARGETS.contains(&target.as_str()),
            "Unsupported release target: {target}"
        );
        ensure!(
            target.contains("linux") && (host.contains("linux") || host.ends_with("apple-darwin"))
                || target.ends_with("apple-darwin") && host.ends_with("apple-darwin")
                || target.ends_with("windows-msvc") && host.ends_with("windows-msvc")
                || self.windows_cross_build(&target),
            "Build this target on its operating system. GitHub Actions provides the full release matrix."
        );
        Ok(target)
    }

    fn windows_cross_build(&self, target: &str) -> bool {
        self.host.ends_with("apple-darwin") && target.ends_with("windows-msvc")
    }

    fn check_tools(&self, target: &str, dev: bool) -> Result<()> {
        if !dev {
            let installed = output(Command::new("rustup").args(["target", "list", "--installed"]))?;
            ensure!(
                installed.lines().any(|entry| entry == target),
                "Run `rustup target add {target}` for the pinned Rust toolchain."
            );
        }
        if target.contains("linux") {
            let zig = output(Command::new("zig").arg("version"))
                .context("Install Zig 0.15.2 for Linux musl builds.")?;
            ensure!(
                zig.trim() == "0.15.2",
                "Linux release builds use Zig 0.15.2, found {}.",
                zig.trim()
            );
            if !dev {
                let zigbuild = output(Command::new("cargo-zigbuild").arg("--version"))
                    .context("Install cargo-zigbuild 0.24.1 with `cargo install cargo-zigbuild --version 0.24.1 --locked`.")?;
                ensure!(
                    zigbuild.trim().ends_with(" 0.24.1"),
                    "Linux release builds use cargo-zigbuild 0.24.1."
                );
            }
        }
        if self.windows_cross_build(target) {
            output(Command::new("cargo").args(["xwin", "--version"])).context(
                "Install cargo-xwin and add it to PATH to cross-build Windows binaries.",
            )?;
        }
        Ok(())
    }

    fn prepare(&self, target: &str) -> Result<Helper> {
        let downloads = self.work.join("downloads");
        fs::create_dir_all(&downloads)?;
        let source_archive =
            downloads.join(format!("avrdude-{}-source.tar.gz", self.manifest.version));
        let cache = self.work.join("helpers");
        fs::create_dir_all(&cache)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(cache.join(format!("{target}.lock")))?;
        File::lock(&lock)?;
        download(&self.manifest.source, &source_archive)?;
        let directory = cache.join(format!("avrdude-{}-{target}", self.manifest.version));
        let executable = helper_name(target);
        let stamp = directory.join("sha256.txt");
        let script = if target.contains("windows") {
            include_bytes!("../../scripts/build-avrdude.ps1").as_slice()
        } else {
            include_bytes!("../../scripts/build-avrdude.sh").as_slice()
        };
        let build_key = format!(
            "{:x}",
            Sha256::digest(
                [
                    self.manifest.source.sha256.as_bytes(),
                    script,
                    include_bytes!("../../scripts/zig-cc.sh"),
                    include_bytes!("../../scripts/zig-ar.sh"),
                    include_bytes!("../../scripts/zig-ranlib.sh"),
                    self.manifest
                        .upstream
                        .get(target)
                        .map_or(&[] as &[u8], |artifact| artifact.sha256.as_bytes()),
                ]
                .concat()
            )
        );
        let checksum_file = |path: &Path| -> Result<String> {
            Ok(format!(
                "{build_key}\n{}  {executable}\n{}  avrdude.conf\n",
                sha(&path.join(executable))?,
                sha(&path.join("avrdude.conf"))?
            ))
        };
        if let Ok(expected) = fs::read_to_string(&stamp)
            && checksum_file(&directory).is_ok_and(|hashes| hashes == expected)
            && verify_binary(&directory.join(executable), target).is_ok()
        {
            return Ok(Helper {
                directory,
                source_archive,
                hashes: expected,
            });
        }

        let staging = tempfile::tempdir_in(&cache)?;
        let upstream_ok = if let Some(artifact) = self.manifest.upstream.get(target) {
            let extension = if artifact.url.ends_with(".zip") {
                "zip"
            } else {
                "tar.gz"
            };
            let archive = downloads.join(format!(
                "avrdude-{}-{target}.{extension}",
                self.manifest.version
            ));
            match download(artifact, &archive)
                .and_then(|()| unpack_helper(&archive, staging.path(), executable))
                .and_then(|()| verify_binary(&staging.path().join(executable), target))
            {
                Ok(()) => true,
                Err(error) if self.windows_cross_build(target) => {
                    return Err(error).context(
                        "The macOS-to-Windows build requires the verified prebuilt AVRDUDE package",
                    );
                }
                Err(error) => {
                    eprintln!("Building AVRDUDE from pinned source for {target}: {error:#}");
                    false
                }
            }
        } else {
            false
        };

        if !upstream_ok {
            ensure!(
                !self.windows_cross_build(target),
                "Missing a prebuilt AVRDUDE package for {target}."
            );
            let build = tempfile::tempdir_in(&self.work)?;
            tar::Archive::new(GzDecoder::new(File::open(&source_archive)?)).unpack(build.path())?;
            let script = self
                .root
                .join("scripts")
                .join(if target.contains("windows") {
                    "build-avrdude.ps1"
                } else {
                    "build-avrdude.sh"
                });
            let mut command = if target.contains("windows") {
                let mut command = Command::new("powershell.exe");
                command.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ]);
                command
            } else {
                Command::new("sh")
            };
            run(command
                .arg(script)
                .arg(build.path().join(&self.manifest.source_root))
                .arg(build.path().join("build"))
                .arg(staging.path())
                .arg(target))
            .context("Could not build AVRDUDE. Install CMake, a C compiler, Flex, and Bison.")?;
            let license = build
                .path()
                .join(&self.manifest.source_root)
                .join("COPYING");
            fs::copy(license, staging.path().join("LICENSE"))?;
        }
        if !staging.path().join("LICENSE").is_file() {
            let path = PathBuf::from(&self.manifest.source_root).join("COPYING");
            let mut archive = tar::Archive::new(GzDecoder::new(File::open(&source_archive)?));
            for entry in archive.entries()? {
                let mut entry = entry?;
                if entry.path()? == path {
                    copy_entry(&mut entry, &staging.path().join("LICENSE"))?;
                    break;
                }
            }
        }
        ensure!(
            staging.path().join("LICENSE").is_file(),
            "Missing AVRDUDE license."
        );
        verify_binary(&staging.path().join(executable), target)?;
        let hashes = checksum_file(staging.path())?;
        fs::write(staging.path().join("sha256.txt"), &hashes)?;
        if directory.exists() {
            fs::remove_dir_all(&directory)?;
        }
        fs::rename(staging.keep(), &directory)?;
        Ok(Helper {
            directory,
            source_archive,
            hashes,
        })
    }

    fn build(&self, target: &str, helper: &Helper) -> Result<PathBuf> {
        let mut cargo = Command::new("cargo");
        if self.windows_cross_build(target) {
            cargo.args(["xwin", "build"]);
        } else if target.contains("linux") {
            cargo.arg("zigbuild");
        } else {
            cargo.arg("build");
        }
        let outputs = env::var_os("CARGO_TARGET_DIR")
            .map(|path| self.root.join(path))
            .unwrap_or_else(|| self.work.join("build"));
        run(cargo
            .current_dir(&self.root)
            .env("AFK_AVRDUDE_DIR", &helper.directory)
            .args([
                "--locked",
                "--release",
                "--bin",
                "afk",
                "--target",
                target,
                "--target-dir",
            ])
            .arg(&outputs))?;
        let executable = outputs.join(target).join("release").join(afk_name(target));
        verify_binary(&executable, target)?;
        Ok(executable)
    }

    fn smoke(&self, target: &str, executable: &Path, helper: Option<&Helper>) -> Result<()> {
        if self.windows_cross_build(target) {
            eprintln!(
                "Verified PE architecture and DLL imports for {target}. Run the standalone smoke test on Windows."
            );
            return Ok(());
        }
        if target.contains("linux") && !self.host.contains("linux") {
            eprintln!(
                "Verified static linkage for {target}. Run the standalone smoke test on Linux."
            );
            return Ok(());
        }
        let temp = tempfile::tempdir_in(&self.work)?;
        let local = temp.path().join(afk_name(target));
        fs::copy(executable, &local)?;
        let native = self.host.split('-').next() == target.split('-').next();
        let emulator = match (native, target) {
            (true, _) => None,
            (false, "aarch64-unknown-linux-musl") => Some("qemu-aarch64-static"),
            (false, "armv7-unknown-linux-musleabihf") => Some("qemu-arm-static"),
            (false, "x86_64-unknown-linux-musl") => Some("qemu-x86_64-static"),
            _ => {
                eprintln!("Run the standalone smoke test on a native {target} host.");
                return Ok(());
            }
        };
        let command = |binary: &Path| {
            let mut command = if let Some(emulator) = emulator {
                let mut command = Command::new(emulator);
                command.arg(binary);
                command
            } else {
                Command::new(binary)
            };
            command.current_dir(temp.path());
            command
        };
        let version = output(command(&local).arg("--version"))?;
        ensure!(
            version.trim() == format!("afk {VERSION}"),
            "Packaged binary returned an unexpected version."
        );
        let boards = output(command(&local).args(["boards", "--json"]))?;
        let value: serde_json::Value = serde_json::from_str(&boards)?;
        ensure!(
            value["status"] == "ok",
            "Packaged CLI board smoke test failed."
        );
        if native {
            run(command(&local).arg("__helper-smoke-test"))?;
        } else {
            let helper = helper.context("The cross-target smoke test needs the AVRDUDE bundle")?;
            let helper_path = helper.directory.join(helper_name(target));
            let result = command(&helper_path)
                .arg("-C")
                .arg(helper.directory.join("avrdude.conf"))
                .args(["-N", "-p?"])
                .output()?;
            let output = [result.stdout, result.stderr].concat();
            ensure!(
                String::from_utf8_lossy(&output)
                    .to_ascii_lowercase()
                    .contains("atmega328p"),
                "Cross-target AVRDUDE smoke test failed."
            );
        }
        Ok(())
    }

    fn rust_notices(&self, target: &str, out: &Path) -> Result<()> {
        #[derive(Deserialize)]
        struct Metadata {
            packages: Vec<Package>,
        }

        #[derive(Deserialize)]
        struct Package {
            name: String,
            version: String,
            license: Option<String>,
            license_file: Option<PathBuf>,
            manifest_path: PathBuf,
            source: Option<String>,
        }

        let document = output(Command::new("cargo").current_dir(&self.root).args([
            "metadata",
            "--locked",
            "--format-version",
            "1",
            "--filter-platform",
            target,
        ]))?;
        let mut metadata: Metadata = serde_json::from_str(&document)?;
        metadata
            .packages
            .sort_by(|left, right| (&left.name, &left.version).cmp(&(&right.name, &right.version)));
        let mut index = String::new();
        for package in metadata
            .packages
            .into_iter()
            .filter(|package| package.source.is_some())
        {
            let dir = package
                .manifest_path
                .parent()
                .context("Missing Cargo package directory")?;
            let name = format!("{}-{}", package.name, package.version);
            let license = package
                .license
                .as_deref()
                .unwrap_or("See included license text");
            index.push_str(&format!(
                "{name} | {license} | https://crates.io/crates/{}/{}\n",
                package.name, package.version
            ));
            let notices = fs::read_dir(dir)?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.is_file()
                        && path
                            .file_name()
                            .and_then(OsStr::to_str)
                            .is_some_and(|filename| {
                                let prefix =
                                    filename.split(['-', '_', '.']).next().unwrap_or_default();
                                matches!(
                                    prefix.to_ascii_lowercase().as_str(),
                                    "license" | "licence" | "notice" | "copying" | "copyright"
                                )
                            })
                })
                .chain(package.license_file.map(|file| dir.join(file)));
            for path in notices {
                let folder = out.join("rust").join(&name);
                fs::create_dir_all(&folder)?;
                let leaf = path.file_name().context("Missing license file name")?;
                fs::copy(&path, folder.join(leaf))?;
            }
        }
        fs::write(out.join("rust-dependencies.txt"), index)?;
        Ok(())
    }

    fn package(&self, target: &str, executable: &Path, helper: &Helper) -> Result<PathBuf> {
        let out = self.root.join("dist");
        fs::create_dir_all(&out)?;
        let names = BundleNames::new(target);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.work.join(format!("package-{target}.lock")))?;
        File::lock(&lock)?;
        let assets = tempfile::tempdir_in(&out)?;
        let staging = assets.path();
        let package = staging.join("package");
        fs::create_dir(&package)?;
        let direct = if names.platform == "macos" {
            package.join(&names.binary)
        } else {
            staging.join(&names.binary)
        };
        let support = if names.platform == "macos" {
            build_app(executable, &direct)?;
            direct.join("Contents/Resources")
        } else {
            fs::copy(executable, &direct)?;
            fs::copy(executable, package.join(&names.binary))?;
            package.clone()
        };

        self.package_support(target, &support, helper)?;
        if names.platform == "macos" {
            run(Command::new("codesign")
                .args(["--force", "--sign", "-"])
                .arg(&direct))?;
            run(Command::new("codesign")
                .args(["--verify", "--strict"])
                .arg(&direct))?;
        }
        let archive = staging.join(&names.archive);
        let mut archive_file = File::create(&archive)?;
        if names.platform == "linux" {
            let compression = GzEncoder::new(&mut archive_file, Compression::default());
            let mut tar = tar::Builder::new(compression);
            tar.append_dir_all(&names.base, &package)?;
            tar.into_inner()?.finish()?;
        } else {
            let mut zip = zip::ZipWriter::new(&mut archive_file);
            zip_files(&mut zip, &package, &package)?;
            zip.finish()?;
        }
        drop(archive_file);

        if names.platform == "macos" {
            replace_app(&direct, &out.join(&names.binary), staging)?;
        } else {
            publish_asset(&direct, &out, &names.binary)?;
        }
        publish_asset(&archive, &out, &names.archive)?;
        Ok(out.join(&names.binary))
    }

    fn package_support(&self, target: &str, files: &Path, helper: &Helper) -> Result<()> {
        man_pages(&files.join("share/man/man1"))?;
        let licenses = files.join("licenses");
        fs::create_dir_all(&licenses)?;
        fs::copy(self.root.join("LICENSE"), licenses.join("afk.txt"))?;
        fs::copy(self.root.join("doc/NOTICE.md"), files.join("NOTICE.md"))?;
        self.rust_notices(target, &licenses)?;
        fs::copy(
            helper.directory.join("LICENSE"),
            licenses.join("avrdude.txt"),
        )?;
        fs::copy(
            &helper.source_archive,
            files.join(format!("avrdude-{}-source.tar.gz", self.manifest.version)),
        )?;
        let (_, payload_hashes) = helper
            .hashes
            .split_once('\n')
            .context("Missing helper checksums")?;
        fs::write(files.join("AVRDUDE-SHA256.txt"), payload_hashes)?;
        let guides = files.join("share/doc/afk");
        fs::create_dir_all(&guides)?;
        for name in [
            "offsets.md",
            "architectures.md",
            "permissions.md",
            "hardware-validation.md",
        ] {
            fs::copy(self.root.join("doc").join(name), guides.join(name))?;
        }
        Ok(())
    }
}

struct BundleNames {
    platform: &'static str,
    base: String,
    binary: String,
    archive: String,
}

impl BundleNames {
    fn new(target: &str) -> Self {
        let arch = target.split('-').next().expect("target architecture");
        let (platform, extension, archive_extension) = if target.ends_with("windows-msvc") {
            ("windows", "exe", "zip")
        } else if target.ends_with("apple-darwin") {
            ("macos", "app", "app.zip")
        } else {
            ("linux", "bin", "tar.gz")
        };
        let base = format!("apium_afk_{platform}_{arch}");
        let binary = format!("{base}.{extension}");
        let archive = format!("{base}.{archive_extension}");
        Self {
            platform,
            base,
            binary,
            archive,
        }
    }
}

fn build_app(executable: &Path, bundle: &Path) -> Result<()> {
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(contents.join("Resources"))?;
    fs::copy(executable, macos.join("afk"))?;
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>afk</string>
  <key>CFBundleIdentifier</key><string>com.apium.afk</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>AFK</string>
  <key>CFBundleDisplayName</key><string>AFK - Apium Flashing Kit</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{VERSION}</string>
  <key>CFBundleVersion</key><string>{VERSION}</string>
  <key>LSUIElement</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>afk uses Terminal to display its interactive firmware uploader.</string>
</dict>
</plist>
"#
        ),
    )?;
    Ok(())
}

fn replace_app(staged: &Path, destination: &Path, staging: &Path) -> Result<()> {
    let previous = staging.join("previous.app");
    if destination.exists() {
        fs::rename(destination, &previous)?;
    }
    if let Err(error) = fs::rename(staged, destination) {
        if previous.exists() {
            fs::rename(&previous, destination)
                .context("Could not restore the previous macOS app")?;
        }
        return Err(error).context("Could not install the staged macOS app in dist");
    }
    Ok(())
}

fn publish_asset(staged: &Path, out: &Path, name: &str) -> Result<()> {
    let checksum = sha(staged)?;
    fs::rename(staged, out.join(name))?;
    let mut stamp = tempfile::NamedTempFile::new_in(out)?;
    writeln!(stamp, "{checksum}  {name}")?;
    stamp.persist(out.join(format!("{name}.sha256")))?;
    Ok(())
}

fn afk_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "afk.exe"
    } else {
        "afk"
    }
}

fn helper_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "avrdude.exe"
    } else {
        "avrdude"
    }
}

fn man_pages(out: &Path) -> Result<()> {
    fn recurse(command: clap::Command, name: String, out: &Path) -> Result<()> {
        let children: Vec<_> = command
            .get_subcommands()
            .filter(|subcommand| !subcommand.is_hide_set() && subcommand.get_name() != "help")
            .cloned()
            .collect();
        let mut page = File::create(out.join(format!("{name}.1")))?;
        clap_mangen::Man::new(command.display_name(&name))
            .title(&name)
            .source(format!("afk {VERSION}"))
            .manual("User Commands")
            .render(&mut page)?;
        if name == "afk" {
            writeln!(
                page,
                r".SH SEE ALSO
.BR afk-detect (1),
.BR afk-flash (1),
.BR afk-alias (1),
.BR afk-guide (1)"
            )?;
        } else {
            writeln!(
                page,
                r".SH SEE ALSO
.BR afk (1),
.BR afk-guide (1)"
            )?;
        }
        for child in children {
            let child_name = format!("{name}-{}", child.get_name());
            recurse(child, child_name, out)?;
        }
        Ok(())
    }
    fs::create_dir_all(out)?;
    let mut cli = Cli::command();
    cli.build();
    recurse(cli, "afk".into(), out)
}

fn sha(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

fn download(artifact: &Artifact, path: &Path) -> Result<()> {
    if sha(path).is_ok_and(|digest| digest == artifact.sha256) {
        return Ok(());
    }
    let directory = path.parent().context("Missing download directory")?;
    let temporary = tempfile::NamedTempFile::new_in(directory)?;
    run(Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "2",
            "--connect-timeout",
            "20",
            "--max-time",
            "180",
            "--output",
        ])
        .arg(temporary.path())
        .arg(&artifact.url))?;
    let digest = sha(temporary.path())?;
    ensure!(
        digest == artifact.sha256,
        "Checksum mismatch for {}. Expected {}, received {digest}.",
        artifact.url,
        artifact.sha256
    );
    temporary.persist(path)?;
    Ok(())
}

fn unpack_helper(archive: &Path, out: &Path, executable: &str) -> Result<()> {
    let name = |path: &Path| match path.file_name().and_then(OsStr::to_str) {
        Some(file) if file == executable => Some(executable),
        Some("avrdude.conf") => Some("avrdude.conf"),
        Some("COPYING" | "LICENSE.txt" | "LICENSE") => Some("LICENSE"),
        _ => None,
    };
    let input = File::open(archive)?;
    if archive.extension() == Some(OsStr::new("zip")) {
        let mut zip = zip::ZipArchive::new(input)?;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index)?;
            if entry.is_file()
                && let Some(file) = entry.enclosed_name().and_then(name)
            {
                copy_entry(&mut entry, &out.join(file))?;
            }
        }
    } else {
        for entry in tar::Archive::new(GzDecoder::new(input)).entries()? {
            let mut entry = entry?;
            if entry.header().entry_type().is_file()
                && let Some(file) = name(&entry.path()?)
            {
                copy_entry(&mut entry, &out.join(file))?;
            }
        }
    }
    for file in [executable, "avrdude.conf"] {
        ensure!(
            out.join(file).is_file(),
            "Missing {file} in upstream archive."
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(out.join(executable), fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn copy_entry(input: &mut impl Read, destination: &Path) -> Result<()> {
    ensure!(
        !destination.exists(),
        "Duplicate {} in upstream archive.",
        destination.display()
    );
    io::copy(input, &mut File::create(destination)?)?;
    Ok(())
}

fn zip_files(zip: &mut zip::ZipWriter<&mut File>, base: &Path, directory: &Path) -> Result<()> {
    let mut entries = fs::read_dir(directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            zip_files(zip, base, &path)?;
        } else {
            let path_name = path
                .strip_prefix(base)?
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let options = zip::write::FileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            #[cfg(unix)]
            let options = {
                use std::os::unix::fs::PermissionsExt;
                options.unix_permissions(path.metadata()?.permissions().mode())
            };
            zip.start_file(path_name, options)?;
            io::copy(&mut File::open(path)?, zip)?;
        }
    }
    Ok(())
}

fn verify_binary(path: &Path, target: &str) -> Result<()> {
    let bytes = fs::read(path)?;
    let object = object::File::parse(bytes.as_slice())?;
    let arch = if target.starts_with("aarch64") {
        Architecture::Aarch64
    } else if target.starts_with("armv7") {
        Architecture::Arm
    } else {
        Architecture::X86_64
    };
    let format = if target.contains("windows") {
        BinaryFormat::Pe
    } else if target.contains("apple") {
        BinaryFormat::MachO
    } else {
        BinaryFormat::Elf
    };
    ensure!(
        object.architecture() == arch && object.format() == format,
        "{} does not match {target}.",
        path.display()
    );

    match &object {
        object::File::Elf32(elf_file) => {
            let elf = elf_file.endian();
            for header in elf_file.elf_program_headers() {
                ensure!(
                    header.p_type(elf) != elf::PT_INTERP,
                    "{} requests a Linux dynamic loader.",
                    path.display()
                );
                if let Some(entries) = header.dynamic(elf, bytes.as_slice())? {
                    ensure!(
                        !entries
                            .iter()
                            .any(|entry| entry.d_tag(elf) == elf::DT_NEEDED),
                        "{} requires a Linux shared library.",
                        path.display()
                    );
                }
            }
        }
        object::File::Elf64(elf_file) => {
            let elf = elf_file.endian();
            for header in elf_file.elf_program_headers() {
                ensure!(
                    header.p_type(elf) != elf::PT_INTERP,
                    "{} requests a Linux dynamic loader.",
                    path.display()
                );
                if let Some(entries) = header.dynamic(elf, bytes.as_slice())? {
                    ensure!(
                        !entries
                            .iter()
                            .any(|entry| entry.d_tag(elf) == elf::DT_NEEDED),
                        "{} requires a Linux shared library.",
                        path.display()
                    );
                }
            }
        }
        object::File::Pe64(_) => {
            for import in object.imports()? {
                let name = String::from_utf8_lossy(import?.library()).to_ascii_lowercase();
                ensure!(
                    system_dll(&name),
                    "{} imports non-system Windows library {name}.",
                    path.display()
                );
            }
        }
        object::File::MachO64(_) => {
            let linked = output(Command::new("otool").arg("-L").arg(path))?;
            for line in linked.lines().skip(1) {
                let library = line.trim();
                ensure!(
                    library.starts_with("/usr/lib/") || library.starts_with("/System/Library/"),
                    "{} imports non-system macOS library {library}.",
                    path.display()
                );
            }
        }
        _ => bail!("Unexpected binary format for {}.", path.display()),
    }
    Ok(())
}

fn system_dll(name: &str) -> bool {
    name.starts_with("api-ms-win-core-")
        || name.starts_with("api-ms-win-crt-")
        || name.starts_with("ext-ms-win-")
        || matches!(
            name,
            "advapi32.dll"
                | "bcrypt.dll"
                | "bcryptprimitives.dll"
                | "cfgmgr32.dll"
                | "comctl32.dll"
                | "comdlg32.dll"
                | "crypt32.dll"
                | "dwmapi.dll"
                | "gdi32.dll"
                | "hid.dll"
                | "iphlpapi.dll"
                | "kernel32.dll"
                | "kernelbase.dll"
                | "msvcrt.dll"
                | "ntdll.dll"
                | "ole32.dll"
                | "oleaut32.dll"
                | "psapi.dll"
                | "rpcrt4.dll"
                | "secur32.dll"
                | "setupapi.dll"
                | "shell32.dll"
                | "shlwapi.dll"
                | "ucrtbase.dll"
                | "user32.dll"
                | "userenv.dll"
                | "version.dll"
                | "winmm.dll"
                | "winusb.dll"
                | "ws2_32.dll"
        )
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("Could not run {:?}", command.get_program()))?;
    ensure!(
        status.success(),
        "{:?} returned {status}.",
        command.get_program()
    );
    Ok(())
}

fn output(command: &mut Command) -> Result<String> {
    let result = command
        .output()
        .with_context(|| format!("Could not run {:?}", command.get_program()))?;
    ensure!(
        result.status.success(),
        "{:?} returned {}. {}",
        command.get_program(),
        result.status,
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(String::from_utf8(result.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_names_match_all_six_targets() {
        let expected = [
            (
                "apium_afk_windows_x86_64.exe",
                "apium_afk_windows_x86_64.zip",
            ),
            (
                "apium_afk_macos_x86_64.app",
                "apium_afk_macos_x86_64.app.zip",
            ),
            (
                "apium_afk_macos_aarch64.app",
                "apium_afk_macos_aarch64.app.zip",
            ),
            (
                "apium_afk_linux_x86_64.bin",
                "apium_afk_linux_x86_64.tar.gz",
            ),
            (
                "apium_afk_linux_aarch64.bin",
                "apium_afk_linux_aarch64.tar.gz",
            ),
            ("apium_afk_linux_armv7.bin", "apium_afk_linux_armv7.tar.gz"),
        ];
        for (target, (binary, archive)) in TARGETS.iter().zip(expected) {
            let names = BundleNames::new(target);
            assert_eq!(names.binary, binary);
            assert_eq!(names.archive, archive);
        }
    }
}
