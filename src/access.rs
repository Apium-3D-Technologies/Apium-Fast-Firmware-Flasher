//! Inspect serial endpoint ownership and recover Linux USB serial connections.
use crate::devices::Device;
use anyhow::Result;
use serde::Serialize;
use std::{collections::HashMap, fmt, path::Path};

#[derive(Clone, Debug, Serialize)]
pub struct Owner {
    pub pid: u32,
    pub program: String,
    pub klipper: bool,
}

#[derive(Default)]
pub(crate) struct PortUsage {
    pub owners: Vec<Owner>,
    pub complete: bool,
}

impl PortUsage {
    pub fn in_use(&self) -> Option<bool> {
        if !self.owners.is_empty() {
            Some(true)
        } else {
            self.complete.then_some(false)
        }
    }
}

pub(crate) type PortUsageMap<'a> = HashMap<&'a Path, PortUsage>;

impl Owner {
    pub(crate) fn display_name(&self) -> String {
        self.program.replace(char::is_control, " ")
    }
}

impl fmt::Display for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (PID {})", self.display_name(), self.pid)
    }
}

mod release;
pub(crate) use release::{PortBusy, PortConflict, PortPolicy, release_for_protocol, release_port};

pub fn owners(device: &Device) -> Vec<Owner> {
    #[cfg(target_os = "linux")]
    {
        linux::owners_at(std::path::Path::new("/proc"), &device.ports)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut holders: Vec<_> = port_usage(device.ports.iter().map(|p| p.as_path()))
            .into_values()
            .flat_map(|usage| usage.owners)
            .collect();
        holders.sort_by_key(|owner| owner.pid);
        holders.dedup_by_key(|owner| owner.pid);
        holders
    }
}

/// Inspect existing handles without opening any serial port.
pub(crate) fn port_usage<'a>(ports: impl Iterator<Item = &'a Path>) -> PortUsageMap<'a> {
    #[cfg(target_os = "linux")]
    {
        linux::port_usage_at(Path::new("/proc"), ports, linux::processes_visible())
    }
    #[cfg(target_os = "macos")]
    {
        macos::port_usage(ports)
    }
    #[cfg(windows)]
    {
        windows::port_usage(ports)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = ports;
        HashMap::new()
    }
}

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{PORT_USAGE_WORKER_ARGUMENT, port_usage_worker};

pub(crate) fn is_klipper_owned(device: &Device) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let owners = owners(device);
    !owners.is_empty() && owners.iter().all(|owner| owner.klipper)
}

