use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::{
    checksum,
    release_manifest::{BINARY, MSI},
    setup::system_directory,
};

use super::{Installation, marked};

pub(super) const MSI_MARKER: &str = "fff-installation-msi";

fn user_install_directory() -> Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("FFF"))
        .context("Could not find the FFF user installation directory")
}

pub(super) fn managed_installation(executable: &Path) -> Result<Option<Installation>> {
    let directory = user_install_directory()?;
    let destination = directory.join("fff.exe");
    if marked(&directory)
        && fs::symlink_metadata(&destination).is_ok_and(|metadata| metadata.is_file())
        && destination.canonicalize().ok().as_deref() == Some(executable)
    {
        return Ok(Some(Installation {
            destination,
            package_type: BINARY,
        }));
    }

    let destination = env::current_exe()?;
    let directory = destination
        .parent()
        .context("Invalid FFF executable path")?;
    if destination
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("fff.exe"))
        && fs::read_to_string(directory.join(MSI_MARKER)).is_ok_and(|marker| marker == "msi-v1\n")
    {
        return Ok(Some(Installation {
            destination,
            package_type: MSI,
        }));
    }
    Ok(None)
}

pub(super) fn stage_parent(install: &Installation) -> Result<PathBuf> {
    if install.package_type == MSI {
        let path = user_install_directory()?;
        fs::create_dir_all(&path)?;
        Ok(path)
    } else {
        Ok(install
            .destination
            .parent()
            .context("Invalid installation path")?
            .to_path_buf())
    }
}

pub(super) fn schedule(
    install: &Installation,
    stage: tempfile::TempDir,
    payload: &Path,
    sha256: &str,
    executable: &Path,
) -> Result<PathBuf> {
    let system = system_directory()?;
    let log_path = stage.path().join("update.log");
    let log = fs::File::create(&log_path)?;
    let code: Vec<_> = include_str!("../../resources/windows/update-fff.ps1")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let old_hash = checksum::sha256_file(executable)?;
    let lock = stage
        .path()
        .parent()
        .context("Invalid staging path")?
        .join(".fff-update.lock");
    Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"))
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
        ])
        .arg(STANDARD.encode(code))
        .env("FFF_UPDATE_PAYLOAD", payload)
        .env("FFF_UPDATE_TARGET", &install.destination)
        .env("FFF_UPDATE_TYPE", install.package_type)
        .env("FFF_UPDATE_SHA256", sha256)
        .env("FFF_UPDATE_OLD_SHA256", old_hash)
        .env("FFF_UPDATE_PARENT", std::process::id().to_string())
        .env("FFF_UPDATE_LOCK", lock)
        .env("FFF_UPDATE_MSIEXEC", system.join("msiexec.exe"))
        .current_dir(&system)
        .stdin(Stdio::null())
        .stderr(log.try_clone()?)
        .stdout(log)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .context("Could not start the Windows FFF update helper")?;
    let _ = stage.keep();
    Ok(log_path)
}
