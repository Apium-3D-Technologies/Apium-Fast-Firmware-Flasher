use std::{
    collections::{BTreeMap, BTreeSet},
    env::consts::EXE_SUFFIX,
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use super::{
    super::{Artifact, download, output, run},
    Target,
};

const AVR_RUST: &str = "nightly-2026-09-01";
const RUST_SRC: &str = "lib/rustlib/src/rust/library/core/src/lib.rs";

#[derive(Deserialize)]
struct Manifest {
    avr: BTreeMap<String, Artifact>,
    xtensa_rust: BTreeMap<String, Artifact>,
    xtensa_rust_src: Artifact,
    xtensa_gcc: BTreeMap<String, Artifact>,
}

pub(super) struct Toolchains {
    stable: String,
    avr_gcc: Option<PathBuf>,
    xtensa: Option<Xtensa>,
}

struct Xtensa {
    rust: PathBuf,
    gcc_bin: PathBuf,
}

impl Toolchains {
    pub(super) fn prepare<'a>(
        root: &Path,
        build_dir: &Path,
        targets: impl Iterator<Item = &'a Target>,
    ) -> Result<Self> {
        let rust: toml::Value = toml::from_str(include_str!("../../../../rust-toolchain.toml"))?;
        let stable = rust["toolchain"]["channel"]
            .as_str()
            .context("Missing pinned Rust channel")?;
        let targets: BTreeSet<_> = targets.map(|target| target.triple).collect();
        let avr = targets.contains("avr-none");
        let xtensa = targets.iter().any(|target| target.starts_with("xtensa-"));
        let stable_targets: Vec<_> = targets
            .iter()
            .copied()
            .filter(|target| *target != "avr-none" && !target.starts_with("xtensa-"))
            .collect();
        if !stable_targets.is_empty() {
            let installed = output(Command::new("rustup").current_dir(root).args([
                "target",
                "list",
                "--installed",
                "--toolchain",
                stable,
            ]))?;
            let missing: Vec<_> = stable_targets
                .into_iter()
                .filter(|target| !installed.lines().any(|line| line == *target))
                .collect();
            if !missing.is_empty() {
                run(Command::new("rustup")
                    .current_dir(root)
                    .args(["target", "add", "--toolchain", stable])
                    .args(missing))?;
            }
        }
        let mut tools = Self {
            stable: stable.into(),
            avr_gcc: None,
            xtensa: None,
        };
        if !avr && !xtensa {
            return Ok(tools);
        }

        let host = output(
            Command::new("rustup")
                .current_dir(root)
                .args(["run", stable, "rustc", "-vV"]),
        )?;
        let host = host
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .context("Could not determine the Rust host triple")?;
        let manifest: Manifest = toml::from_str(include_str!(
            "../../../../resources/firmware-toolchains.toml"
        ))?;
        let cache = build_dir.join("toolchains");
        fs::create_dir_all(&cache)?;
        if xtensa {
            let rust = manifest.xtensa_rust.get(host).with_context(||
                format!("Pinned Xtensa Rust is unavailable for {host}. Use an Apple Silicon macOS, glibc Linux amd64/arm64, or Windows amd64 host for the Xtensa targets.")
            )?;
            let gcc = manifest
                .xtensa_gcc
                .get(host)
                .context("Missing pinned Xtensa GCC archive")?;
            let rust = install_xtensa_rust(&cache, rust, &manifest.xtensa_rust_src, host)?;
            let gcc = extract(&cache, gcc)?;
            let gcc = archive_root(&gcc, &bin("xtensa-esp32-elf-gcc"))?;
            tools.xtensa = Some(Xtensa {
                rust,
                gcc_bin: gcc.join("bin"),
            });
        }
        if avr {
            let components = output(Command::new("rustup").current_dir(root).args([
                "component",
                "list",
                "--installed",
                "--toolchain",
                AVR_RUST,
            ]));
            if !components.is_ok_and(|list| list.lines().any(|line| line == "rust-src")) {
                run(Command::new("rustup").current_dir(root).args([
                    "toolchain",
                    "install",
                    AVR_RUST,
                    "--no-self-update",
                    "--profile",
                    "minimal",
                    "--component",
                    "rust-src",
                ]))?;
            }
            let avr_host = if host == "aarch64-apple-darwin" {
                "x86_64-apple-darwin"
            } else {
                host
            };
            let artifact = manifest
                .avr
                .get(avr_host)
                .with_context(|| format!("Pinned AVR GCC is unavailable for {host}"))?;
            let extracted = extract(&cache, artifact)?;
            let exe = bin("avr-gcc");
            let gcc = archive_root(&extracted, &exe)?.join(exe);
            let message = if host == "aarch64-apple-darwin" {
                "Could not run AVR GCC. Install Rosetta to run Arduino's Intel macOS toolchain."
            } else {
                "Could not run the pinned AVR GCC."
            };
            output(Command::new(&gcc).arg("--version")).context(message)?;
            tools.avr_gcc = Some(gcc);
        }
        Ok(tools)
    }

    pub(super) fn cargo(&self, target: &Target) -> Command {
        if target.triple.starts_with("xtensa-") {
            let tools = self.xtensa.as_ref().expect("prepared Xtensa toolchain");
            let mut cargo = Command::new(tools.rust.join(bin("cargo")));
            cargo.env("RUSTC", tools.rust.join(bin("rustc")));
            cargo
        } else {
            let channel = if target.triple == "avr-none" {
                AVR_RUST
            } else {
                &self.stable
            };
            let mut cargo = Command::new("rustup");
            cargo.args(["run", channel, "cargo"]);
            cargo
        }
    }

    pub(super) fn linker_flag(&self, target: &Target) -> Result<String> {
        let linker = if target.triple == "avr-none" {
            self.avr_gcc.clone().context("Missing prepared AVR GCC")?
        } else {
            let name = target.triple.replace("-none-elf", "-elf-gcc");
            self.xtensa
                .as_ref()
                .context("Missing prepared Xtensa GCC")?
                .gcc_bin
                .join(format!("{name}{EXE_SUFFIX}"))
        };
        ensure!(linker.is_file(), "Missing linker {}", linker.display());
        Ok(format!(
            "-Clinker={}",
            linker.to_str().context("Linker path must be UTF-8")?
        ))
    }
}

