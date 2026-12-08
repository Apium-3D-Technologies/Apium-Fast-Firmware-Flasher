use super::{Owner, PortUsageMap};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    fs::File,
    io::{BufRead, BufReader, Write},
    mem::{align_of, size_of},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
            ERROR_MORE_DATA, ERROR_SUCCESS, HANDLE,
        },
        Storage::FileSystem::{
            FILE_READ_DATA, FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_WRITE_DATA, GetFileType,
            QueryDosDeviceW,
        },
        System::{
            Registry::{
                HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegEnumValueW,
                RegOpenKeyExW,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                CREATE_NO_WINDOW, GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
    },
    w,
};

pub const PORT_USAGE_WORKER_ARGUMENT: &str = "--fff-port-usage-worker";
const WORKER_TIMEOUT: Duration = Duration::from_secs(2);
const HANDLE_SCAN_TIMEOUT: Duration = Duration::from_millis(1500);
const HANDLE_SCAN_THREADS: usize = 16;
const SYSTEM_EXTENDED_HANDLE_INFORMATION: i32 = 64;
const OBJECT_NAME_INFORMATION: i32 = 1;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xc0000004_u32 as i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct HandleEntry {
    object: usize,
    pid: usize,
    handle: usize,
    access: u32,
    backtrace_index: u16,
    object_type: u16,
    attributes: u32,
    reserved: u32,
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: i32, buf: *mut c_void, len: u32, needed: *mut u32) -> i32;
    fn NtQueryObject(
        handle: HANDLE,
        class: i32,
        buf: *mut c_void,
        len: u32,
        needed: *mut u32,
    ) -> i32;
}

#[derive(Deserialize, Serialize)]
enum WorkerEvent {
    Owner {
        device: String,
        pid: u32,
        program: String,
    },
    Port {
        port: String,
        device: String,
    },
    Complete,
}

enum HandleScanEvent {
    Owner { device: String, pid: u32 },
    Finished { complete: bool },
}

pub(super) fn port_usage<'a>(ports: impl Iterator<Item = &'a Path>) -> PortUsageMap<'a> {
    let ports: HashMap<_, _> = ports
        .filter_map(|path| Some((path, port_name(path)?)))
        .collect();
    if ports.is_empty() {
        return PortUsageMap::new();
    }
    let Ok(mut report) = collect_report(ports.values()) else {
        return PortUsageMap::new();
    };
    let mut mapped = HashMap::new();
    let mut owners: HashMap<_, Vec<_>> = HashMap::new();
    let mut complete = false;
    for line in BufReader::new(&mut report).lines().map_while(Result::ok) {
        match serde_json::from_str::<WorkerEvent>(&line) {
            Ok(WorkerEvent::Port { port, device }) => {
                mapped.insert(port, device);
            }
            Ok(WorkerEvent::Owner {
                device,
                pid,
                program,
            }) => {
                owners.entry(device).or_default().push(Owner {
                    pid,
                    program,
                    klipper: false,
                });
            }
            Ok(WorkerEvent::Complete) => complete = true,
            Err(_) => {}
        }
    }
    ports
        .into_iter()
        .filter_map(|(path, port)| {
            let device = mapped.get(&port)?;
            let mut owners = owners.get(device).cloned().unwrap_or_default();
            owners.sort_by_key(|owner| owner.pid);
            owners.dedup_by_key(|owner| owner.pid);
            Some((path, super::PortUsage { owners, complete }))
        })
        .collect()
}

