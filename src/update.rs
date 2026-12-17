use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, bail, ensure};
use semver::Version;
use serde::Serialize;

use crate::{
    VERSION,
    release_manifest::{self, BINARY, MACOS_APP_ZIP, REPOSITORY, ReleaseManifest},
};

#[cfg(windows)]
mod windows;

const INSTALL_MARKER: &str = ".fff-installation";
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

#[derive(Serialize)]
pub(crate) struct Report {
    current_version: &'static str,
    latest_version: String,
    status: &'static str,
    pub(crate) message: String,
}

pub(crate) enum Outcome {
    Report(Report),
    Declined,
    Installed(Report, PathBuf),
}

struct Installation {
    destination: PathBuf,
    package_type: &'static str,
}

pub(crate) fn run(check: bool, confirm: impl FnOnce(&str) -> Result<bool>) -> Result<Outcome> {
    let tag = latest_tag(&format!("{REPOSITORY}/releases"))?;
    run_for_tag(&tag, check, confirm, download)
}

fn run_for_tag(
    tag: &str,
    check: bool,
    confirm: impl FnOnce(&str) -> Result<bool>,
    download: impl Fn(&str, &Path, u64, u32) -> Result<()>,
) -> Result<Outcome> {
    let (os, arch) = release_platform()?;
    let latest = Version::parse(&tag[1..])?;
    let make_report = |status, message| Report {
        current_version: VERSION,
        latest_version: latest.to_string(),
        status,
        message,
    };
    if latest.cmp_precedence(&Version::parse(VERSION)?).is_le() {
        return Ok(Outcome::Report(make_report(
            "up_to_date",
            format!("FFF {VERSION} is up to date."),
        )));
    }

    let executable = env::current_exe()?.canonicalize()?;
    let installation = managed_installation(&executable);
    let default_type = if os == "macos" { MACOS_APP_ZIP } else { BINARY };
    let package_type = installation
        .as_ref()
        .map_or(default_type, |install| install.package_type);

    let download_base = format!("{REPOSITORY}/releases/download/{tag}");
    let metadata = tempfile::tempdir()?;
    let manifest_path = metadata.path().join(release_manifest::FILENAME);
    download(
        &format!("{download_base}/{}", release_manifest::FILENAME),
        &manifest_path,
        MAX_MANIFEST_BYTES,
        60,
    )?;
    ensure!(
        fs::metadata(&manifest_path)?.len() <= MAX_MANIFEST_BYTES,
        "Release manifest is too large"
    );
    let manifest = ReleaseManifest::parse(&fs::read(manifest_path)?, tag, &download_base)?;
    let asset = manifest.select(os, arch, package_type)?;
    let available = make_report(
        "available",
        format!("FFF {latest} is available (installed: {VERSION})."),
    );
    if check {
        return Ok(Outcome::Report(available));
    }
    #[cfg(windows)]
    let old_hash = crate::checksum::sha256_file(&executable)?;
    if !confirm(&available.message)? {
        return Ok(Outcome::Declined);
    }

    let install = installation?;
    #[cfg(windows)]
    let stage_parent = windows::stage_parent(&install)?;
    #[cfg(unix)]
    let stage_parent = install
        .destination
        .parent()
        .context("Invalid installation path")?
        .to_path_buf();
    #[cfg(not(any(unix, windows)))]
    let stage_parent = PathBuf::new();

    #[cfg(unix)]
    let _lock = lock_installation(&stage_parent, &install, &executable)?;
    ensure!(
        asset.size_bytes <= MAX_DOWNLOAD_BYTES,
        "Release download is too large"
    );
    let stage = tempfile::Builder::new()
        .prefix(".fff-update-")
        .tempdir_in(stage_parent)?;
    // Use fixed local names for platform tools. The remote filename is opaque.
    let payload = stage.path().join(match package_type {
        MACOS_APP_ZIP => "payload.zip",
        release_manifest::MSI => "payload.msi",
        _ if cfg!(windows) => "payload.exe",
        _ => "payload",
    });
    download(&asset.url, &payload, asset.size_bytes, 600)?;
    asset.verify(&payload)?;

    #[cfg(windows)]
    if windows::install(&install, &payload, &asset.sha256, &old_hash)?
        == windows::InstallStatus::RestartRequired
    {
        return Ok(Outcome::Report(make_report(
            "restart_required",
            format!("Restart Windows to finish installing FFF {latest}."),
        )));
    }
    #[cfg(target_os = "macos")]
    install_macos(&install, &payload, &executable)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&payload, fs::Permissions::from_mode(0o755))?;
        // The updater and installer can stage independently. Recheck the
        // original binary before switching the destination.
        ensure_not_replaced(&install.destination, &executable)?;
        fs::rename(&payload, &install.destination)
            .context("Could not replace the installed FFF binary")?;
    }
    Ok(Outcome::Installed(
        make_report(
            "updated",
            format!("Updated FFF from {VERSION} to {latest}."),
        ),
        install.destination,
    ))
}

