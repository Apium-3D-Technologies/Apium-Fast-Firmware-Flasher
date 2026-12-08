use super::{Owner, owners};
use crate::{boards::Protocol, devices::Device};
use anyhow::{Context, Result, ensure};
use std::{
    cell::RefCell,
    fmt, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub(crate) struct PortBusy {
    pub(crate) owners: Vec<Owner>,
}

impl fmt::Display for PortBusy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serial port in use. Close the owning application or use --kill-process.")?;
        for owner in &self.owners {
            write!(f, "\nOwner Process: {owner}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PortBusy {}

#[derive(Clone)]
pub(crate) struct PortConflict {
    pub(crate) port: String,
    pub(crate) owners: Vec<Owner>,
}

impl fmt::Display for PortConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} is held by:", self.port)?;
        for owner in &self.owners {
            write!(f, "\n{owner}")?;
        }
        Ok(())
    }
}

type Confirm = Box<dyn Fn(&PortConflict) -> Result<bool>>;

pub(crate) enum PortPolicy {
    Keep,
    Ask(Confirm),
    Terminate,
}

// Only the thread running the requested operation may act on its consent.
// Discovery, monitor reconnects and independent library callers default to Keep.
thread_local! {
    static POLICY: RefCell<PortPolicy> = const { RefCell::new(PortPolicy::Keep) };
}

pub(crate) struct PolicyGuard(PortPolicy);

impl PortPolicy {
    pub(crate) fn install(self) -> PolicyGuard {
        PolicyGuard(POLICY.replace(self))
    }
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        POLICY.replace(std::mem::replace(&mut self.0, PortPolicy::Keep));
    }
}

fn uses_serial_port(device: &Device, protocol: Protocol) -> bool {
    match protocol {
        Protocol::Swd | Protocol::Jtag | Protocol::ArduinoDfu | Protocol::Stm32Dfu => false,
        Protocol::Uf2 | Protocol::Picoboot => {
            !device.boot_ready(protocol) && device.pico_reset_interface.is_none()
        }
        _ => true,
    }
}

pub(crate) fn release_for_protocol(device: &Device, protocol: Protocol) -> Result<()> {
    if uses_serial_port(device, protocol) {
        release_port(device)?;
    }
    Ok(())
}

/// Check only the selected serial endpoint. In particular --port can also contain
/// an AVR USB selector, a file, or an arbitrary path supplied by a caller.
pub(crate) fn release_port(device: &Device) -> Result<()> {
    let Ok(path) = device.serial_path() else {
        return Ok(());
    };
    if !serial_endpoint(path) {
        return Ok(());
    }
    let holders = owners(device);
    if !holders.is_empty() {
        release(path, holders, || {
            // A confirmation can stay open while a USB board is unplugged.
            if device.vid.is_some() {
                device.revalidate(&crate::devices::scan()?)?;
            }
            Ok(owners(device))
        })?;
    }
    Ok(())
}

fn release(path: &Path, holders: Vec<Owner>, scan: impl Fn() -> Result<Vec<Owner>>) -> Result<()> {
    let busy = PortBusy { owners: holders };
    let label = path.to_string_lossy().replace(char::is_control, " ");
    if POLICY.with_borrow(|policy| matches!(policy, PortPolicy::Keep)) {
        return Err(busy.into());
    }
    let mut processes = Vec::new();
    for owner in &busy.owners {
        ensure!(
            owner.pid > 1 && owner.pid != std::process::id(),
            "Cannot terminate {owner}"
        );
        match Process::open(owner.pid) {
            Ok(process) => processes.push((owner, process)),
            Err(error) if exited(&error) => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("Cannot access {owner} on {label}"));
            }
        }
    }
    if !processes.is_empty() {
        let conflict = PortConflict {
            port: label.clone(),
            owners: processes
                .iter()
                .map(|(owner, _)| (*owner).clone())
                .collect(),
        };
        let approved = POLICY.with_borrow(|policy| match policy {
            PortPolicy::Keep => Ok(false),
            PortPolicy::Ask(ask) => ask(&conflict),
            PortPolicy::Terminate => {
                crate::cli::progress::suspend_active(|| eprintln!("{conflict}"));
                Ok(true)
            }
        })?;
        if !approved {
            return Err(busy.into());
        }
    }
    let start = Instant::now();
    let mut sent = false;
    let mut forced = false;
    loop {
        let current = scan()?;
        if current.is_empty() {
            return Ok(());
        }
        // A newly arrived holder needs its own authorization. Never extend the
        // original prompt to a restarted service or a different process.
        if current.iter().any(|holder| {
            !processes
                .iter()
                .any(|(owner, _)| owner.pid == holder.pid && owner.program == holder.program)
        }) {
            return Err(PortBusy { owners: current }.into());
        }
        let force = start.elapsed() >= Duration::from_secs(2);
        if !sent || (force && !forced) {
            for (index, holder) in current.iter().enumerate() {
                if index > 0
                    && !scan()?
                        .iter()
                        .any(|owner| owner.pid == holder.pid && owner.program == holder.program)
                {
                    continue;
                }
                let (_, process) = processes
                    .iter()
                    .find(|(owner, _)| owner.pid == holder.pid)
                    .unwrap();
                if let Err(error) = process.terminate(force)
                    && !exited(&error)
                {
                    return Err(error)
                        .with_context(|| format!("Cannot terminate {holder} on {label}"));
                }
            }
            sent = true;
            forced = force;
            continue;
        }
        if start.elapsed() >= Duration::from_secs(6) {
            return Err(PortBusy { owners: current }.into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
fn serial_endpoint(path: &Path) -> bool {
    super::windows::port_name(path).is_some()
}

#[cfg(unix)]
fn serial_endpoint(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.file_type().is_char_device() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = meta.rdev();
        let subsystem = format!(
            "/sys/dev/char/{}:{}/subsystem",
            libc::major(dev),
            libc::minor(dev)
        );
        if path.parent() == Some(Path::new("/dev/pts")) {
            return path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|n| n.parse::<u32>().is_ok());
        }
        !matches!(
            path.to_str(),
            Some("/dev/tty" | "/dev/console" | "/dev/tty0" | "/dev/ptmx")
        ) && std::fs::read_link(subsystem).is_ok_and(|link| link.ends_with("tty"))
    }
    #[cfg(target_os = "macos")]
    {
        path.parent() == Some(Path::new("/dev"))
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("cu.") || n.starts_with("tty."))
    }
}

