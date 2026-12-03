//! Vendor-signed macOS bridge drivers. OS extension/accessory approval remains
//! with macOS; FFF never changes SIP or accessory-security policy.
use super::{Options, Step};
use crate::{cli::progress::Bar, devices::Device};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const SILABS_URL: &str = "https://www.silabs.com/documents/public/software/Mac_OSX_VCP_Driver.zip";
const WCH_URL: &str = "https://file.wch.cn/download/file?id=369";
const WCH_HASH: &str = "4cf55d1602a0256ba50d75296457ae0897e07826fc59c34ba61d1781a7e5821b";

fn administrator() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn run(command: &mut Command, context: &str) -> Result<String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .with_context(|| context.to_owned())?;
    ensure!(
        output.status.success(),
        "{context}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn find(root: &Path, name: &str) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        if entry.file_name() == name {
            return Ok(Some(entry.path()));
        }
        if kind.is_dir()
            && let Some(path) = find(&entry.path(), name)?
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn archive(id: &str, offline: bool) -> Result<PathBuf> {
    let directory = crate::aliases::configuration_root()?.join("fff/driver-cache");
    fs::create_dir_all(&directory)?;
    let path = directory.join(format!("{id}-macos.zip"));
    if !path.is_file() {
        ensure!(
            !offline,
            "Offline driver package missing: {}. Re-run fff setup online, or place the official archive here.",
            path.display()
        );
        let download = tempfile::NamedTempFile::new_in(&directory)?;
        let url = if id == "ch340" { WCH_URL } else { SILABS_URL };
        run(
            Command::new("/usr/bin/curl")
                .args([
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--max-time",
                    "120",
                    "--output",
                ])
                .arg(download.path())
                .arg(url),
            "Could not download official macOS driver; visit https://www.silabs.com/software-and-tools/usb-to-uart-bridge-vcp-drivers or https://www.wch-ic.com/downloads/CH34XSER_MAC_ZIP.html",
        )?;
        ensure!(
            download.as_file().metadata()?.len() <= 64 * 1024 * 1024,
            "Driver archive exceeds size limit"
        );
        download.persist_noclobber(&path)?;
    }
    if id == "ch340" {
        ensure!(
            format!("{:x}", Sha256::digest(fs::read(&path)?)) == WCH_HASH,
            "WCH archive changed; expected the reviewed macOS 2.1 package. Remove {} and run fff setup again after updating the pin.",
            path.display()
        );
    }
    Ok(path)
}

