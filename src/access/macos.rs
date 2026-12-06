use super::{Owner, PortUsage, PortUsageMap};
use std::{
    collections::{HashMap, HashSet},
    fs,
    mem::{MaybeUninit, size_of},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    ptr,
};

// Layout and flavor from Darwin's <sys/proc_info.h>.
const PROC_PIDFDVNODEINFO: libc::c_int = 1;

#[repr(C)]
struct ProcFileInfo {
    open_flags: u32,
    status: u32,
    offset: i64,
    kind: i32,
    guard_flags: u32,
}

#[repr(C)]
struct VnodeFdInfo {
    file: ProcFileInfo,
    vnode: libc::vnode_info,
}

pub(super) fn port_usage<'a>(ports: impl Iterator<Item = &'a Path>) -> PortUsageMap<'a> {
    let ports: HashMap<_, _> = ports
        .filter_map(|path| {
            let device = device_number(path)?;
            let peer = paired_port(path).as_deref().and_then(device_number);
            Some((path, (device, peer)))
        })
        .collect();
    if ports.is_empty() {
        return PortUsageMap::new();
    }
    let devices: HashSet<_> = ports
        .values()
        .flat_map(|&(id, peer)| [Some(id), peer])
        .flatten()
        .collect();
    let Some(pids) = pids() else {
        return PortUsageMap::new();
    };
    let mut complete = true;
    let mut owners: HashMap<u32, Vec<Owner>> = HashMap::new();
    for pid in pids {
        if pid <= 0 || pid as u32 == std::process::id() {
            continue;
        }
        let Some(fds) = descriptors(pid) else {
            complete &= process_exited(pid);
            continue;
        };
        let mut matched = HashSet::new();
        for fd in fds {
            if fd.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
                continue;
            }
            match descriptor_device(pid, fd.proc_fd) {
                Ok(Some(device)) if devices.contains(&device) => {
                    matched.insert(device);
                }
                Ok(_) => {}
                Err(error) => {
                    complete &= matches!(error.raw_os_error(), Some(libc::EBADF | libc::ESRCH))
                        || process_exited(pid);
                }
            }
        }
        if !matched.is_empty() {
            let owner = Owner {
                pid: pid as u32,
                program: process_name(pid),
                klipper: false,
            };
            for device in matched {
                owners.entry(device).or_default().push(owner.clone());
            }
        }
    }
    ports
        .into_iter()
        .map(|(path, (device, peer))| {
            let mut owners: Vec<_> = [Some(device), peer]
                .into_iter()
                .flatten()
                .filter_map(|id| owners.get(&id))
                .flatten()
                .cloned()
                .collect();
            owners.sort_by_key(|owner| owner.pid);
            owners.dedup_by_key(|owner| owner.pid);
            (path, PortUsage { owners, complete })
        })
        .collect()
}

fn device_number(path: &Path) -> Option<u32> {
    let metadata = fs::metadata(path).ok()?;
    metadata
        .file_type()
        .is_char_device()
        .then(|| metadata.rdev() as u32)
}

fn paired_port(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let peer = if let Some(name) = name.strip_prefix("cu.") {
        format!("tty.{name}")
    } else {
        format!("cu.{}", name.strip_prefix("tty.")?)
    };
    Some(path.with_file_name(peer))
}

fn pids() -> Option<Vec<libc::pid_t>> {
    let count = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
    let mut capacity = usize::try_from(count).ok()?.checked_add(64)?;
    for _ in 0..3 {
        let mut pids = vec![0; capacity];
        let bytes = i32::try_from(capacity.checked_mul(size_of::<libc::pid_t>())?).ok()?;
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return None;
        }
        if (count as usize) < capacity {
            pids.truncate(count as usize);
            return Some(pids);
        }
        capacity = capacity.checked_mul(2)?;
    }
    None
}

fn descriptors(pid: libc::pid_t) -> Option<Vec<libc::proc_fdinfo>> {
    let size = size_of::<libc::proc_fdinfo>();
    let estimate = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, ptr::null_mut(), 0) };
    let mut capacity = (usize::try_from(estimate).ok()? / size).checked_add(32)?;
    for _ in 0..3 {
        let mut fds = Vec::<libc::proc_fdinfo>::with_capacity(capacity);
        let bytes = i32::try_from(capacity.checked_mul(size)?).ok()?;
        // A process with no descriptors can return zero successfully.
        let read = unsafe {
            *libc::__error() = 0;
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            )
        };
        if read < 0 || (read == 0 && std::io::Error::last_os_error().raw_os_error() != Some(0)) {
            return None;
        }
        let read = read as usize;
        if read < bytes as usize && read.is_multiple_of(size) {
            // libproc wrote the reported number of complete descriptor records.
            unsafe { fds.set_len(read / size) };
            return Some(fds);
        }
        capacity = capacity.checked_mul(2)?;
    }
    None
}

fn descriptor_device(pid: libc::pid_t, fd: i32) -> std::io::Result<Option<u32>> {
    let mut info = MaybeUninit::<VnodeFdInfo>::uninit();
    let size = size_of::<VnodeFdInfo>() as i32;
    let read = unsafe {
        libc::proc_pidfdinfo(pid, fd, PROC_PIDFDVNODEINFO, info.as_mut_ptr().cast(), size)
    };
    if read != size {
        return Err(std::io::Error::last_os_error());
    }
    let stat = unsafe { info.assume_init() }.vnode.vi_stat;
    Ok(
        ((stat.vst_mode as u32 & libc::S_IFMT as u32) == libc::S_IFCHR as u32)
            .then_some(stat.vst_rdev),
    )
}

fn process_exited(pid: libc::pid_t) -> bool {
    (unsafe { libc::kill(pid, 0) } == -1)
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

fn process_name(pid: libc::pid_t) -> String {
    let mut name = [0_u8; 256];
    let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    if len <= 0 || len as usize > name.len() {
        return "unknown".into();
    }
    let name = &name[..len as usize];
    let end = name
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(name.len());
    String::from_utf8_lossy(&name[..end]).into_owned()
}