/// Called only for an explicitly requested operation, never during discovery.
pub fn prepare(device: &Device, allow_klipper_takeover: bool) -> Result<Device> {
    let device = crate::setup::prepare_active(device)?;
    #[cfg(target_os = "linux")]
    if allow_klipper_takeover && is_klipper_owned(&device) {
        return linux::takeover(&device);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = allow_klipper_takeover;
    release_port(&device)?;
    Ok(device)
}

#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux {
    use super::*;
    #[cfg(target_os = "linux")]
    use anyhow::{Context, ensure};
    use std::{
        collections::HashSet,
        fs,
        io::{Seek, Write},
        os::unix::fs::MetadataExt,
        path::PathBuf,
    };

    type FileIdentity = (u64, u64);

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

    fn file_identity(path: &Path) -> Option<FileIdentity> {
        fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }

    fn visit_port_owners(
        proc: &Path,
        ports: &HashSet<FileIdentity>,
        mut visit: impl FnMut(u32, &Path, HashSet<FileIdentity>),
    ) -> std::io::Result<bool> {
        if ports.is_empty() {
            return Ok(true);
        }
        let mut complete = true;
        for process in fs::read_dir(proc)? {
            let Ok(process) = process.inspect_err(|error| {
                complete &= error.kind() == std::io::ErrorKind::NotFound;
            }) else {
                continue;
            };
            let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let path = process.path();
            let Ok(fds) = fs::read_dir(path.join("fd")).inspect_err(|error| {
                complete &= error.kind() == std::io::ErrorKind::NotFound;
            }) else {
                continue;
            };
            let matches: HashSet<_> = fds
                .filter_map(|fd| {
                    fd.and_then(|fd| fs::metadata(fd.path()))
                        .inspect_err(|error| {
                            complete &= error.kind() == std::io::ErrorKind::NotFound;
                        })
                        .ok()
                        .map(|metadata| (metadata.dev(), metadata.ino()))
                })
                .filter(|identity| ports.contains(identity))
                .collect();
            if !matches.is_empty() {
                visit(pid, &path, matches);
            }
        }
        Ok(complete)
    }

    fn read_owner(pid: u32, path: &Path) -> Owner {
        let args = fs::read(path.join("cmdline")).unwrap_or_default();
        let program = fs::read_to_string(path.join("comm"))
            .unwrap_or_else(|_| "unknown".into())
            .trim()
            .to_owned();
        Owner {
            pid,
            program,
            klipper: is_klipper(&args),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn processes_visible() -> bool {
        // hidepid can omit entire PID directories, so a successful read_dir is insufficient.
        fs::read_to_string("/proc/mounts").is_ok_and(|mounts| {
            mounts.lines().any(|line| {
                let mut fields = line.split_whitespace().skip(1);
                fields.next() == Some("/proc")
                    && fields.next() == Some("proc")
                    && fields.next().is_some_and(|options| {
                        !options.split(',').any(|option| {
                            option.starts_with("hidepid=")
                                && option != "hidepid=0"
                                && option != "hidepid=off"
                        })
                    })
            })
        })
    }

    pub(super) fn port_usage_at<'a>(
        proc: &Path,
        ports: impl Iterator<Item = &'a Path>,
        visible: bool,
    ) -> PortUsageMap<'a> {
        let ports: HashMap<_, _> = ports
            .filter_map(|path| Some((path, file_identity(path)?)))
            .collect();
        let identities = ports.values().copied().collect();
        let mut owners: HashMap<_, Vec<_>> = HashMap::new();
        let scanned = visit_port_owners(proc, &identities, |pid, path, matches| {
            let owner = read_owner(pid, path);
            for identity in matches {
                owners.entry(identity).or_default().push(owner.clone());
            }
        });
        let Ok(complete) = scanned else {
            return HashMap::new();
        };
        for processes in owners.values_mut() {
            processes.sort_by_key(|owner| owner.pid);
        }
        ports
            .into_iter()
            .map(|(path, identity)| {
                let usage = PortUsage {
                    owners: owners.get(&identity).cloned().unwrap_or_default(),
                    complete: visible && complete,
                };
                (path, usage)
            })
            .collect()
    }

    pub(super) fn owners_at(proc: &Path, ports: &[PathBuf]) -> Vec<Owner> {
        let ports = ports.iter().filter_map(|p| file_identity(p)).collect();
        let mut result = Vec::new();
        let _ = visit_port_owners(proc, &ports, |pid, path, _| {
            result.push(read_owner(pid, path));
        });
        result.sort_by_key(|owner| owner.pid);
        result
    }

    #[cfg(target_os = "linux")]
    pub(super) fn takeover(device: &Device) -> Result<Device> {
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
            .map_err(|error| {
                let denied = error.kind() == std::io::ErrorKind::PermissionDenied;
                let error = anyhow::Error::from(error).context(format!(
                    "Automatic Klipper USB takeover could not open {} for writing", authorized.display()
                ));
                if denied && unsafe { libc::geteuid() } != 0 {
                    return error.context(crate::diagnostics::Remedy::new(
                        "permission_denied",
                        "Automatic Klipper USB takeover requires write access to USB sysfs. Run this FFF command with sudo or release the serial port manually.",
                    ));
                }
                error
            })?;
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

        #[test]
        fn port_owners_distinguish_interfaces_and_match_serial_aliases() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let free = temp.path().join("ttyACM0");
            let held = temp.path().join("ttyACM1");
            let alias = temp.path().join("serial-by-id");
            let missing = temp.path().join("ttyACM2");
            fs::write(&free, "")?;
            fs::write(&held, "")?;
            std::os::unix::fs::symlink(&held, &alias)?;
            let pid = std::process::id() + 1;
            let fds = temp.path().join(pid.to_string()).join("fd");
            fs::create_dir_all(&fds)?;
            std::os::unix::fs::symlink(&held, fds.join("3"))?;
            fs::write(fds.with_file_name("comm"), "monitor\n")?;
            let paths = [&free, &held, &alias, &missing];
            let owners = port_usage_at(temp.path(), paths.into_iter().map(|p| p.as_path()), true);
            assert_eq!(owners[free.as_path()].in_use(), Some(false));
            for path in [&held, &alias] {
                let processes = &owners[path.as_path()].owners;
                assert_eq!(processes.len(), 1);
                assert_eq!(processes[0].pid, pid);
                assert_eq!(processes[0].program, "monitor");
            }
            assert!(!owners.contains_key(missing.as_path()));
            assert!(port_usage_at(&missing, [free.as_path()].into_iter(), true).is_empty());
            let partial = port_usage_at(
                temp.path(),
                [free.as_path(), alias.as_path()].into_iter(),
                false,
            );
            assert_eq!(partial[free.as_path()].in_use(), None);
            assert_eq!(partial[alias.as_path()].in_use(), Some(true));
            Ok(())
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
