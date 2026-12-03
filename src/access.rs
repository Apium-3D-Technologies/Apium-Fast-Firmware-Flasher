//! Recover a selected Linux USB serial connection without terminating its owner.
use crate::devices::Device;
use anyhow::Result;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Owner {
    pub pid: u32,
    pub program: String,
    pub klipper: bool,
}

pub fn owners(device: &Device) -> Vec<Owner> {
    #[cfg(target_os = "linux")]
    {
        linux::owners_at(std::path::Path::new("/proc"), &device.ports)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        Vec::new()
    }
}

pub(crate) fn is_klipper_owned(device: &Device) -> bool {
    let owners = owners(device);
    !owners.is_empty() && owners.iter().all(|owner| owner.klipper)
}

/// Called only for an explicitly requested operation, never during discovery.
pub fn prepare(device: &Device, allow_klipper_takeover: bool) -> Result<Device> {
    let device = crate::setup::prepare_active(device)?;
    #[cfg(target_os = "linux")]
    {
        linux::prepare(&device, allow_klipper_takeover)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = allow_klipper_takeover;
        Ok(device.clone())
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux {
    use super::*;
    #[cfg(target_os = "linux")]
    use anyhow::{Context, ensure};
    use std::{
        fs,
        io::{Seek, Write},
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
    };

    fn cycle_authorization(
        control: &mut (impl Write + Seek),
        mut restore: impl FnMut() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let disconnect = control.write_all(b"0");
        // Restore even if the disconnect or rewind reported an error.
        if control
            .rewind()
            .and_then(|()| control.write_all(b"1"))
            .is_err()
        {
            restore()?;
        }
        disconnect
    }

    fn is_klipper(args: &[u8]) -> bool {
        let mut args = args
            .split(|b| *b == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| std::str::from_utf8(arg).unwrap_or(""));
        let executable = Path::new(args.next().unwrap_or(""))
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if executable == "klippy.py" {
            return true;
        }
        if !executable
            .strip_prefix("python")
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        {
            return false;
        }
        for arg in args {
            if matches!(arg, "-m" | "-c") {
                return false;
            }
            if arg.starts_with('-') {
                continue;
            }
            return Path::new(arg)
                .file_name()
                .is_some_and(|name| name == "klippy.py");
        }
        false
    }

    pub(super) fn owners_at(proc: &Path, ports: &[PathBuf]) -> Vec<Owner> {
        let ports: Vec<_> = ports
            .iter()
            .filter_map(|p| fs::metadata(p).ok().map(|m| (m.dev(), m.ino())))
            .collect();
        let mut result = Vec::new();
        let Ok(processes) = fs::read_dir(proc) else {
            return result;
        };
        for process in processes.flatten() {
            let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let Ok(fds) = fs::read_dir(process.path().join("fd")) else {
                continue;
            };
            if !fds.flatten().any(|fd| {
                fs::metadata(fd.path()).is_ok_and(|m| ports.contains(&(m.dev(), m.ino())))
            }) {
                continue;
            }
            let args = fs::read(process.path().join("cmdline")).unwrap_or_default();
            let program = fs::read_to_string(process.path().join("comm"))
                .unwrap_or_else(|_| "unknown".into())
                .trim()
                .to_owned();
            result.push(Owner {
                pid,
                program,
                klipper: is_klipper(&args),
            });
        }
        result.sort_by_key(|owner| owner.pid);
        result
    }

    #[cfg(target_os = "linux")]
    pub(super) fn prepare(device: &Device, allow_klipper_takeover: bool) -> Result<Device> {
        let holders = super::owners(device);
        if holders.is_empty() {
            return Ok(device.clone());
        }
        ensure!(
            holders.iter().all(|p| p.klipper),
            crate::diagnostics::Remedy::new(
                "port_busy",
                format!(
                    "Serial connection is in use: {holders:?}. Close the owning application before retrying."
                )
            )
        );
        ensure!(
            allow_klipper_takeover,
            crate::diagnostics::Remedy::new(
                "port_busy",
                format!(
                    "Klipper owns the port: {holders:?}. Free the port or explicitly allow a temporary USB disconnect (--allow-klipper-takeover)."
                )
            )
        );
        ensure!(
            device.board_candidates.len() == 1 && device.location.is_some(),
            "Klipper owns this connection, but its board profile is ambiguous. Select a supported device first."
        );
        let path = device.serial_path()?;
        let parent = crate::devices::linux_usb_parent(path, "tty")
            .context("Cannot map the selected serial port to a physical USB device")?;
        // Revalidate identity immediately before changing the selected USB device.
        let current = crate::devices::scan()?;
        let selected = crate::devices::by_id(&current, &device.id)?;
        ensure!(
            device.same_attachment(selected),
            "USB connection changed before takeover"
        );
        ensure!(
            device.ports.len() == 1 && selected.ports.len() == 1,
            "Automatic takeover requires a single-interface serial target"
        );
        ensure!(
            crate::devices::linux_usb_parent(selected.serial_path()?, "tty").as_ref()
                == Some(&parent),
            "USB port changed before takeover"
        );
        let authorized = parent.join("authorized");
        // Open before disconnecting: permission failures must leave USB untouched.
        let mut control = fs::OpenOptions::new().write(true).open(&authorized)
            .context("Automatic Klipper USB takeover needs write access to the selected USB authorized attribute; run this operation with the required Linux permissions")?;
        cycle_authorization(&mut control, || fs::write(&authorized, b"1")).context(
            "USB takeover failed; if the device is absent, reconnect the selected board",
        )?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let snapshot = crate::devices::scan()?;
            let matches: Vec<_> = snapshot
                .iter()
                .filter(|d| {
                    d.location == device.location
                        && d.vid == device.vid
                        && d.pid == device.pid
                        && d.serial == device.serial
                        && d.ports.len() == 1
                })
                .collect();
            if let [current] = matches.as_slice() {
                return Ok((*current).clone());
            }
            ensure!(
                std::time::Instant::now() < deadline,
                "Selected USB device did not return after Klipper takeover"
            );
            std::thread::sleep(crate::devices::POLL_INTERVAL);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn usb_authorization_is_restored_even_when_control_operations_fail() {
            struct Control {
                fail_disconnect: bool,
                fail_seek: bool,
                writes: Vec<u8>,
            }
            impl Write for Control {
                fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                    self.writes.extend_from_slice(bytes);
                    if bytes == b"0" && self.fail_disconnect {
                        return Err(std::io::Error::other("disconnect failed"));
                    }
                    Ok(bytes.len())
                }
                fn flush(&mut self) -> std::io::Result<()> {
                    Ok(())
                }
            }
            impl Seek for Control {
                fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
                    if self.fail_seek {
                        Err(std::io::Error::other("seek failed"))
                    } else {
                        Ok(0)
                    }
                }
            }
            for fail_disconnect in [false, true] {
                for fail_seek in [false, true] {
                    let mut control = Control {
                        fail_disconnect,
                        fail_seek,
                        writes: Vec::new(),
                    };
                    let mut restored = false;
                    let result = cycle_authorization(&mut control, || {
                        restored = true;
                        Ok(())
                    });
                    assert_eq!(result.is_err(), fail_disconnect);
                    assert!(restored || control.writes.ends_with(b"1"));
                }
            }
        }

        #[test]
        fn unrelated_python_scripts_and_command_arguments_are_not_klipper() {
            assert!(!is_klipper(b"terminal\0/path/klippy.py\0"));
            assert!(!is_klipper(b"python3\0other.py\0/path/klippy.py\0"));
            assert!(!is_klipper(b"python3\0-m\0klippy.py\0"));
            assert!(is_klipper(
                b"/usr/bin/python3.11\0-E\0/home/pi/klipper/klippy/klippy.py\0printer.cfg\0"
            ));
        }
        #[test]
        fn owners_are_matched_to_the_selected_port_and_exact_script_name() {
            let temp = tempfile::tempdir().unwrap();
            let port = temp.path().join("ttyACM0");
            fs::write(&port, "").unwrap();
            for (pid, args, selected) in [
                (
                    123,
                    b"python\0/home/pi/klipper/klippy/klippy.py\0".as_slice(),
                    true,
                ),
                (124, b"terminal\0klippy.py.log\0".as_slice(), true),
                (125, b"python\0/klippy.py\0".as_slice(), false),
            ] {
                let dir = temp.path().join(pid.to_string());
                fs::create_dir_all(dir.join("fd")).unwrap();
                fs::write(dir.join("cmdline"), args).unwrap();
                fs::write(dir.join("comm"), "python\n").unwrap();
                if selected {
                    std::os::unix::fs::symlink(&port, dir.join("fd/3")).unwrap();
                }
            }
            let owners = owners_at(temp.path(), &[port]);
            assert_eq!(owners.len(), 2);
            assert!(owners[0].klipper);
            assert!(!owners[1].klipper);
        }
    }
}