fn bin(name: &str) -> PathBuf {
    Path::new("bin").join(format!("{name}{EXE_SUFFIX}"))
}

fn archive_root(path: &Path, file: &Path) -> Result<PathBuf> {
    if path.join(file).is_file() {
        return Ok(path.to_owned());
    }
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        if path.join(file).is_file() {
            return Ok(path);
        }
    }
    bail!(
        "{} is missing {} from the toolchain archive",
        path.display(),
        file.display()
    );
}

fn extract(cache: &Path, artifact: &Artifact) -> Result<PathBuf> {
    let file = artifact
        .url
        .rsplit('/')
        .next()
        .context("Missing toolchain filename")?;
    let destination = cache.join(format!("{}-{}", file, &artifact.sha256[..16]));
    if destination.is_dir() {
        return Ok(destination);
    }
    let stage = tempfile::tempdir_in(cache)?;
    unpack(cache, artifact, stage.path())?;
    fs::rename(stage.path(), &destination)?;
    Ok(destination)
}

fn unpack(cache: &Path, artifact: &Artifact, destination: &Path) -> Result<()> {
    let file = artifact
        .url
        .rsplit('/')
        .next()
        .context("Missing toolchain filename")?;
    let archive = cache.join(file);
    download(artifact, &archive)?;
    if file.ends_with(".zip") {
        zip::ZipArchive::new(File::open(&archive)?)?.extract(destination)?;
    } else {
        run(Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(destination))?;
    }
    Ok(())
}

fn install_xtensa_rust(
    cache: &Path,
    rust: &Artifact,
    source: &Artifact,
    host: &str,
) -> Result<PathBuf> {
    if cfg!(windows) {
        let dist = extract(cache, rust)?;
        let root = archive_root(&dist, &bin("rustc"))?;
        ensure!(
            root.join(RUST_SRC).is_file(),
            "Xtensa Rust archive is missing rust-src"
        );
        return Ok(root);
    }
    let destination = cache.join(format!(
        "xtensa-sysroot-{}-{}",
        &rust.sha256[..16],
        &source.sha256[..16]
    ));
    if !destination.is_dir() {
        let dist = tempfile::tempdir_in(cache)?;
        unpack(cache, rust, dist.path())?;
        unpack(cache, source, dist.path())?;
        let stage = tempfile::tempdir_in(cache)?;
        let destdir = format!("--destdir={}", stage.path().display());
        run(Command::new("bash")
            .arg(dist.path().join(format!("rust-nightly-{host}/install.sh")))
            .args([
                "--prefix=/",
                "--disable-ldconfig",
                "--without=rust-docs-json-preview,rust-docs",
            ])
            .arg(&destdir))?;
        run(Command::new("bash")
            .arg(dist.path().join("rust-src-nightly/install.sh"))
            .args(["--prefix=/", "--disable-ldconfig"])
            .arg(&destdir))?;
        ensure!(
            stage.path().join(RUST_SRC).is_file(),
            "Xtensa rust-src installation failed"
        );
        fs::rename(stage.path(), &destination)?;
    }
    Ok(destination)
}
