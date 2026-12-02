use std::{
    collections::BTreeMap,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use super::{Cancel, Device, Error, devices, relevant};
use crate::flash::{Progress, Stage};

// A probe and its USB parent can both be present in a scan. Use the physical
// USB connection when known, preferring the parent if it qualifies as a target.
fn by_connection<'a>(devices: impl Iterator<Item = &'a Device>) -> BTreeMap<&'a str, &'a Device> {
    let mut connections = BTreeMap::new();
    for device in devices {
        let key = device.location.as_deref().unwrap_or(&device.id);
        let entry = connections.entry(key).or_insert(device);
        if device.id == key {
            *entry = device;
        }
    }
    connections
}

enum Arrival<'a> {
    Waiting,
    Board(&'a Device),
    Several,
}

struct Arrivals {
    baseline: BTreeMap<String, Device>,
    pending: Vec<Device>,
    changed: Instant,
}

impl Arrivals {
    fn new(snapshot: &[Device], now: Instant) -> Self {
        Self {
            baseline: by_connection(snapshot.iter())
                .into_iter()
                .map(|(key, device)| (key.to_owned(), device.clone()))
                .collect(),
            pending: Vec::new(),
            changed: now,
        }
    }

    fn observe<'a>(
        &mut self,
        snapshot: &'a [Device],
        removed: &[String],
        now: Instant,
    ) -> Arrival<'a> {
        let present = by_connection(snapshot.iter());
        self.baseline.retain(|key, before| {
            !removed.contains(&before.attachment)
                && present.get(key.as_str()).is_some_and(|after| {
                    before.attachment == after.attachment
                        && before.vid == after.vid
                        && before.pid == after.pid
                })
        });
        let candidates: Vec<_> = by_connection(snapshot.iter().filter(|d| relevant(d)))
            .into_iter()
            .filter(|(key, _)| !self.baseline.contains_key(*key))
            .map(|(_, device)| device)
            .collect();
        if !self.pending.iter().eq(candidates.iter().copied()) {
            self.pending = candidates.into_iter().cloned().collect();
            self.changed = now;
        } else if now.duration_since(self.changed) >= devices::SETTLE {
            match candidates.as_slice() {
                [] => {}
                [board] => return Arrival::Board(board),
                _ => {
                    *self = Self::new(snapshot, now);
                    return Arrival::Several;
                }
            }
        }
        Arrival::Waiting
    }
}

const CONNECT: &str = "Plug in a board, or unplug and reconnect the one you want to identify.";
const SEVERAL: &str =
    "Several boards appeared together. Unplug and reconnect only the board you want to identify.";