fn release_platform() -> Result<(&'static str, &'static str)> {
    match (env::consts::OS, env::consts::ARCH) {
        (os @ ("windows" | "macos" | "linux"), "x86_64") => Ok((os, "amd64")),
        (os @ ("windows" | "macos" | "linux"), "aarch64") => Ok((os, "arm64")),
        ("linux", "arm") => Ok(("linux", "armv7")),
        (os, arch) => bail!("FFF does not publish updates for {os}/{arch}"),
    }
}

fn latest_tag(release_url: &str) -> Result<String> {
    let mut curl = curl(30)?;
    let result = run_curl(curl.args([
        "--head",
        "--output",
        NULL_DEVICE,
        "--write-out",
        "%{redirect_url}",
        &format!("{release_url}/latest"),
    ]))?;
    let redirect = std::str::from_utf8(&result.stdout)?;
    let tag = redirect
        .strip_prefix(&format!("{release_url}/tag/v"))
        .context("GitHub did not return a release tag")?;
    let version = Version::parse(tag).context("GitHub did not return a valid release version")?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "GitHub did not return a stable release tag"
    );
    Ok(format!("v{version}"))
}

fn curl(seconds: u32) -> Result<Command> {
    #[cfg(windows)]
    let mut curl = Command::new(crate::setup::system_directory()?.join("curl.exe"));
    #[cfg(not(windows))]
    let mut curl = Command::new("curl");
    curl.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "15",
        "--max-time",
        &seconds.to_string(),
        "--retry",
        "2",
        "--retry-max-time",
        &seconds.to_string(),
    ]);
    Ok(curl)
}

fn run_curl(command: &mut Command) -> Result<Output> {
    let result = command
        .output()
        .context("Could not start curl for the FFF update")?;
    ensure!(
        result.status.success(),
        "GitHub request failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(result)
}

fn download(url: &str, path: &Path, max_bytes: u64, seconds: u32) -> Result<()> {
    run_curl(
        curl(seconds)?
            .args([
                "--location",
                "--max-redirs",
                "8",
                "--max-filesize",
                &max_bytes.to_string(),
                "--output",
            ])
            .arg(path)
            .arg(url),
    )?;
    Ok(())
}

fn marked(directory: &Path) -> bool {
    fs::read_to_string(directory.join(INSTALL_MARKER))
        .is_ok_and(|marker| marker == "quick-install-v1\n")
}

fn managed_installation(executable: &Path) -> Result<Installation> {
    #[cfg(windows)]
    let installed = windows::managed_installation(executable)?;
    #[cfg(unix)]
    let installed = unix_installation(executable)?;
    #[cfg(not(any(unix, windows)))]
    let installed: Option<Installation> = None;
    installed.context("This FFF installation is not managed by the updater. Use the Quick Installer or your package manager.")
}

#[cfg(unix)]
fn unix_installation(executable: &Path) -> Result<Option<Installation>> {
    let Some(home) = env::home_dir() else {
        return Ok(None);
    };
    let directory = home.join(".local/bin");
    let destination = directory.join("fff");
    if !marked(&directory) || destination.canonicalize().ok().as_deref() != Some(executable) {
        return Ok(None);
    }
    let file_type = fs::symlink_metadata(&destination)?.file_type();
    #[cfg(target_os = "linux")]
    if file_type.is_file() {
        return Ok(Some(Installation {
            destination,
            package_type: BINARY,
        }));
    }
    #[cfg(target_os = "macos")]
    if file_type.is_symlink()
        && executable.starts_with(mac_release_directory(&home).canonicalize()?)
    {
        return Ok(Some(Installation {
            destination,
            package_type: MACOS_APP_ZIP,
        }));
    }
    let _ = file_type;
    Ok(None)
}

#[cfg(unix)]
fn lock_installation(
    directory: &Path,
    install: &Installation,
    executable: &Path,
) -> Result<fs::File> {
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".fff-update.lock"))?;
    lock.try_lock()
        .context("Another FFF update is in progress")?;
    ensure_not_replaced(&install.destination, executable)?;
    Ok(lock)
}

