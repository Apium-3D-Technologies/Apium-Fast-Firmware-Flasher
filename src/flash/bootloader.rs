use super::*;
use crate::detection::{self, BootEntry};

#[derive(Debug, Serialize)]
pub struct BootReport {
    pub board: String,
    pub device: String,
    pub protocol: Protocol,
    pub firmware_may_have_been_erased: bool,
}

/// Enter a detected bootloader without selecting a firmware file.
pub fn enter_bootloader(
    target: Device,
    confirmed_erase: bool,
    cancel: &Cancel,
    progress: impl FnMut(Progress),
) -> Result<BootReport> {
    let board = detection::board(&target)
        .context("Board identity is ambiguous; select a uniquely detected board")?;
    enter_bootloader_for(board, target, confirmed_erase, false, cancel, progress)
}

pub(crate) fn enter_bootloader_for(
    board: &Board,
    target: Device,
    confirmed_erase: bool,
    allow_klipper_takeover: bool,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<BootReport> {
    ensure!(
        target.compatible(board),
        "Selected bootloader profile does not match this connection"
    );
    let entry = detection::boot_entry(&target, board);
    ensure!(
        entry != BootEntry::DueErase || confirmed_erase,
        "Entering the Due bootloader can erase firmware. Confirm with --yes."
    );
    let manual = entry == BootEntry::Manual
        && target.location.is_some()
        && (board.supports(Protocol::Stm32Dfu)
            || board.supports(Protocol::Picoboot)
            || board.protocol == Protocol::Avr109);
    ensure!(
        manual || !matches!(entry, BootEntry::Manual | BootEntry::Unsupported),
        "Automatic bootloader entry is unavailable. {}",
        board.instructions
    );
    let _lock = lock_target(&target, board.protocol)?;
    let target = target.revalidate(&devices::scan()?)?;
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        evidence: Evidence::default(),
    };
    job.check()?;
    let target = crate::access::prepare(&target, allow_klipper_takeover)?;
    job.emit(
        Stage::Connecting,
        "Preparing detected bootloader transport",
        None,
    );
    let result = (|| -> Result<()> {
        match entry {
            BootEntry::Ready if board.protocol == Protocol::SamBa => {
                sam::boot_only(board, &target, &mut job)?
            }
            BootEntry::Ready => {}
            BootEntry::DueErase => sam::boot_only(board, &target, &mut job)?,
            BootEntry::EspReset => esp::boot_only(board, &target, &job)?,
            BootEntry::Touch1200 | BootEntry::PicoReset | BootEntry::Manual => {
                if entry == BootEntry::PicoReset {
                    pico::request_bootsel(&target)?;
                } else if entry == BootEntry::Touch1200 {
                    touch_1200(target.serial_path()?)?;
                }
                let deadline = Instant::now() + Duration::from_secs(15);
                job.emit(
                    Stage::WaitingForBootloader,
                    if manual {
                        board.instructions.as_str()
                    } else {
                        "Waiting for the selected USB bootloader"
                    },
                    None,
                );
                loop {
                    job.wait()?;
                    let snapshot = devices::scan()?;
                    let matches: Vec<_> = snapshot
                        .iter()
                        .filter(|d| {
                            d.location == target.location
                                && [board.protocol, Protocol::Picoboot, Protocol::Stm32Dfu]
                                    .into_iter()
                                    .any(|p| board.supports(p) && d.boot_ready(p))
                                && d.compatible(board)
                        })
                        .collect();
                    if matches.len() == 1 {
                        break;
                    }
                    ensure!(matches.len() < 2, "Several bootloader endpoints appeared");
                    ensure!(
                        Instant::now() < deadline,
                        "Bootloader did not appear. {}",
                        board.instructions
                    );
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    })();
    result.map_err(|error| if job.changed { error.context("Due firmware may have been erased; re-enter the bootloader and flash a valid image") } else { error })?;
    Ok(BootReport {
        board: board.id.clone(),
        device: target.id.clone(),
        protocol: crate::detection::transport(
            board,
            Some(&target),
            (manual && !board.supports(Protocol::Picoboot) && board.supports(Protocol::Stm32Dfu))
                .then_some(Protocol::Stm32Dfu),
        ),
        firmware_may_have_been_erased: job.changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn due_erase_consent_is_checked_before_discovery_or_usb_takeover() {
        let target = Device {
            board_candidates: vec!["arduino-due-native".into()],
            location: Some("usb:1:2".into()),
            ports: vec!["nonexistent-port".into()],
            ..Device::default()
        };
        let error = enter_bootloader(target, false, &Cancel::default(), |_| {
            panic!("must not start")
        })
        .unwrap_err();
        assert!(error.to_string().contains("--yes"));
    }
}