#[cfg(unix)]
fn exited(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ESRCH)
}

#[cfg(windows)]
fn exited(error: &io::Error) -> bool {
    error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER as i32)
}

#[cfg(windows)]
struct Process(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl Process {
    fn open(pid: u32) -> io::Result<Self> {
        use windows_sys::Win32::System::Threading::{PROCESS_SYNCHRONIZE, PROCESS_TERMINATE};
        super::windows::open_process(pid, PROCESS_TERMINATE | PROCESS_SYNCHRONIZE)
            .map(Self)
            .ok_or_else(io::Error::last_os_error)
    }
    fn terminate(&self, _force: bool) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0,
            System::Threading::{TerminateProcess, WaitForSingleObject},
        };
        let handle = self.0.as_raw_handle();
        if unsafe { TerminateProcess(handle, 1) } == 0 {
            let error = io::Error::last_os_error();
            if unsafe { WaitForSingleObject(handle, 0) } != WAIT_OBJECT_0 {
                return Err(error);
            }
        }
        if unsafe { WaitForSingleObject(handle, 3000) } != WAIT_OBJECT_0 {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Waiting for process termination",
            ));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
struct Process(std::os::fd::OwnedFd);

#[cfg(target_os = "linux")]
impl Process {
    fn open(pid: u32) -> io::Result<Self> {
        use std::os::fd::FromRawFd;
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe {
            std::os::fd::OwnedFd::from_raw_fd(fd as i32)
        }))
    }
    fn terminate(&self, force: bool) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        let rc = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                sig,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
struct Process {
    pid: i32,
    started: (u64, u64),
}

#[cfg(target_os = "macos")]
impl Process {
    fn open(pid: u32) -> io::Result<Self> {
        let pid = i32::try_from(pid).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return Err(io::Error::last_os_error());
        }
        let info = unsafe { info.assume_init() };
        Ok(Self {
            pid,
            started: (info.pbi_start_tvsec, info.pbi_start_tvusec),
        })
    }
    fn terminate(&self, force: bool) -> io::Result<()> {
        if Self::open(self.pid as u32)?.started != self.started {
            return Err(io::Error::other(
                "The port owner changed while waiting for confirmation",
            ));
        }
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        if unsafe { libc::kill(self.pid, sig) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        process::{Command, Stdio},
    };

    #[test]
    fn consent_applies_only_to_the_listed_process() -> Result<()> {
        // The helper exits on stdin EOF even when an assertion fails.
        #[cfg(windows)]
        let mut command = Command::new(crate::setup::system_directory()?.join("sort.exe"));
        #[cfg(unix)]
        let mut command = Command::new("cat");
        let child = RefCell::new(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let holder = Owner {
            pid: child.borrow().id(),
            program: "test-holder".into(),
            klipper: false,
        };
        let path = Path::new("test-port");
        let scan = || {
            if child.borrow_mut().try_wait()?.is_none() {
                Ok(vec![holder.clone()])
            } else {
                Ok(Vec::new())
            }
        };

        assert!(release(path, scan()?, scan).unwrap_err().is::<PortBusy>());
        for answer in [false, true] {
            let pid = holder.pid;
            let _guard = PortPolicy::Ask(Box::new(move |conflict| {
                assert_eq!(conflict.port, "test-port");
                assert_eq!(conflict.owners.len(), 1);
                assert_eq!(conflict.owners[0].pid, pid);
                assert_eq!(conflict.owners[0].program, "test-holder");
                Ok(answer)
            }))
            .install();
            if answer {
                let changed = || {
                    Ok(vec![Owner {
                        program: "replacement".into(),
                        ..holder.clone()
                    }])
                };
                assert!(
                    release(path, scan()?, changed)
                        .unwrap_err()
                        .is::<PortBusy>()
                );
                assert!(child.borrow_mut().try_wait()?.is_none());
                release(path, scan()?, scan)?;
                assert!(child.borrow_mut().try_wait()?.is_some());
            } else {
                assert!(release(path, scan()?, scan).unwrap_err().is::<PortBusy>());
                assert!(child.borrow_mut().try_wait()?.is_none());
            }
        }
        Ok(())
    }
}