/// Internal Linux continuation; invoked by sudo after scoped permission setup.
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn resume_group_worker() -> Result<()> {
    use anyhow::{Context, ensure};
    use std::{
        ffi::{CStr, CString},
        os::unix::process::CommandExt,
    };
    let args: Vec<_> = std::env::args_os().collect();
    ensure!(
        args.len() >= 8 && args[6] == "--",
        "Invalid group continuation"
    );
    let uid: libc::uid_t = args[2].to_str().context("Invalid UID")?.parse()?;
    ensure!(
        uid != 0
            && unsafe { libc::geteuid() } == 0
            && std::env::var("SUDO_UID")
                .ok()
                .and_then(|value| value.parse::<libc::uid_t>().ok())
                == Some(uid),
        "Group continuation requires sudo for the invoking account"
    );
    let snapshot = crate::devices::scan()?;
    let device = crate::devices::by_id(&snapshot, args[3].to_str().context("Invalid device ID")?)?;
    ensure!(
        args[4].to_str() == Some(device.attachment.as_str()),
        "Selected attachment changed during permission setup"
    );
    let entry = unsafe { libc::getpwuid(uid) };
    ensure!(!entry.is_null(), "Original Linux account is unavailable");
    let (name, gid, home) = unsafe {
        (
            CString::new(CStr::from_ptr((*entry).pw_name).to_bytes())?,
            (*entry).pw_gid,
            CStr::from_ptr((*entry).pw_dir)
                .to_string_lossy()
                .into_owned(),
        )
    };
    ensure!(
        unsafe { libc::initgroups(name.as_ptr(), gid) } == 0,
        "Could not refresh supplementary groups"
    );
    ensure!(
        unsafe { libc::setgid(gid) } == 0
            && unsafe { libc::setuid(uid) } == 0
            && unsafe { libc::geteuid() } == uid,
        "Could not return to the original unprivileged account"
    );
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .env("HOME", home)
        .env("USER", name.to_string_lossy().as_ref())
        .env("LOGNAME", name.to_string_lossy().as_ref())
        .args(&args[7..])
        .env("_FFF_RESUME_DEVICE", &args[3])
        .env("_FFF_RESUME_ATTACHMENT", &args[4])
        .env("_FFF_RESUME_PORT", &args[5]);
    Err(command.exec()).context("Could not resume the original FFF command")
}
