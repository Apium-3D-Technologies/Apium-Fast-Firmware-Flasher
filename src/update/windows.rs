use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::{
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

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InstallStatus {
    Installed,
    RestartRequired,
}

pub(super) fn install(
    install: &Installation,
    payload: &Path,
    sha256: &str,
    old_hash: &str,
) -> Result<InstallStatus> {
    let system = system_directory()?;
    let code: Vec<_> = include_str!("../../resources/windows/update-fff.ps1")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let lock = payload
        .parent()
        .and_then(Path::parent)
        .context("Invalid staging path")?
        .join(".fff-update.lock");
    let result = Command::new(system.join("WindowsPowerShell/v1.0/powershell.exe"))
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
        .env("FFF_UPDATE_LOCK", lock)
        .env("FFF_UPDATE_MSIEXEC", system.join("msiexec.exe"))
        .current_dir(&system)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("Could not run the Windows FFF update helper")?;
    match result.status.code() {
        Some(0) => Ok(InstallStatus::Installed),
        Some(3010) if install.package_type == MSI => Ok(InstallStatus::RestartRequired),
        _ => {
            let message = String::from_utf8_lossy(&result.stdout);
            if message.trim().is_empty() {
                bail!("Windows FFF update helper failed ({})", result.status);
            }
            bail!("{}", message.trim())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checksum::sha256_file;

    #[test]
    fn replace_running_binary_before_returning() -> Result<()> {
        let root = tempfile::tempdir()?;
        let stage = tempfile::tempdir_in(root.path())?;
        let destination = root.path().join("fff.exe");
        let payload = stage.path().join("payload.exe");
        fs::copy(system_directory()?.join("cmd.exe"), &destination)?;
        fs::write(&payload, b"verified replacement")?;
        let old_hash = sha256_file(&destination)?;
        let new_hash = sha256_file(&payload)?;
        let installation = Installation {
            destination,
            package_type: BINARY,
        };
        // Keep the old executable mapped until the helper has returned.
        let mut running = Command::new(&installation.destination)
            .args(["/d", "/q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let status = install(&installation, &payload, &new_hash, &old_hash);
        let still_running = running.try_wait()?.is_none();
        running.wait()?;
        assert!(still_running);
        assert_eq!(status?, InstallStatus::Installed);
        assert_eq!(sha256_file(&installation.destination)?, new_hash);
        assert_eq!(sha256_file(&root.path().join("fff.exe.old"))?, old_hash);
        Ok(())
    }
}
