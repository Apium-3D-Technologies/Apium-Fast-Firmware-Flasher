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
use clap::{Args, CommandFactory, Parser, Subcommand};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use object::{
    Architecture, BinaryFormat, Object, elf,
    read::elf::{Dyn, ProgramHeader},
    read::macho::MachHeader,
};
use serde::Deserialize;

use fff::{DESCRIPTION, DISPLAY_NAME, NAME, VERSION, checksum, release_manifest as release};

#[path = "xtask/blink.rs"]
mod blink;
#[path = "xtask/dev.rs"]
mod dev;
#[path = "xtask/macos_sdk.rs"]
mod macos_sdk;
#[path = "xtask/profile.rs"]
mod profile;

const TARGETS: &[&str] = &[
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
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

#[derive(Args)]
struct ReleaseTargets {
    /// Select a Rust target triple (defaults to the host's release target).
    #[arg(long)]
    target: Option<String>,
    /// Select all supported release targets.
    #[arg(long, conflicts_with = "target")]
    all: bool,
}

#[derive(Subcommand)]
enum Action {
    /// Check a source-only checkout that excludes developer documentation.
    CheckClean,
    Setup {
        #[arg(long, conflicts_with_all = ["app_only", "target", "nodebug", "debug"])]
        firmware_only: bool,
        #[arg(long)]
        app_only: bool,
        #[arg(long)]
        target: Option<String>,
        /// Persist space-saving development builds without debug info or incremental caches.
        #[arg(long, conflicts_with = "debug")]
        nodebug: bool,
        /// Restore the default development profile with debug info and incremental caches.
        #[arg(long)]
        debug: bool,
    },
    Build {
        #[command(flatten)]
        targets: ReleaseTargets,
        /// Select an OS, architecture, or OS-architecture pair and copy the builds to dist.
        #[arg(long, conflicts_with_all = ["target", "all"])]
        select: Option<String>,
    },
    /// Build and install the native release executable for the current user.
    Install,
    /// Remove locally installed FFF commands from user directories.
    Uninstall {
        /// Show which commands would be removed without changing them.
        #[arg(long)]
        dry_run: bool,
    },
    Bundle {
        #[command(flatten)]
        targets: ReleaseTargets,
        /// Defer the checksum manifest until all CI artifacts have been downloaded.
        #[arg(long)]
        skip_checksums: bool,
    },
    /// Refresh dist/checksums.json for the locally available downloads.
    Checksums,
    /// Stage the versioned downloads in dist/release and print release notes to stdout.
    PrepareRelease {
        repository_url: String,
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
    /// Print the runtime FFF help for an optional command path.
    CliHelp {
        #[arg(last = true, value_name = "COMMAND")]
        command: Vec<OsString>,
    },
    /// Generate the FFF manuals from the same command definitions as the CLI help.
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
    dependencies: BTreeMap<String, Artifact>,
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
        Action::Man { out } => {
            fff::manpages::generate(&out)?;
            println!("Generated FFF man pages in {}.", out.display());
            Ok(())
        }
        Action::CliHelp { command } => {
            let args = ["fff", "help"]
                .map(OsString::from)
                .into_iter()
                .chain(command);
            fff::cli::Cli::command().get_matches_from(args);
            Ok(())
        }
        Action::BuildFirmware { targets } => blink::build(&targets),
        Action::Checksums => refresh_dist_checksums(),
        Action::PrepareRelease { repository_url } => {
            let repository_url = repository_url.trim_end_matches('/');
            let download_base = format!("{repository_url}/releases/download/v{VERSION}");
            let manifest = prepare_release(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("dist"),
                &download_base,
            )?;
            print_release_notes(&manifest, &download_base);
            Ok(())
        }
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
        let work = root.join("target").join("fff");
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
            Action::CheckClean => self.check_clean()?,
            Action::Setup {
                firmware_only,
                app_only,
                target,
                nodebug,
                debug,
            } => {
                if !firmware_only {
                    let all_release_targets = target.is_none() && self.host.contains("linux");
                    let target = self.target(target)?;
                    let rust_targets = if all_release_targets {
                        TARGETS
                    } else {
                        &[target.as_str()]
                    };
                    run(Command::new("rustup")
                        .args(["target", "add"])
                        .args(rust_targets))?;
                    if all_release_targets || self.macos_cross_build(&target) {
                        let sdk = macos_sdk::setup(&self.root)?;
                        println!("Prepared macOS SDK at {}.", sdk.display());
                    }
                    self.check_tools(&target, false)?;
                    let helper = self.prepare(&target)?;
                    if nodebug || debug {
                        profile::save(&self.root, nodebug)?;
                    }
                    println!("Prepared {} for {target}.", helper.directory.display());
                    println!("Development profile: {}.", profile::current(&self.root)?);
                }
                if !app_only {
                    blink::setup()?;
                }
            }
            Action::Build { targets, select } => {
                let native_target = self.target(None).ok();
                for target in self.release_targets(targets, select.as_deref())? {
                    let helper = self.prepare(&target)?;
                    let executable = self.build(&target, &helper)?;
                    self.publish_executable(&executable)?;
                    if native_target.as_deref() == Some(target.as_str()) {
                        self.copy_root_executable(&executable)?;
                    }
                }
            }
            Action::Install => {
                let target = self.target(None)?;
                self.check_tools(&target, false)?;
                let helper = self.prepare(&target)?;
                let executable = self.build(&target, &helper)?;
                self.install(&target, &executable)?;
            }
            Action::Uninstall { dry_run } => {
                let target = self.target(None)?;
                let release = self
                    .release_outputs()
                    .join(BundleNames::new(&target).executable);
                let dev_dir = env::var_os("CARGO_TARGET_DIR")
                    .map(|path| self.root.join(path))
                    .unwrap_or_else(|| self.root.join("target"))
                    .join(&self.host);
                dev::uninstall(&release, &dev_dir, dry_run)?;
            }
            Action::Bundle {
                targets,
                skip_checksums,
            } => {
                for target in self.release_targets(targets, None)? {
                    let helper = self.prepare(&target)?;
                    let executable = self.build(&target, &helper)?;
                    self.smoke(&target, &executable, Some(&helper))?;
                    if self.windows_cross_build(&target) {
                        self.publish_executable(&executable)?;
                        if !skip_checksums {
                            refresh_dist_checksums()?;
                        }
                        eprintln!("Run `task bundle` on Windows to build the MSI.");
                        continue;
                    }
                    let binary = self.package(&target, &executable, &helper, skip_checksums)?;
                    println!("{}", binary.display());
                }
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
                let profile = profile::current(&self.root)?;
                let build = Command::new("cargo")
                    .current_dir(&self.root)
                    .env("FFF_AVRDUDE_DIR", &helper.directory)
                    .args([
                        "build",
                        "--locked",
                        "--profile",
                        profile,
                        "--bin",
                        "fff",
                        "--target",
                        &self.host,
                        "--message-format=json-render-diagnostics",
                    ])
                    .stderr(Stdio::inherit())
                    .output()?;
                ensure!(build.status.success(), "Development build failed.");
                let executable = dev::executable(&build.stdout)?;
                self.copy_root_executable(&executable)?;
                dev::install(&executable)?;
                let status = Command::new(&executable)
                    .current_dir(&self.root)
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

    fn release_targets(
        &self,
        selection: ReleaseTargets,
        select: Option<&str>,
    ) -> Result<Vec<String>> {
        let targets = if selection.all || select.is_some() {
            let (selected, option) = if let Some(selector) = select {
                (
                    select_release_targets(selector)?,
                    format!("--select {selector}"),
                )
            } else {
                (TARGETS.to_vec(), "--all".into())
            };
            selected
                .into_iter()
                .map(|target| {
                    self.target(Some(target.to_owned())).with_context(|| {
                        format!(
                            "Cannot build {target} on {} with {option}. Use Linux or WSL with the cross-build tools.",
                            self.host
                        )
                    })
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![self.target(selection.target)?]
        };
        for target in &targets {
            self.check_tools(target, false)?;
        }
        Ok(targets)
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
                || self.windows_cross_build(&target)
                || self.macos_cross_build(&target),
            "Build this target on its operating system. GitHub Actions provides the full release matrix."
        );
        Ok(target)
    }

    fn windows_cross_build(&self, target: &str) -> bool {
        target.ends_with("windows-msvc")
            && (self.host.contains("linux") || self.host.ends_with("apple-darwin"))
    }

    fn macos_cross_build(&self, target: &str) -> bool {
        target.ends_with("apple-darwin") && self.host.contains("linux")
    }

    fn check_tools(&self, target: &str, dev: bool) -> Result<()> {
        if !dev {
            let installed = output(Command::new("rustup").args(["target", "list", "--installed"]))?;
            ensure!(
                installed.lines().any(|entry| entry == target),
                "Run `rustup target add {target}` for the pinned Rust toolchain."
            );
        }
        if target.contains("linux") || self.macos_cross_build(target) {
            let zig = output(Command::new("zig").arg("version"))
                .context("Install Zig 0.15.2 for cross-platform builds.")?;
            ensure!(
                zig.trim() == "0.15.2",
                "Zig release builds use version 0.15.2, found {}.",
                zig.trim()
            );
            if !dev {
                let zigbuild = output(Command::new("cargo-zigbuild").arg("--version"))
                    .context("Install cargo-zigbuild 0.24.1 with `cargo install cargo-zigbuild --version 0.24.1 --locked`.")?;
                ensure!(
                    zigbuild.trim().ends_with(" 0.24.1"),
                    "Zig release builds use cargo-zigbuild 0.24.1."
                );
            }
        }
        if self.macos_cross_build(target) {
            macos_sdk::resolve(&self.root)?;
            output(Command::new("rcodesign").arg("--version"))
                .context("Install rcodesign to sign macOS bundles on Linux.")?;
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
        let build_key = checksum::sha256(
            [
                self.manifest.source.sha256.as_bytes(),
                script,
                self.manifest
                    .dependencies
                    .values()
                    .flat_map(|a| a.sha256.as_bytes().iter().copied())
                    .collect::<Vec<_>>()
                    .as_slice(),
                include_bytes!("../../scripts/zig-cc.sh"),
                include_bytes!("../../scripts/zig-cxx.sh"),
                include_bytes!("../../scripts/zig-ar.sh"),
                include_bytes!("../../scripts/zig-ranlib.sh"),
                self.manifest
                    .upstream
                    .get(target)
                    .map_or(&[] as &[u8], |artifact| artifact.sha256.as_bytes()),
            ]
            .concat(),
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
                        "Cross-building Windows requires the verified prebuilt AVRDUDE package",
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
            if !target.contains("windows") {
                command.env("FFF_AVR_DEPS", self.native_sources()?);
            }
            if self.macos_cross_build(target) {
                command.env("SDKROOT", macos_sdk::resolve(&self.root)?);
            }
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

    fn release_outputs(&self) -> PathBuf {
        env::var_os("CARGO_TARGET_DIR")
            .map(|path| self.root.join(path))
            .unwrap_or_else(|| self.work.join("build"))
    }

    fn build(&self, target: &str, helper: &Helper) -> Result<PathBuf> {
        let mut cargo = Command::new("cargo");
        let windows_cross_build = self.windows_cross_build(target);
        if windows_cross_build {
            cargo.args(["xwin", "rustc"]);
        } else if target.contains("linux") || self.macos_cross_build(target) {
            cargo.arg("zigbuild");
        } else {
            cargo.arg("build");
        }
        if self.macos_cross_build(target) {
            cargo
                .env("MACOSX_DEPLOYMENT_TARGET", "11.0")
                .env("SDKROOT", macos_sdk::resolve(&self.root)?);
            // Zig leaves no room for rcodesign to add LC_CODE_SIGNATURE on x86_64.
            cargo.env(
                format!(
                    "CARGO_TARGET_{}_RUSTFLAGS",
                    target.replace('-', "_").to_uppercase()
                ),
                "-C link-arg=-Wl,-headerpad,0x1000",
            );
        }
        let outputs = self.release_outputs();
        cargo
            .current_dir(&self.root)
            .env("FFF_AVRDUDE_DIR", &helper.directory)
            .args([
                "--locked",
                "--release",
                "--bin",
                "fff",
                "--target",
                target,
                "--target-dir",
            ])
            .arg(&outputs);
        if windows_cross_build {
            // The MSVC runtime libraries from xwin reference PDBs it does not ship.
            cargo.args(["--", "-Clink-arg=/ignore:4099"]);
        }
        run(&mut cargo)?;
        let cargo_executable = outputs.join(target).join("release").join(fff_name(target));
        verify_binary(&cargo_executable, target)?;
        let executable = outputs.join(BundleNames::new(target).executable);
        copy_executable(&cargo_executable, &executable)?;
        Ok(executable)
    }

    fn copy_root_executable(&self, executable: &Path) -> Result<()> {
        let destination = self.root.join(NAME);
        copy_executable(executable, &destination)
            .with_context(|| format!("Could not update {}.", destination.display()))
    }

    fn publish_executable(&self, executable: &Path) -> Result<()> {
        let out = self.root.join("dist");
        fs::create_dir_all(&out)?;
        let _lock = dist_lock(&self.work)?;
        let name = executable.file_name().context("Missing executable name")?;
        let destination = out.join(name);
        copy_executable(executable, &destination)
            .with_context(|| format!("Could not replace {}", destination.display()))?;
        if out.join("checksums.json").try_exists()? {
            write_checksums(&out)?;
        }
        println!("{}", destination.display());
        Ok(())
    }

    fn install(&self, target: &str, executable: &Path) -> Result<()> {
        if let Some(command) = dev::release_destination(fff_name(target))? {
            let directory = command
                .parent()
                .context("Installation destination has no parent directory")?;
            fs::create_dir_all(directory)
                .with_context(|| format!("Could not create {}.", directory.display()))?;
            copy_executable(executable, &command)
                .with_context(|| format!("Could not update {}.", command.display()))?;
            dev::record_copy(executable, &command)?;
            println!("Installed FFF to {}.", command.display());
            return Ok(());
        }
        let command = dev::installer_destination()?;
        if cfg!(windows) {
            run(Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(self.root.join("scripts/install.ps1"))
                .arg("-LocalBinary")
                .arg(executable))
        } else {
            run(Command::new("bash")
                .arg(self.root.join("scripts/install.sh"))
                .arg("--local-binary")
                .arg(executable))
        }?;
        dev::record_copy(executable, &command)
    }

    fn smoke(&self, target: &str, executable: &Path, helper: Option<&Helper>) -> Result<()> {
        if self.windows_cross_build(target) {
            eprintln!(
                "Verified PE architecture and DLL imports for {target}. Run the standalone smoke test on Windows."
            );
            return Ok(());
        }
        if self.macos_cross_build(target) {
            eprintln!("Verified Mach-O architecture and libraries for {target}.");
            return Ok(());
        }
        if target.contains("linux") && !self.host.contains("linux") {
            eprintln!(
                "Verified static linkage for {target}. Run the standalone smoke test on Linux."
            );
            return Ok(());
        }
        let temp = tempfile::tempdir_in(&self.work)?;
        let local = temp.path().join(fff_name(target));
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
            version.trim() == format!("fff {VERSION}"),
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

    fn package(
        &self,
        target: &str,
        executable: &Path,
        helper: &Helper,
        skip_checksums: bool,
    ) -> Result<PathBuf> {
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
            copy_executable(executable, &direct)?;
            let filename = if names.platform == "windows" {
                fff_name(target)
            } else {
                &names.binary
            };
            copy_executable(executable, &package.join(filename))?;
            package.clone()
        };

        self.package_support(target, &support, helper)?;
        if names.platform == "macos" {
            if self.macos_cross_build(target) {
                run(Command::new("rcodesign").arg("sign").arg(&direct))?;
            } else {
                run(Command::new("codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(&direct))?;
                run(Command::new("codesign")
                    .args(["--verify", "--strict"])
                    .arg(&direct))?;
            }
        }
        let archive = staging.join(&names.archive);
        if names.platform == "windows" {
            let wix_arch = if names.arch == "arm64" {
                "arm64"
            } else {
                "x64"
            };
            self.build_windows_msi(&package, &archive, staging, wix_arch)?;
        } else if names.platform == "linux" {
            let compression = GzEncoder::new(File::create(&archive)?, Compression::default());
            let mut tar = tar::Builder::new(compression);
            tar.append_dir_all(&names.base, &package)?;
            tar.into_inner()?.finish()?;
        } else {
            let mut zip = zip::ZipWriter::new(File::create(&archive)?);
            zip_files(&mut zip, &package, &package)?;
            zip.finish()?;
        }

        let _dist_lock = dist_lock(&self.work)?;
        let binary = out.join(&names.binary);
        if names.platform == "macos" {
            copy_executable(
                &direct.join("Contents/MacOS").join(NAME),
                &out.join(&names.executable),
            )?;
            replace_directory(&direct, &binary, staging)?;
        } else {
            fs::rename(&direct, &binary)?;
        }
        fs::rename(&archive, out.join(&names.archive))?;
        if !skip_checksums {
            write_checksums(&out)?;
        }
        Ok(binary)
    }

    fn build_windows_msi(
        &self,
        payload: &Path,
        msi: &Path,
        staging: &Path,
        arch: &str,
    ) -> Result<()> {
        let branding = self.root.join("resources/package/windows");
        let license = fs::read_to_string(self.root.join("LICENSE"))?;
        let mut rtf = String::from(r"{\rtf1\ansi{\fonttbl{\f0 Segoe UI;}}\f0\fs20 ");
        for line in license.lines() {
            rtf.push_str(
                &line
                    .replace('\\', r"\\")
                    .replace('{', r"\{")
                    .replace('}', r"\}"),
            );
            rtf.push_str("\\par\n");
        }
        rtf.push('}');
        let license_rtf = staging.join("license.rtf");
        fs::write(&license_rtf, rtf)?;
        fs::write(payload.join("fff-installation-msi"), "msi-v1\n")?;

        run(Command::new("wix")
            .current_dir(&self.root)
            .args(["build", "-arch", arch, "-ext", "WixToolset.UI.wixext"])
            .arg("-d")
            .arg(format!("Version={VERSION}"))
            .arg("-d")
            .arg(format!("LicenseRtf={}", license_rtf.display()))
            .arg("-b")
            .arg(format!("Branding={}", branding.display()))
            .arg("-b")
            .arg(format!("Payload={}", payload.display()))
            .arg(branding.join("fff.wxs"))
            .arg("-o")
            .arg(msi))
        .context("Building the Windows MSI requires WiX and its UI extension. See doc/How to Build - Windows.md.")
    }

    fn check_clean(&self) -> Result<()> {
        fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
            fs::create_dir_all(destination)?;
            for entry in fs::read_dir(source)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    copy_tree(&entry.path(), &destination.join(entry.file_name()))?;
                } else if kind.is_file() {
                    fs::copy(entry.path(), destination.join(entry.file_name()))?;
                }
            }
            Ok(())
        }
        let checkout = tempfile::tempdir_in(&self.work)?;
        for name in [
            "Cargo.toml",
            "Cargo.lock",
            "build.rs",
            "rust-toolchain.toml",
        ] {
            fs::copy(self.root.join(name), checkout.path().join(name))?;
        }
        for name in ["src", "resources", "scripts", ".cargo"] {
            copy_tree(&self.root.join(name), &checkout.path().join(name))?;
        }
        run(Command::new("cargo")
            .current_dir(checkout.path())
            .env_remove("FFF_AVRDUDE_DIR")
            .env_remove("AFK_AVRDUDE_DIR")
            .args([
                "check",
                "--offline",
                "--locked",
                "--profile",
                "nodebug",
                "--all-features",
                "--target-dir",
            ])
            .arg(self.root.join("target")))?;
        println!("Source-only checkout builds without doc/");
        Ok(())
    }

    fn dependency_archive(&self, name: &str, artifact: &Artifact) -> Result<PathBuf> {
        let extension = if artifact.url.ends_with(".bz2") {
            "tar.bz2"
        } else {
            "tar.gz"
        };
        let directory = self.work.join("downloads");
        fs::create_dir_all(&directory)?;
        let archive = directory.join(format!("{name}-{}.{extension}", artifact.sha256));
        download(artifact, &archive)?;
        Ok(archive)
    }

    fn native_sources(&self) -> Result<PathBuf> {
        let source = tempfile::tempdir_in(&self.work)?;
        for (name, artifact) in &self.manifest.dependencies {
            let archive = self.dependency_archive(name, artifact)?;
            let out = source.path().join(name);
            fs::create_dir_all(&out)?;
            run(Command::new("tar")
                .arg("-xf")
                .arg(archive)
                .arg("-C")
                .arg(&out)
                .arg("--strip-components=1"))?;
        }
        Ok(source.keep())
    }

    fn package_support(&self, target: &str, files: &Path, helper: &Helper) -> Result<()> {
        fff::manpages::generate_for_package(
            &files.join("share/man/man1"),
            target.ends_with("windows-msvc"),
        )?;
        let licenses = files.join("licenses");
        fs::create_dir_all(&licenses)?;
        fs::copy(self.root.join("LICENSE"), licenses.join("fff.txt"))?;
        fs::copy(
            self.root.join("resources/esp8266/LICENSE-MIT"),
            licenses.join("esp-flasher-stub.txt"),
        )?;
        fs::copy(
            self.root.join("resources/package/NOTICE.md"),
            files.join("NOTICE.md"),
        )?;
        self.rust_notices(target, &licenses)?;
        if target.contains("windows")
            && let Some(directory) = std::env::var_os("FFF_WINDOWS_DRIVER_DIR")
        {
            let directory = PathBuf::from(directory);
            let sources = files.join("sources/winusb-helper");
            fs::create_dir_all(&sources)?;
            for name in [
                "CMakeLists.txt",
                "config.h.in",
                "main.c",
                "patch-inbox.py",
                "README.md",
            ] {
                fs::copy(
                    self.root.join("resources/windows/winusb-helper").join(name),
                    sources.join(name),
                )?;
            }
            for (name, destination) in [
                ("libwdi-source.zip", sources.join("libwdi-source.zip")),
                ("libwdi-LICENSE.txt", licenses.join("libwdi.txt")),
            ] {
                if directory.join(name).is_file() {
                    fs::copy(directory.join(name), destination)?;
                } else {
                    ensure!(
                        std::env::var_os("FFF_REQUIRE_WINUSB_HELPER").is_none(),
                        "Official Windows bundle lacks {name}"
                    );
                }
            }
        }
        let native_sources = files.join("sources/native-dependencies");
        fs::create_dir_all(&native_sources)?;
        for (name, artifact) in &self.manifest.dependencies {
            let archive = self.dependency_archive(name, artifact)?;
            fs::copy(
                &archive,
                native_sources.join(archive.file_name().context("Missing archive name")?),
            )?;
        }
        fs::copy(
            self.root.join("resources/helpers.toml"),
            native_sources.join("helpers.toml"),
        )?;
        fs::copy(
            self.root.join("scripts/build-avrdude.sh"),
            native_sources.join("build-avrdude.sh"),
        )?;
        for name in ["zig-cc.sh", "zig-cxx.sh", "zig-ar.sh", "zig-ranlib.sh"] {
            fs::copy(
                self.root.join("scripts").join(name),
                native_sources.join(name),
            )?;
        }
        fs::copy(
            self.root.join("resources/package/native-rebuild.md"),
            native_sources.join("REBUILD.md"),
        )?;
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
        let guides = files.join("share/doc/fff");
        fs::create_dir_all(&guides)?;
        for name in [
            "recovery.md",
            "monitor.md",
            "programmers.md",
            "offsets.md",
            "architectures.md",
            "permissions.md",
            "hardware-validation.md",
        ] {
            fs::copy(
                self.root
                    .join(if name == "hardware-validation.md" {
                        "resources/package"
                    } else {
                        "resources/help"
                    })
                    .join(name),
                guides.join(name),
            )?;
        }
        Ok(())
    }
}

fn select_release_targets(selector: &str) -> Result<Vec<&'static str>> {
    let targets: Vec<_> = TARGETS
        .iter()
        .copied()
        .filter(|target| {
            let names = BundleNames::new(target);
            selector == names.platform
                || selector == names.arch
                || selector.split_once('-') == Some((names.platform, names.arch))
        })
        .collect();
    ensure!(
        !targets.is_empty(),
        "No release target matches {selector:?}"
    );
    Ok(targets)
}

struct BundleNames {
    platform: &'static str,
    arch: &'static str,
    base: String,
    executable: String,
    binary: String,
    archive: String,
}

impl BundleNames {
    fn new(target: &str) -> Self {
        let arch = match target.split_once('-').map(|(arch, _)| arch) {
            Some("x86_64") => "amd64",
            Some("aarch64") => "arm64",
            Some("armv7") => "armv7",
            _ => unreachable!("unsupported release target {target}"),
        };
        let (platform, executable_extension, archive_extension) =
            if target.ends_with("windows-msvc") {
                ("windows", "exe", "msi")
            } else if target.ends_with("apple-darwin") {
                ("macos", "bin", "app.zip")
            } else {
                ("linux", "bin", "tar.gz")
            };
        let base = format!("fff_{platform}_{arch}");
        let executable = format!("{base}.{executable_extension}");
        let binary = if platform == "macos" {
            format!("{base}.app")
        } else {
            executable.clone()
        };
        let archive = format!("{base}.{archive_extension}");
        Self {
            platform,
            arch,
            base,
            executable,
            binary,
            archive,
        }
    }

    fn downloads(&self) -> impl Iterator<Item = &str> {
        [self.executable.as_str(), self.archive.as_str()].into_iter()
    }

    fn release_downloads(&self) -> impl Iterator<Item = (&str, &str, String)> {
        let archive_type = match self.platform {
            "windows" => release::MSI,
            "macos" => release::MACOS_APP_ZIP,
            _ => release::TAR_GZ,
        };
        let binary = (self.executable.as_str(), release::BINARY);
        let archive = (self.archive.as_str(), archive_type);
        if self.platform == "windows" {
            [binary, archive]
        } else {
            [archive, binary]
        }
        .into_iter()
        .map(move |(source, package_type)| {
            let extension = &source[self.base.len()..];
            let name = format!("fff_v{VERSION}_{}_{}{extension}", self.platform, self.arch);
            (source, package_type, name)
        })
    }
}

fn build_app(executable: &Path, bundle: &Path) -> Result<()> {
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs::create_dir_all(&macos)?;
    fs::create_dir_all(&resources)?;
    copy_executable(executable, &macos.join(NAME))?;
    fs::write(
        resources.join("fff.icns"),
        include_bytes!("../../resources/package/fff.icns"),
    )?;
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>{NAME}</string>
  <key>CFBundleIconFile</key><string>fff.icns</string>
  <key>CFBundleIdentifier</key><string>com.apium.{NAME}</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>{DISPLAY_NAME}</string>
  <key>CFBundleDisplayName</key><string>{DESCRIPTION}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{VERSION}</string>
  <key>CFBundleVersion</key><string>{VERSION}</string>
  <key>LSUIElement</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>{DESCRIPTION} uses Terminal to display its interactive firmware uploader.</string>
</dict>
</plist>
"#
        ),
    )?;
    Ok(())
}

fn replace_directory(staged: &Path, destination: &Path, staging: &Path) -> Result<()> {
    let previous = staging.join("previous");
    let had_previous = match destination.symlink_metadata() {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if had_previous {
        fs::rename(destination, &previous)?;
    }
    if let Err(error) = fs::rename(staged, destination) {
        if had_previous {
            fs::rename(&previous, destination)
                .with_context(|| format!("Could not restore {}", destination.display()))?;
        }
        return Err(error).with_context(|| format!("Could not install {}", destination.display()));
    }
    Ok(())
}

fn dist_lock(work: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(work.join("dist.lock"))?;
    File::lock(&lock)?;
    Ok(lock)
}

fn refresh_dist_checksums() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = root.join("target/fff");
    fs::create_dir_all(&work)?;
    let _lock = dist_lock(&work)?;
    write_checksums(&root.join("dist"))
}

fn write_checksums(out: &Path) -> Result<()> {
    let mut checksums = BTreeMap::new();
    let bundles: Vec<_> = TARGETS
        .iter()
        .map(|target| BundleNames::new(target))
        .collect();
    for name in bundles.iter().flat_map(BundleNames::downloads) {
        let path = out.join(name);
        if path.try_exists()? {
            checksums.insert(
                name.to_owned(),
                sha(&path).with_context(|| format!("Hashing {name}"))?,
            );
        }
    }
    ensure!(
        !checksums.is_empty(),
        "No release downloads in {}",
        out.display()
    );

    write_checksum_manifest(out, "checksums.json", &checksums)?;

    for name in bundles.iter().flat_map(BundleNames::downloads) {
        match fs::remove_file(out.join(format!("{name}.sha256"))) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error).with_context(|| format!("Removing {name}.sha256")),
        }
    }
    Ok(())
}

fn prepare_release(dist: &Path, download_base: &str) -> Result<release::ReleaseManifest> {
    let staging = tempfile::tempdir_in(dist)?;
    let out = staging.path().join("release");
    fs::create_dir(&out)?;
    let mut artifacts = Vec::new();
    for target in TARGETS {
        let bundle = BundleNames::new(target);
        for (source, package_type, name) in bundle.release_downloads() {
            let source = dist.join(source);
            let destination = out.join(&name);
            let copied = if package_type == release::BINARY {
                copy_executable(&source, &destination)
            } else {
                fs::copy(&source, &destination)
                    .map(|_| ())
                    .map_err(Into::into)
            };
            copied.with_context(|| format!("Staging release download {}", source.display()))?;
            artifacts.push(release::Artifact {
                os: bundle.platform.to_owned(),
                arch: bundle.arch.to_owned(),
                package_type: package_type.to_owned(),
                url: format!("{download_base}/{name}"),
                sha256: sha(&destination)?,
                size_bytes: fs::metadata(destination)?.len(),
            });
        }
    }
    let manifest = release::ReleaseManifest {
        schema_version: release::SCHEMA_VERSION,
        version: VERSION.to_owned(),
        artifacts,
    };
    manifest.validate(&format!("v{VERSION}"), download_base)?;
    write_checksum_manifest(&out, release::FILENAME, &manifest)?;
    replace_directory(&out, &dist.join("release"), staging.path())?;
    Ok(manifest)
}

fn write_checksum_manifest(
    out: &Path,
    filename: &str,
    checksums: &impl serde::Serialize,
) -> Result<()> {
    let mut manifest = tempfile::NamedTempFile::new_in(out)?;
    serde_json::to_writer_pretty(&mut manifest, checksums)?;
    writeln!(manifest)?;
    manifest.persist(out.join(filename))?;
    Ok(())
}

fn print_release_notes(manifest: &release::ReleaseManifest, download_url: &str) {
    println!("## Downloads\n");
    println!("On macOS and Linux, extract the archive to preserve executable permissions.\n");
    println!("| Architecture | windows | macos | linux |");
    println!("| --- | --- | --- | --- |");
    for arch in ["amd64", "arm64", "armv7"] {
        print!("| {arch} |");
        for platform in ["windows", "macos", "linux"] {
            let links: Vec<_> = manifest
                .artifacts
                .iter()
                .filter(|asset| asset.arch == arch && asset.os == platform)
                .map(|asset| {
                    let label = match (asset.os.as_str(), asset.package_type.as_str()) {
                        ("windows", release::BINARY) => ".exe",
                        (_, release::BINARY) => ".bin",
                        (_, release::MSI) => ".msi",
                        (_, release::MACOS_APP_ZIP) => ".app.zip",
                        (_, release::TAR_GZ) => ".tar.gz",
                        (_, package_type) => package_type,
                    };
                    format!("[{label}]({})", asset.url)
                })
                .collect();
            if !links.is_empty() {
                print!(" {} |", links.join(" · "));
            } else {
                print!(" — |");
            }
        }
        println!();
    }
    println!("\n[SHA-256 checksums]({download_url}/checksum.json)");
    println!(
        "[Verify the GitHub release attestation](https://docs.github.com/en/code-security/how-tos/secure-your-supply-chain/secure-your-dependencies/verify-release-integrity)"
    );
}

fn copy_executable(source: &Path, destination: &Path) -> Result<()> {
    let staged = tempfile::NamedTempFile::new_in(destination.parent().unwrap())?;
    fs::copy(source, staged.path())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    staged.persist(destination)?;
    Ok(())
}

fn fff_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "fff.exe"
    } else {
        "fff"
    }
}