fn collect_report<'a>(ports: impl Iterator<Item = &'a String>) -> Result<File> {
    // Driver name queries can block. A worker also releases every duplicated handle on timeout.
    let report = tempfile::NamedTempFile::new()?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg(PORT_USAGE_WORKER_ARGUMENT)
        .args(ports.collect::<HashSet<_>>())
        .stdin(Stdio::null())
        .stdout(Stdio::from(report.reopen()?))
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let start = Instant::now();
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        if start.elapsed() >= WORKER_TIMEOUT {
            let _ = child.kill();
            // A driver can delay process termination. The completed records are already readable.
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(report.into_file())
}

pub(super) fn port_name(path: &Path) -> Option<String> {
    let name = path.to_str()?.to_ascii_uppercase();
    let name = name.strip_prefix(r"\\.\").unwrap_or(&name);
    let number = name.strip_prefix("COM")?;
    (!number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| name.to_owned())
}

pub fn port_usage_worker(args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    let mut out = std::io::stdout().lock();
    let registry = serial_registry();
    let mut devices = HashSet::new();
    for port in args.filter_map(|arg| port_name(Path::new(&arg))) {
        if let Some(device) = dos_device(&port).or_else(|| registry.get(&port).cloned()) {
            devices.insert(device.clone());
            emit(&mut out, WorkerEvent::Port { port, device })?;
        }
    }
    if !devices.is_empty() && inspect_handles(&devices, &mut out)? {
        emit(&mut out, WorkerEvent::Complete)?;
    }
    Ok(())
}

fn emit(out: &mut impl Write, event: WorkerEvent) -> Result<()> {
    serde_json::to_writer(&mut *out, &event)?;
    writeln!(out)?;
    out.flush()?;
    Ok(())
}

fn dos_device(port: &str) -> Option<String> {
    let port: Vec<_> = port.encode_utf16().chain([0]).collect();
    let mut buffer = [0_u16; 1024];
    let len = unsafe { QueryDosDeviceW(port.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
    (len > 0).then(|| wide_name(&buffer))
}

fn serial_registry() -> HashMap<String, String> {
    let mut ports = HashMap::new();
    let mut key = ptr::null_mut();
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            w!("HARDWARE\\DEVICEMAP\\SERIALCOMM"),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if opened != ERROR_SUCCESS {
        return ports;
    }
    for index in 0.. {
        let mut device = [0_u16; 1024];
        let mut port = [0_u16; 256];
        let mut device_len = device.len() as u32;
        let mut port_bytes = size_of_val(&port) as u32;
        let mut kind = 0;
        let status = unsafe {
            RegEnumValueW(
                key,
                index,
                device.as_mut_ptr(),
                &mut device_len,
                ptr::null(),
                &mut kind,
                port.as_mut_ptr().cast(),
                &mut port_bytes,
            )
        };
        if status == ERROR_SUCCESS && kind == REG_SZ {
            ports.insert(wide_name(&port), wide_name(&device));
        } else if status != ERROR_SUCCESS && status != ERROR_MORE_DATA {
            break;
        }
    }
    unsafe { RegCloseKey(key) };
    ports
}

fn wide_name(chars: &[u16]) -> String {
    let end = chars.iter().position(|&ch| ch == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..end]).to_ascii_uppercase()
}

fn inspect_handles(devices: &HashSet<String>, out: &mut impl Write) -> Result<bool> {
    // A regular file provides the runtime type index shared by files and serial handles.
    let reference = File::open(std::env::current_exe()?)?;
    let Some(mut entries) = system_handles() else {
        return Ok(false);
    };
    let current = std::process::id() as usize;
    let Some(reference_type) = entries
        .iter()
        .find(|entry| entry.pid == current && entry.handle == reference.as_raw_handle() as usize)
        .map(|entry| entry.object_type)
    else {
        return Ok(false);
    };
    entries.retain(|entry| entry.pid != current && entry.object_type == reference_type);
    let session = process_session(current as u32);
    let mut sessions = HashMap::new();
    entries.sort_by_cached_key(|entry| {
        let same_session = session.is_some()
            && *sessions
                .entry(entry.pid)
                .or_insert_with(|| process_session(entry.pid as u32))
                == session;
        let read_write =
            entry.access & (FILE_READ_DATA | FILE_WRITE_DATA) == (FILE_READ_DATA | FILE_WRITE_DATA);
        (!same_session, !read_write)
    });

    // Both handle queries can wait on unrelated I/O. Schedule individual handles so a
    // stalled query cannot block every other handle in the same process.
    let deadline = Instant::now() + HANDLE_SCAN_TIMEOUT;
    let threads = entries.len().min(HANDLE_SCAN_THREADS);
    let entries = Arc::new(entries);
    let devices = Arc::new(devices.clone());
    let next = Arc::new(AtomicUsize::new(0));
    let (sender, receiver) = mpsc::channel();
    for _ in 0..threads {
        let entries = Arc::clone(&entries);
        let devices = Arc::clone(&devices);
        let next = Arc::clone(&next);
        let sender = sender.clone();
        thread::Builder::new().spawn(move || {
            query_handles(&entries, &devices, &next, &sender);
        })?;
    }
    drop(sender);

    let mut owners = HashSet::new();
    let mut complete = true;
    let mut finished = 0;
    while finished < threads {
        let Ok(event) = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        else {
            return Ok(false);
        };
        match event {
            HandleScanEvent::Owner { device, pid } if owners.insert((device.clone(), pid)) => {
                emit(
                    out,
                    WorkerEvent::Owner {
                        device,
                        pid,
                        program: process_name(pid),
                    },
                )?;
            }
            HandleScanEvent::Owner { .. } => {}
            HandleScanEvent::Finished {
                complete: thread_complete,
            } => {
                complete &= thread_complete;
                finished += 1;
            }
        }
    }
    Ok(complete)
}

fn query_handles(
    entries: &[HandleEntry],
    devices: &HashSet<String>,
    next: &AtomicUsize,
    sender: &mpsc::Sender<HandleScanEvent>,
) {
    let mut processes = HashMap::new();
    let mut complete = true;
    while let Some(entry) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
        let pid = entry.pid as u32;
        let process = processes.entry(pid).or_insert_with(|| {
            open_process(pid, PROCESS_DUP_HANDLE).ok_or_else(std::io::Error::last_os_error)
        });
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                complete &= error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32);
                continue;
            }
        };
        let mut handle = ptr::null_mut();
        let copied = unsafe {
            DuplicateHandle(
                process.as_raw_handle(),
                entry.handle as HANDLE,
                GetCurrentProcess(),
                &mut handle,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if copied == 0 {
            complete &= last_error_is(ERROR_INVALID_HANDLE);
            continue;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let kind = unsafe { GetFileType(handle.as_raw_handle()) };
        if matches!(kind, FILE_TYPE_DISK | FILE_TYPE_PIPE) {
            continue;
        }
        match object_name(&handle) {
            Some(device) if devices.contains(&device) => {
                if sender.send(HandleScanEvent::Owner { device, pid }).is_err() {
                    return;
                }
            }
            Some(_) => {}
            None => complete = false,
        }
    }
    let _ = sender.send(HandleScanEvent::Finished { complete });
}

fn process_session(pid: u32) -> Option<u32> {
    let mut session = 0;
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

fn last_error_is(code: u32) -> bool {
    std::io::Error::last_os_error().raw_os_error() == Some(code as i32)
}

pub(super) fn open_process(pid: u32, access: u32) -> Option<OwnedHandle> {
    let handle = unsafe { OpenProcess(access, 0, pid) };
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn process_name(pid: u32) -> String {
    let mut name = [0_u16; 1024];
    let mut size = name.len() as u32;
    if let Some(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
        && unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &mut size)
        } != 0
    {
        let path = String::from_utf16_lossy(&name[..size as usize]);
        if let Some(name) = Path::new(&path).file_name() {
            return name.to_string_lossy().into_owned();
        }
    }
    "unknown".into()
}

fn system_handles() -> Option<Vec<HandleEntry>> {
    let mut bytes: usize = 512 * 1024;
    while bytes <= 64 * 1024 * 1024 {
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let mut needed = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_EXTENDED_HANDLE_INFORMATION,
                storage.as_mut_ptr().cast(),
                size_of_val(storage.as_slice()) as u32,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            bytes = (bytes * 2).max(needed as usize);
            continue;
        }
        if status < 0 {
            return None;
        }
        let count = storage[0];
        let records = &storage[2..];
        if count > size_of_val(records) / size_of::<HandleEntry>() {
            return None;
        }
        // The aligned buffer starts with two pointer-sized fields followed by these records.
        return Some(unsafe { slice::from_raw_parts(records.as_ptr().cast(), count) }.to_vec());
    }
    None
}

fn object_name(handle: &OwnedHandle) -> Option<String> {
    let mut storage = [0_usize; 256];
    let bytes = size_of_val(&storage);
    let status = unsafe {
        NtQueryObject(
            handle.as_raw_handle(),
            OBJECT_NAME_INFORMATION,
            storage.as_mut_ptr().cast(),
            bytes as u32,
            ptr::null_mut(),
        )
    };
    if status < 0 {
        return None;
    }
    let name = unsafe { &*storage.as_ptr().cast::<UnicodeString>() };
    let len = usize::from(name.length);
    if len == 0 {
        return Some(String::new());
    }
    let offset = (name.buffer as usize).checked_sub(storage.as_ptr() as usize)?;
    if !(offset <= bytes.saturating_sub(len)
        && len <= bytes
        && (name.buffer as usize).is_multiple_of(align_of::<u16>())
        && len.is_multiple_of(size_of::<u16>()))
    {
        return None;
    }
    let chars = unsafe { slice::from_raw_parts(name.buffer, len / size_of::<u16>()) };
    Some(wide_name(chars))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_character_handle_can_be_named_without_opening_a_serial_port() -> Result<()> {
        let process = unsafe { GetCurrentProcess() };
        let file = File::open(r"\\.\NUL")?;
        let original = file.as_raw_handle();
        let mut duplicate = ptr::null_mut();
        assert_ne!(
            unsafe {
                DuplicateHandle(
                    process,
                    original,
                    process,
                    &mut duplicate,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            },
            0
        );
        let duplicate = unsafe { OwnedHandle::from_raw_handle(duplicate) };
        assert_eq!(object_name(&duplicate).as_deref(), Some(r"\DEVICE\NULL"));
        assert_eq!(port_name(Path::new(r"\\.\com40")).as_deref(), Some("COM40"));
        assert!(port_name(Path::new("COM40.txt")).is_none());
        Ok(())
    }
}