pub(super) fn configure(
    options: &Options,
    interactive: bool,
    devices: &[Device],
    _progress: &Bar,
) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    for (id, vid, publisher) in [
        ("cp210x", 0x10c4, "Silicon Laboratories"),
        ("ch340", 0x1a86, "Nanjing Qinheng Microelectronics"),
    ] {
        if !options.prepare_all
            && !devices
                .iter()
                .any(|device| device.vid == Some(vid) && device.ports.is_empty())
        {
            continue;
        }
        if options.check {
            steps.push(Step::new(
                id,
                "setup_available",
                "Official signed macOS driver can be prepared by fff setup",
            ));
            continue;
        }
        ensure!(
            interactive || administrator(),
            "macOS driver setup requires an administrator process in this output mode. Run: sudo fff setup --yes --allow-download. If macOS requests accessory or extension approval, approve it in System Settings and repeat the original command."
        );
        ensure!(
            options.yes || interactive,
            "Run fff setup --yes to configure drivers"
        );
        let archive = archive(
            id,
            options.offline || (!options.allow_download && !interactive),
        )?;
        let directory = tempfile::tempdir()?;
        run(
            Command::new("/usr/bin/tar")
                .args(["-xf"])
                .arg(&archive)
                .arg("-C")
                .arg(directory.path()),
            "Could not unpack the official driver",
        )?;
        if id == "ch340" {
            let package =
                find(directory.path(), "CH34xVCPDriver.pkg")?.context("WCH package missing")?;
            let signature = run(
                Command::new("/usr/sbin/pkgutil")
                    .arg("--check-signature")
                    .arg(&package),
                "WCH installer signature rejected",
            )?;
            ensure!(
                signature.contains(publisher) && signature.contains("5JZGQTGU4W"),
                "Unexpected WCH package publisher"
            );
            run(
                Command::new("/usr/sbin/spctl")
                    .args(["--assess", "--type", "install"])
                    .arg(&package),
                "macOS rejected the WCH installer",
            )?;
            let mut command = if administrator() {
                Command::new("/usr/sbin/installer")
            } else {
                let mut command = Command::new("/usr/bin/sudo");
                command.arg("--").arg("/usr/sbin/installer");
                command
            };
            command
                .arg("-pkg")
                .arg(&package)
                .args(["-target", "/"])
                .stdin(Stdio::inherit());
            ensure!(
                command.status()?.success(),
                "WCH installation failed; check System Settings for extension approval"
            );
        } else {
            let dmg = find(directory.path(), "SiLabsUSBDriverDisk.dmg")?
                .context("Silicon Labs disk image missing")?;
            let mount = directory.path().join("mounted");
            fs::create_dir(&mount)?;
            run(
                Command::new("/usr/bin/hdiutil")
                    .args(["attach", "-readonly", "-nobrowse", "-mountpoint"])
                    .arg(&mount)
                    .arg(&dmg),
                "Could not mount Silicon Labs driver",
            )?;
            let install = (|| -> Result<()> {
                let app = find(&mount, "CP210xVCPDriver.app")?
                    .context("CP210x driver application missing")?;
                let signature = run(
                    Command::new("/usr/bin/codesign")
                        .args(["--verify", "--deep", "--strict"])
                        .arg(&app),
                    "Silicon Labs signature rejected",
                )?;
                let _ = signature;
                let identity = run(
                    Command::new("/usr/bin/codesign")
                        .args(["-dv", "--verbose=4"])
                        .arg(&app),
                    "Could not read Silicon Labs publisher",
                )?;
                ensure!(identity.contains(publisher), "Unexpected CP210x publisher");
                run(
                    Command::new("/usr/sbin/spctl")
                        .args(["--assess", "--type", "execute"])
                        .arg(&app),
                    "macOS rejected the Silicon Labs application",
                )?;
                let version = run(
                    Command::new("/usr/libexec/PlistBuddy")
                        .args(["-c", "Print :CFBundleShortVersionString"])
                        .arg(app.join("Contents/Info.plist")),
                    "Missing CP210x version",
                )?;
                ensure!(
                    version.trim() == "6.0.3",
                    "Unreviewed CP210x version {}; expected 6.0.3",
                    version.trim()
                );
                // System extensions must live in /Applications before activation.
                let destination = Path::new("/Applications/CP210xVCPDriver.app");
                ensure!(
                    !destination.exists(),
                    "CP210x driver is already installed. Enable it under System Settings > Login Items & Extensions; then repeat the command"
                );
                ensure!(
                    interactive,
                    "CP210x activation can require a system approval dialog. Open the official installer interactively, approve the extension, then repeat this command"
                );
                let status = Command::new("/usr/bin/sudo")
                    .args(["--", "/usr/bin/ditto"])
                    .arg(&app)
                    .arg(destination)
                    .status()?;
                ensure!(status.success(), "Could not install CP210x application");
                ensure!(
                    Command::new("/usr/bin/open")
                        .arg(destination)
                        .status()?
                        .success(),
                    "Could not start CP210x activation"
                );
                Ok(())
            })();
            let detach = run(
                Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount),
                "Could not detach driver disk image",
            );
            install?;
            detach?;
        }
        steps.push(Step::new(id, "configured", "Signed vendor driver prepared. Approve any required extension/accessory request in System Settings; FFF rechecks this connection before continuing."));
    }
    if steps.is_empty() {
        steps.push(Step::new("macos-usb", "system_managed", "Approve a blocked USB accessory in System Settings > Privacy & Security. https://support.apple.com/en-us/102282"));
    }
    Ok(steps)
}