#[cfg(unix)]
fn ensure_not_replaced(destination: &Path, executable: &Path) -> Result<()> {
    ensure!(
        destination.canonicalize()?.as_path() == executable,
        "The FFF installation changed during the update"
    );
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;

        let running = fs::metadata("/proc/self/exe")?;
        let installed = fs::symlink_metadata(destination)?;
        ensure!(
            running.ino() == installed.ino() && running.dev() == installed.dev(),
            "The FFF installation changed during the update"
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn mac_release_directory(home: &Path) -> PathBuf {
    home.join("Library/Application Support/fff/releases")
}

#[cfg(target_os = "macos")]
fn install_macos(install: &Installation, zip: &Path, executable: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    let root = mac_release_directory(&env::home_dir().context("Missing home directory")?);
    let unpacked = tempfile::Builder::new().prefix("fff-").tempdir_in(root)?;
    let status = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(zip)
        .arg(unpacked.path())
        .status()?;
    ensure!(status.success(), "Could not extract the FFF app bundle");
    let mut bundles = Vec::new();
    for entry in fs::read_dir(unpacked.path())? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "app") && entry.file_type()?.is_dir() {
            bundles.push(entry.path());
        }
    }
    let [bundle] = bundles.as_slice() else {
        bail!("Expected one FFF app bundle")
    };
    let relative_executable = Path::new("Contents/MacOS/fff");
    let candidate = bundle.join(relative_executable).canonicalize()?;
    ensure!(
        candidate.starts_with(bundle.canonicalize()?) && candidate.is_file(),
        "Invalid executable in FFF app bundle"
    );
    let status = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(bundle)
        .status()?;
    ensure!(
        status.success(),
        "The FFF app bundle failed signature verification"
    );

    let link_stage = tempfile::tempdir_in(
        install
            .destination
            .parent()
            .context("Invalid installation path")?,
    )?;
    let link = link_stage.path().join("fff");
    symlink(bundle.join(relative_executable), &link)?;
    ensure_not_replaced(&install.destination, executable)?;
    fs::rename(link, &install.destination).context("Could not switch the FFF app symlink")?;
    let _ = unpacked.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_only(url: &str, path: &Path, _: u64, _: u32) -> Result<()> {
        let base = url
            .strip_suffix("/checksum.json")
            .expect("unexpected package download");
        let (os, arch) = release_platform()?;
        let manifest = serde_json::json!({
            "schema_version": 1,
            "version": "99.0.0",
            "artifacts": [{
                "type": if os == "macos" { MACOS_APP_ZIP } else { BINARY },
                "os": os, "arch": arch,
                "url": format!("{base}/fff"),
                "size_bytes": 1,
                "sha256": "0".repeat(64),
            }],
        });
        fs::write(path, manifest.to_string())?;
        Ok(())
    }

    #[test]
    fn current_version_never_prompts_or_downloads() {
        let result = run_for_tag(
            &format!("v{VERSION}"),
            false,
            |_| panic!("unexpected prompt"),
            |_, _, _, _| panic!("unexpected download"),
        )
        .unwrap();
        assert!(matches!(result, Outcome::Report(report) if report.status == "up_to_date"));
    }

    #[test]
    fn check_only_reports_the_available_version() {
        let result = run_for_tag(
            "v99.0.0",
            true,
            |_| panic!("unexpected prompt"),
            manifest_only,
        )
        .unwrap();
        assert!(
            matches!(result, Outcome::Report(report) if report.status == "available" && report.latest_version == "99.0.0")
        );
    }

    #[test]
    fn declining_stops_before_downloading_or_installing() {
        let result = run_for_tag(
            "v99.0.0",
            false,
            |message| {
                assert!(message.contains("99.0.0") && message.contains(VERSION));
                Ok(false)
            },
            manifest_only,
        )
        .unwrap();
        assert!(matches!(result, Outcome::Declined));
    }
}
