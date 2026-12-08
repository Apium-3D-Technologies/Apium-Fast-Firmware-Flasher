use super::*;
use crate::detection::{self, BootEntry};

#[derive(Debug, Serialize)]
pub struct BootReport {
    pub board: String,
    pub device: String,
    pub protocol: Protocol,
    pub entry: BootEntry,
    pub firmware_may_have_been_erased: bool,
}

impl BootReport {
    pub fn summary(&self) -> &'static str {
        if self.entry == BootEntry::UpdiTouch {
            "UPDI programming mode requested"
        } else {
            "Bootloader ready"
        }
    }
}

/// Enter a detected bootloader without selecting a firmware file.
pub fn enter_bootloader(
    target: Device,
    confirmed_erase: bool,
    cancel: &Cancel,
    progress: impl FnMut(Progress),
) -> Result<BootReport> {
    let board = detection::board(&target)
        .or_else(|| detection::pico_rom_profile(&target))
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
    let pico_entry = board.supports(Protocol::Picoboot)
        && matches!(
            entry,
            BootEntry::PicoReset | BootEntry::Touch1200 | BootEntry::Manual
        );
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    job.check()?;
    let target = match entry {
        _ if pico_entry => target,
        BootEntry::Ready if board.protocol != Protocol::SamBa => {
            crate::setup::prepare_active(&target)?
        }
        BootEntry::Manual => crate::setup::prepare_active(&target)?,
        _ => crate::access::prepare(&target, allow_klipper_takeover)?,
    };
    job.emit(
        Stage::Connecting,
        "Preparing detected bootloader transport",
        None,
    );
    let result = (|| -> Result<()> {
        match entry {
            _ if pico_entry => {
                pico::enter_bootsel(
                    &target,
                    board,
                    allow_klipper_takeover,
                    Duration::from_secs(15),
                    &mut job,
                )?;
            }
            BootEntry::Ready if board.protocol == Protocol::SamBa => {
                sam::boot_only(board, &target, &mut job)?
            }
            BootEntry::Ready => {}
            BootEntry::DueErase => sam::boot_only(board, &target, &mut job)?,
            BootEntry::DueRomTouch => {
                let boot = sam::read_endpoint(board, &target, &mut job)?;
                sam::inspect(&boot, true)?;
            }
            BootEntry::EspReset => esp::boot_only(board, &target, &job)?,
            BootEntry::UpdiTouch => {
                job.emit(
                    Stage::Connecting,
                    "Switching the onboard bridge to UPDI programming mode",
                    None,
                );
                // Nano Every keeps the same USB identity and serial endpoint.
                // Do not wait for USB re-enumeration or open a programmer session
                // that would disconnect and return the bridge to normal mode.
                touch_1200_cancellable(target.serial_path()?, &job)?;
            }
            BootEntry::Touch1200 | BootEntry::Manual => {
                if entry == BootEntry::Touch1200 {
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
                            [board.protocol, Protocol::Picoboot, Protocol::Stm32Dfu]
                                .into_iter()
                                .any(|p| super::recovery::matches_bootloader(d, &target, board, p))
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
        entry,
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
    fn updi_report_distinguishes_a_mode_request_from_a_verified_bootloader() {
        let mut report = BootReport {
            board: "arduino-nano-every".into(),
            device: "test-device".into(),
            protocol: Protocol::Jtag2Updi,
            entry: BootEntry::UpdiTouch,
            firmware_may_have_been_erased: false,
        };
        assert_eq!(report.summary(), "UPDI programming mode requested");
        let data = serde_json::to_value(&report).unwrap();
        assert_eq!(data["entry"], "updi_touch");
        assert_eq!(data["firmware_may_have_been_erased"], false);
        report.entry = BootEntry::Ready;
        assert_eq!(report.summary(), "Bootloader ready");
    }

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