pub(super) fn raw_selector(device: &Device) -> Option<&str> {
    let path = match device.ports.as_slice() {
        [port] => Some(port),
        [] => device.volume.as_ref(),
        _ => None,
    };
    [
        path.and_then(|path| path.to_str()),
        Some(device.id.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_empty() && value.trim() == *value && !value.contains(['\r', '\n']))
}

struct Snapshot {
    devices: Vec<Device>,
    removals: Vec<String>,
}

fn watch(sender: mpsc::SyncSender<anyhow::Result<Snapshot>>, stop: mpsc::Receiver<()>) {
    let mut watcher = devices::Hotplug::start();
    loop {
        let snapshot = devices::scan().map(|devices| Snapshot {
            devices,
            removals: watcher.removals(),
        });
        if sender.send(snapshot).is_err()
            || stop.recv_timeout(devices::POLL_INTERVAL) != Err(mpsc::RecvTimeoutError::Timeout)
        {
            return;
        }
    }
}

fn timeout_error(limit: Duration) -> Error {
    Error::new(
        124,
        format!("No board detected within {} ms.", limit.as_millis()),
    )
}

pub(super) fn wait_for_board(
    cancel: &Cancel,
    progress: &super::progress::Bar,
    notices: bool,
    timeout: Option<Duration>,
) -> Result<Device, Error> {
    let start = Instant::now();
    if timeout == Some(Duration::ZERO) {
        return Err(timeout_error(Duration::ZERO));
    }
    // OS enumeration can block, even for the initial snapshot. Keep the deadline
    // and terminal on the calling thread, and wake the worker on exit.
    let (sender, snapshots) = mpsc::sync_channel(1);
    let (_stop_on_drop, stop) = mpsc::channel();
    thread::Builder::new()
        .name("fff-detect".into())
        .spawn(move || watch(sender, stop))
        .map_err(|error| Error::from_anyhow(3, error.into()))?;

    let mut arrivals: Option<Arrivals> = None;
    let tick = devices::POLL_INTERVAL;
    loop {
        let wait = timeout.map_or(tick, |limit| {
            tick.min(limit.saturating_sub(start.elapsed()))
        });
        let event = snapshots.recv_timeout(wait);
        let now = Instant::now();
        if cancel.requested() {
            break Err(Error::new(130, "Detection cancelled."));
        }
        if let Some(limit) = timeout
            && now.duration_since(start) >= limit
        {
            break Err(timeout_error(limit));
        }
        let snapshot = match event {
            Ok(Ok(snapshot)) => snapshot,
            Ok(Err(error)) => break Err(Error::from_anyhow(3, error)),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err(Error::new(3, "Device discovery stopped unexpectedly."));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        if let Some(arrivals) = &mut arrivals {
            match arrivals.observe(&snapshot.devices, &snapshot.removals, now) {
                Arrival::Waiting => {}
                Arrival::Board(board) => break Ok(board.clone()),
                Arrival::Several if notices => progress.suspend(|| eprintln!("{SEVERAL}")),
                Arrival::Several => {}
            }
        } else {
            arrivals = Some(Arrivals::new(&snapshot.devices, now));
            if notices {
                progress.suspend(|| eprintln!("{CONNECT} Press Ctrl+C to cancel."));
            }
            progress.update(Progress {
                stage: Stage::Connecting,
                message: "Waiting for a newly connected board".into(),
                fraction: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{slice, time::Duration};

    fn board(id: &str) -> Device {
        Device {
            id: id.into(),
            attachment: id.into(),
            board_candidates: vec!["pico".into()],
            ..Device::default()
        }
    }

    #[test]
    fn raw_output_is_one_reusable_selector() {
        let mut device = board("usb:1");
        assert_eq!(raw_selector(&device), Some("usb:1"));
        device.volume = Some("/Volumes/RPI-RP2".into());
        assert_eq!(raw_selector(&device), Some("/Volumes/RPI-RP2"));
        for port in ["COM34", "/dev/ttyACM0", "/dev/cu.usbmodem1101"] {
            device.ports = vec![port.into()];
            assert_eq!(raw_selector(&device), Some(port));
        }
        device.ports.push("/dev/cu.usbmodem1102".into());
        assert_eq!(raw_selector(&device), Some("usb:1"));
        device.ports.clear();
        device.volume = Some("/Volumes/multi\nline".into());
        assert_eq!(raw_selector(&device), Some("usb:1"));
        device.id = "volume:/Volumes/multi\nline".into();
        assert_eq!(raw_selector(&device), None);
    }

    #[test]
    fn waits_past_the_old_timeout_then_reports_a_new_board_with_its_port() {
        let start = Instant::now();
        let mut snapshot = vec![board("usb:1"), board("usb:2"), board("usb:3")];
        let mut arrivals = Arrivals::new(&snapshot, start);
        let later = start + Duration::from_secs(300);
        snapshot[0].name = "Updated description".into();
        snapshot.push(Device {
            id: "keyboard".into(),
            ..Device::default()
        });
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Waiting
        ));

        snapshot.push(board("usb:4"));
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Waiting
        ));
        snapshot.last_mut().unwrap().ports.push("COM34".into());
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later + devices::SETTLE),
            Arrival::Waiting
        ));
        assert!(
            matches!(arrivals.observe(&snapshot, &[], later + 2 * devices::SETTLE),
            Arrival::Board(device) if Some(device) == snapshot.last())
        );
    }

    #[test]
    fn detects_a_reconnect_between_scans_with_the_same_device_id() {
        let now = Instant::now();
        let snapshot = [board("usb:1"), board("usb:2")];
        let mut arrivals = Arrivals::new(&snapshot, now);
        let removed = slice::from_ref(&snapshot[1].attachment);
        assert!(matches!(
            arrivals.observe(&snapshot, removed, now),
            Arrival::Waiting
        ));
        assert!(
            matches!(arrivals.observe(&snapshot, &[], now + devices::SETTLE),
            Arrival::Board(device) if device == &snapshot[1])
        );
    }

    #[test]
    fn simultaneous_arrivals_require_one_board_to_be_reconnected() {
        let now = Instant::now();
        let snapshot = [board("usb:1"), board("usb:2")];
        let mut arrivals = Arrivals::new(&[], now);
        assert!(matches!(
            arrivals.observe(&snapshot, &[], now),
            Arrival::Waiting
        ));
        let later = now + devices::SETTLE;
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Several
        ));
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Waiting
        ));
        assert!(matches!(
            arrivals.observe(&snapshot[1..], &[], later),
            Arrival::Waiting
        ));
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Waiting
        ));
        assert!(
            matches!(arrivals.observe(&snapshot, &[], later + devices::SETTLE),
            Arrival::Board(device) if device == &snapshot[0])
        );
    }

    #[test]
    fn a_probe_and_its_usb_parent_are_one_arrival_and_must_still_be_present() {
        let now = Instant::now();
        let snapshot = [
            Device {
                location: Some("usb:1".into()),
                ..board("usb:1")
            },
            Device {
                location: Some("usb:1".into()),
                ..board("probe:1")
            },
        ];
        let mut arrivals = Arrivals::new(&[], now);
        assert!(matches!(
            arrivals.observe(&snapshot, &[], now),
            Arrival::Waiting
        ));
        let later = now + devices::SETTLE;
        assert!(matches!(
            arrivals.observe(&[], &[], later),
            Arrival::Waiting
        ));
        assert!(matches!(
            arrivals.observe(&snapshot, &[], later),
            Arrival::Waiting
        ));
        assert!(
            matches!(arrivals.observe(&snapshot, &[], later + devices::SETTLE),
            Arrival::Board(device) if device == &snapshot[0])
        );
    }
}