fn helper_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "avrdude.exe"
    } else {
        "avrdude"
    }
}

fn sha(path: &Path) -> Result<String> {
    Ok(checksum::sha256_file(path)?)
}

fn download(artifact: &Artifact, path: &Path) -> Result<()> {
    if sha(path).is_ok_and(|digest| digest == artifact.sha256) {
        return Ok(());
    }
    let directory = path.parent().context("Missing download directory")?;
    let temporary = tempfile::NamedTempFile::new_in(directory)?;
    let partial = directory.join(format!("{}.partial", artifact.sha256));
    if partial.is_file() {
        fs::copy(&partial, temporary.path())?;
    }
    let mut last_error = None;
    for attempt in 0..5 {
        eprintln!("Downloading {} (attempt {})", artifact.url, attempt + 1);
        match run(Command::new("curl")
            .args([
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--retry",
                "0",
                "--continue-at",
                "-",
                "--connect-timeout",
                "20",
                "--max-time",
                "180",
                "--output",
            ])
            .arg(temporary.path())
            .arg(&artifact.url))
        {
            Ok(()) => {
                last_error = None;
                break;
            }
            Err(error) => {
                if sha(temporary.path()).is_ok_and(|digest| digest == artifact.sha256) {
                    last_error = None;
                    break;
                }
                last_error = Some(error);
            }
        }
    }
    if let Some(error) = last_error {
        fs::copy(temporary.path(), &partial)?;
        return Err(error)
            .context("Download failed after bounded attempts; rerun to resume cached bytes");
    }
    let digest = sha(temporary.path())?;
    ensure!(
        digest == artifact.sha256,
        "Checksum mismatch for {}. Expected {}, received {digest}.",
        artifact.url,
        artifact.sha256
    );
    temporary.persist(path)?;
    if partial.exists() {
        fs::remove_file(partial)?;
    }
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

fn zip_files(zip: &mut zip::ZipWriter<File>, base: &Path, directory: &Path) -> Result<()> {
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
        object::File::MachO64(macho_file) => {
            let endian = macho_file.endian();
            let mut commands =
                macho_file
                    .macho_header()
                    .load_commands(endian, bytes.as_slice(), 0)?;
            while let Some(command) = commands.next()? {
                let Some(dylib) = command.dylib()? else {
                    continue;
                };
                let library = String::from_utf8_lossy(command.string(endian, dylib.dylib.name)?);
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
                | "combase.dll"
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
                | "wintrust.dll"
                | "winusb.dll"
                | "ws2_32.dll"
                | "wtsapi32.dll"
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
    fn build_selectors_cover_the_release_matrix() -> Result<()> {
        for (selector, expected) in [
            ("windows", vec![TARGETS[0], TARGETS[1]]),
            ("macos", vec![TARGETS[2], TARGETS[3]]),
            ("linux", vec![TARGETS[4], TARGETS[5], TARGETS[6]]),
            ("amd64", vec![TARGETS[0], TARGETS[2], TARGETS[4]]),
            ("arm64", vec![TARGETS[1], TARGETS[3], TARGETS[5]]),
            ("armv7", vec![TARGETS[6]]),
        ] {
            assert_eq!(select_release_targets(selector)?, expected, "{selector}");
        }
        for &target in TARGETS {
            let names = BundleNames::new(target);
            let selector = format!("{}-{}", names.platform, names.arch);
            assert_eq!(select_release_targets(&selector)?, [target]);
        }
        assert!(select_release_targets("windows-armv7").is_err());
        Ok(())
    }

    #[test]
    fn release_names_match_all_targets() {
        let expected = [
            (
                "fff_windows_amd64.exe",
                "fff_windows_amd64.exe",
                "fff_windows_amd64.msi",
            ),
            (
                "fff_windows_arm64.exe",
                "fff_windows_arm64.exe",
                "fff_windows_arm64.msi",
            ),
            (
                "fff_macos_amd64.bin",
                "fff_macos_amd64.app",
                "fff_macos_amd64.app.zip",
            ),
            (
                "fff_macos_arm64.bin",
                "fff_macos_arm64.app",
                "fff_macos_arm64.app.zip",
            ),
            (
                "fff_linux_amd64.bin",
                "fff_linux_amd64.bin",
                "fff_linux_amd64.tar.gz",
            ),
            (
                "fff_linux_arm64.bin",
                "fff_linux_arm64.bin",
                "fff_linux_arm64.tar.gz",
            ),
            (
                "fff_linux_armv7.bin",
                "fff_linux_armv7.bin",
                "fff_linux_armv7.tar.gz",
            ),
        ];
        for (target, (executable, binary, archive)) in TARGETS.iter().zip(expected) {
            let names = BundleNames::new(target);
            assert_eq!(names.executable, executable);
            assert_eq!(names.binary, binary);
            assert_eq!(names.archive, archive);
            let first_download = names.release_downloads().next().unwrap().0;
            assert_eq!(
                first_download,
                if names.platform == "windows" {
                    executable
                } else {
                    archive
                }
            );
        }
    }

    #[test]
    fn publish_executable_replaces_the_existing_dist_file_and_checksum() -> Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = Workspace {
            root: root.path().into(),
            work: root.path().join("target"),
            host: TARGETS[0].into(),
            manifest: toml::from_str(include_str!("../../resources/helpers.toml"))?,
        };
        let out = workspace.root.join("dist");
        fs::create_dir(&workspace.work)?;
        fs::create_dir(&out)?;
        let name = BundleNames::new(if cfg!(unix) { TARGETS[4] } else { TARGETS[0] }).executable;
        let destination = out.join(&name);
        let source = workspace.work.join(&name);
        fs::write(&destination, b"older and longer executable")?;
        write_checksums(&out)?;
        fs::write(&source, b"new executable")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&source, fs::Permissions::from_mode(0o644))?;
        }

        workspace.publish_executable(&source)?;

        assert_eq!(fs::read(&destination)?, b"new executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&destination)?.permissions().mode() & 0o777,
                0o755
            );
        }
        let checksums: BTreeMap<String, String> =
            serde_json::from_slice(&fs::read(out.join("checksums.json"))?)?;
        assert_eq!(checksums[&name], sha(&source)?);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn app_archive_keeps_its_binary_executable() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir()?;
        let source = root.path().join("fff.bin");
        let package = root.path().join("package");
        let bundle = package.join("fff.app");
        fs::write(&source, b"FFF binary")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644))?;
        build_app(&source, &bundle)?;

        let mut zip = zip::ZipWriter::new(tempfile::tempfile()?);
        zip_files(&mut zip, &package, &package)?;
        let mut archive = zip::ZipArchive::new(zip.finish()?)?;
        let binary = archive.by_name("fff.app/Contents/MacOS/fff")?;
        assert_eq!(binary.unix_mode().unwrap() & 0o777, 0o755);
        Ok(())
    }

    #[test]
    fn release_manifest_covers_all_versioned_downloads() -> Result<()> {
        let dist = tempfile::tempdir()?;
        let sources = [
            "windows_amd64.exe",
            "windows_amd64.msi",
            "windows_arm64.exe",
            "windows_arm64.msi",
            "macos_amd64.bin",
            "macos_amd64.app.zip",
            "macos_arm64.bin",
            "macos_arm64.app.zip",
            "linux_amd64.bin",
            "linux_amd64.tar.gz",
            "linux_arm64.bin",
            "linux_arm64.tar.gz",
            "linux_armv7.bin",
            "linux_armv7.tar.gz",
        ];
        let release = dist.path().join("release");
        let manifest = release.join(release::FILENAME);
        let tag = format!("v{VERSION}");
        let base = format!("{}/releases/download/{tag}", release::REPOSITORY);
        for source in sources {
            fs::write(dist.path().join(format!("fff_{source}")), source)?;
        }
        let generated = prepare_release(dist.path(), &base)?;
        let checksums = release::ReleaseManifest::parse(&fs::read(&manifest)?, &tag, &base)?;
        assert_eq!(checksums, generated);
        assert_eq!(checksums.artifacts.len(), sources.len());
        assert_eq!(
            checksums
                .select("windows", "arm64", release::MSI)?
                .filename(&base)?,
            format!("fff_v{VERSION}_windows_arm64.msi")
        );
        assert_eq!(
            checksums
                .select("macos", "arm64", release::MACOS_APP_ZIP)?
                .filename(&base)?,
            format!("fff_v{VERSION}_macos_arm64.app.zip")
        );
        for source in sources {
            let name = format!("fff_v{VERSION}_{source}");
            let source_hash = sha(&dist.path().join(format!("fff_{source}")))?;
            let artifact = checksums
                .artifacts
                .iter()
                .find(|asset| asset.filename(&base).ok() == Some(&name))
                .context("Missing test artifact")?;
            assert_eq!(artifact.sha256, source_hash);
            let staged = release.join(name);
            artifact.verify(&staged)?;
            #[cfg(unix)]
            if source.ends_with(".bin") {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(staged.metadata()?.permissions().mode() & 0o777, 0o755);
            }
        }

        fs::remove_file(dist.path().join("fff_macos_arm64.bin"))?;
        assert!(prepare_release(dist.path(), &base).is_err());
        assert_eq!(
            release::ReleaseManifest::parse(&fs::read(&manifest)?, &tag, &base)?,
            checksums
        );
        Ok(())
    }
}
