//! Erase planning and verification for application or complete flash ranges.
use super::*;
use crate::firmware::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EraseMode {
    #[default]
    Application,
    Full,
}

pub(super) fn avr_serial(protocol: Protocol) -> bool {
    matches!(
        protocol,
        Protocol::Stk500v1 | Protocol::Stk500v2 | Protocol::Avr109
    )
}

pub(crate) fn inactive_image(board: &Board, protocol: Protocol) -> Option<&'static [u8]> {
    // Arduino Uno R3 ATmega328P reference image, assembled at the application reset vector.
    const UNO: &[u8] = &[
        0xf8, 0x94, // cli
        0x00, 0x27, // clr r16
        0x04, 0xb9, // DDRB
        0x07, 0xb9, // DDRC
        0x0a, 0xb9, // DDRD
        0x00, 0x93, 0xc1, 0x00, // UCSR0B
        0x0c, 0xbd, // SPCR
        0x00, 0x93, 0xbc, 0x00, // TWCR
        0x05, 0xb9, // PORTB
        0x08, 0xb9, // PORTC
        0x0b, 0xb9, // PORTD
        0xa8, 0x95, // wdr
        0x04, 0xbf, // MCUSR: clear watchdog reset flag
        0x18, 0xe1, // ldi r17, WDCE | WDE
        0x10, 0x93, 0x60, 0x00, // WDTCSR timed unlock
        0x00, 0x93, 0x60, 0x00, // WDTCSR disable
        0xff, 0xcf, // rjmp to self
    ];
    (board.id == "arduino-uno-r3" && protocol == Protocol::Stk500v1).then_some(UNO)
}

fn inactive_hash(plan: &Prepared) -> Option<String> {
    plan.settings.allow_inactive_firmware.then(|| {
        let image = inactive_image(plan.board, plan.protocol).expect("validated inactive image");
        crate::checksum::sha256(image)
    })
}

fn reset_after_erase(plan: &Prepared) -> bool {
    matches!(plan.protocol, Protocol::Stk500v1 | Protocol::Stk500v2)
        && plan.board.reset == crate::boards::Reset::Avr
}

pub fn supported(board: &Board, protocol: Protocol, mode: EraseMode) -> Result<()> {
    ensure!(
        board.supports(protocol),
        "This profile does not support {}",
        protocol.name()
    );
    ensure!(
        matches!(
            protocol,
            Protocol::SamBa
                | Protocol::Stm32Dfu
                | Protocol::Stm32Uart
                | Protocol::Swd
                | Protocol::Jtag
                | Protocol::Esp
                | Protocol::AvrProgrammer
                | Protocol::Jtag2Updi
                | Protocol::Picoboot
        ) || (protocol == Protocol::Bossac && mode == EraseMode::Application)
            || (avr_serial(protocol) && mode == EraseMode::Application),
        "{} has no supported standalone erase command; use a ROM transport or external programmer",
        protocol.name()
    );
    if mode == EraseMode::Full && protocol == Protocol::Swd && probe::family_controller(board) {
        ensure!(
            board.flash_start == board.controller().flash_start
                && board.flash_end == board.controller().end(),
            "Use the full-controller SWD profile for full erase"
        );
    }
    if mode == EraseMode::Application && protocol == Protocol::SamBa {
        ensure!(
            board.flash_start == board.controller().flash_start
                && board.flash_end == board.controller().end(),
            "SAM3X erase clears both banks; it cannot preserve a flash-resident bootloader"
        );
    }
    if mode == EraseMode::Application {
        ensure!(
            !matches!(protocol, Protocol::AvrProgrammer | Protocol::Jtag2Updi),
            "This programmer only supports full chip erase; select --mode full explicitly"
        );
        ensure!(
            board.erase_application || protocol == Protocol::Picoboot,
            "Bootloader layout is unknown or this connection only supports full erase; select --mode full explicitly or a profile with reviewed application bounds"
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct EraseCheck {
    pub plan: planner::OperationPlan,
    pub board: &'static str,
    pub protocol: Protocol,
    pub mode: EraseMode,
    pub ranges: Vec<Range>,
    pub capacity_confirmed: bool,
    pub bootloader: String,
    pub notes: Vec<String>,
    pub strategy: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_image_sha256: Option<String>,
}

pub struct ErasePrepared(pub(super) Prepared);
impl ErasePrepared {
    /// Pure preparation: no discovery, device opens, reset or erase.
    pub fn new(
        board: &'static Board,
        device: Option<Device>,
        settings: Settings,
        mode: EraseMode,
    ) -> Result<Self> {
        let mut settings = settings;
        if settings.programmer.is_none() {
            settings.programmer = device
                .as_ref()
                .and_then(Device::programmer)
                .map(str::to_owned);
        }
        let requested = settings.protocol.or_else(|| {
            settings
                .programmer
                .as_ref()
                .map(|_| Protocol::AvrProgrammer)
        });
        let protocol = planner::OperationPlan::resolve(
            planner::Action::Erase,
            board,
            device.as_ref(),
            requested,
            mode,
        )?
        .protocol;
        ensure!(
            !settings.allow_inactive_firmware
                || (mode == EraseMode::Application && inactive_image(board, protocol).is_some()),
            "This board and erase mode have no reviewed deactivation firmware"
        );
        ensure!(settings.baud != Some(0), "Baud rate must be positive");
        ensure!(
            settings.baud.is_none()
                || matches!(
                    protocol,
                    Protocol::Esp
                        | Protocol::Stm32Uart
                        | Protocol::AvrProgrammer
                        | Protocol::Jtag2Updi
                )
                || avr_serial(protocol),
            "This transport has no baud rate"
        );
        ensure!(
            settings.probe.is_none() || matches!(protocol, Protocol::Swd | Protocol::Jtag),
            "--probe requires SWD or JTAG"
        );
        ensure!(
            settings.programmer.is_none() || protocol == Protocol::AvrProgrammer,
            "--programmer requires avr-programmer"
        );
        if protocol == Protocol::AvrProgrammer {
            ensure!(
                settings.programmer.as_ref().is_some_and(|s| !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
                "Select a valid AVRDUDE programmer ID"
            );
        }
        if let Some(device) = &device {
            ensure!(
                device.compatible_protocol(board, protocol),
                "The selected connection is incompatible with {}",
                board.name
            );
        }
        let plan = Prepared {
            board,
            device,
            protocol,
            settings,
            firmware: Firmware {
                segments: Vec::new(),
                uf2: None,
                name: String::new(),
                source_sha256: None,
            },
            erase_only: Some(mode),
        };
        plan.erase_range(None)?;
        Ok(Self(plan))
    }
    pub fn check(&self) -> Result<EraseCheck> {
        let plan = &self.0;
        let mode = plan.erase_only.expect("erase operation");
        let mut notes = vec![
            "Isolate any connected motors, heaters and other loads before entering the bootloader."
                .into(),
        ];
        let inactive_image_sha256 = inactive_hash(plan);
        if reset_after_erase(plan) {
            notes.push("FFF resets the board after verifying flash. The retained bootloader may blink the onboard LED.".into());
        }
        if inactive_image_sha256.is_some() {
            notes.push("Deactivation firmware remains installed. Electrical pin safety has not been validated; keep loads disconnected.".into());
        }
        if plan.protocol == Protocol::Picoboot {
            notes.push("FFF stays in BOOTSEL. Application erase covers the selected board's declared flash range. Full erase requires a confirmed physical flash capacity.".into());
        }
        if matches!(plan.protocol, Protocol::AvrProgrammer | Protocol::Jtag2Updi) {
            notes.push("AVR chip erase may erase EEPROM depending on EESAVE and clear hardware lock bits. FFF does not program fuse settings.".into());
        }
        if plan.protocol == Protocol::Esp {
            notes.push("Flash capacity is provisional until the device is connected; full erase uses detected capacity. ROM bootloader remains; flash bootloader, partitions and settings are removed.".into());
        }
        Ok(EraseCheck {
            plan: plan.operation_plan(planner::Action::Erase),
            board: &plan.board.id,
            protocol: plan.protocol,
            mode,
            ranges: vec![plan.erase_range(None)?],
            capacity_confirmed: false,
            bootloader: if matches!(
                plan.protocol,
                Protocol::SamBa | Protocol::Picoboot | Protocol::Esp
            ) {
                "Factory ROM bootloader remains".into()
            } else if mode == EraseMode::Application {
                "Profile bootloader regions remain".into()
            } else {
                "All flash bootloaders are removed; factory ROM, if present, remains".into()
            },
            notes,
            strategy: if inactive_image_sha256.is_some() {
                "inactive_firmware"
            } else {
                "blank_flash"
            },
            inactive_image_sha256,
        })
    }
}
impl Prepared {
    pub(super) fn erase_range(&self, capacity: Option<u32>) -> Result<Range> {
        let controller = self.board.controller();
        let range = if self.erase_only == Some(EraseMode::Full) {
            Range {
                start: controller.flash_start,
                end: controller
                    .flash_start
                    .checked_add(capacity.unwrap_or_else(|| {
                        if self.protocol == Protocol::Picoboot {
                            self.board.flash_end - controller.flash_start
                        } else {
                            controller.flash_size
                        }
                    }))
                    .context("Flash capacity overflow")?,
            }
        } else {
            Range {
                start: self.board.flash_start,
                end: self.board.flash_end,
            }
        };
        ensure!(range.start < range.end, "Empty erase range");
        if self.protocol != Protocol::Esp {
            let sectors = controller.sectors();
            ensure!(
                sectors.iter().any(|s| s.start == range.start)
                    && sectors.iter().any(|s| s.end == range.end),
                "Erase would cross a protected sector boundary"
            );
        }
        Ok(range)
    }
    pub(super) fn erase_sectors(&self) -> Result<Vec<(u16, Range)>> {
        let range = self.erase_range(None)?;
        self.board
            .controller()
            .sectors()
            .into_iter()
            .enumerate()
            .filter(|(_, s)| s.start >= range.start && s.end <= range.end)
            .map(|(i, s)| Ok((u16::try_from(i)?, s)))
            .collect()
    }
}

#[derive(Debug, Serialize)]
pub struct EraseReport {
    pub operation: &'static str,
    pub bytes_erased: u64,
    pub notes: Vec<String>,
    pub board: &'static str,
    pub protocol: Protocol,
    pub device: String,
    pub mode: EraseMode,
    pub ranges: Vec<Range>,
    pub bootloader: String,
    pub verification: Verification,
    pub capacity_confirmed: bool,
    pub boot_state: &'static str,
    pub strategy: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_image_sha256: Option<String>,
    pub evidence: Evidence,
}

pub fn execute_erase(
    plan: ErasePrepared,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<EraseReport, Failure> {
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    let result = (|| -> Result<EraseReport> {
        let mut check = plan.check()?;
        let plan = plan.0;
        ensure!(
            plan.settings.confirmed_erase,
            "Erase requires explicit confirmation (--yes)"
        );
        job.check()?;
        job.emit(Stage::Connecting, "Checking erase target", None);
        let (target, _lock) = find_target(&plan, &mut job)?;
        let verification = recovery::retry(
            plan.board,
            plan.protocol,
            &target,
            &mut job,
            |target, job| dispatch(&plan, target, job),
        )?;
        // Full ESP capacity is discovered by the backend and verified byte for byte.
        if matches!(plan.protocol, Protocol::Esp | Protocol::Picoboot)
            && check.mode == EraseMode::Full
        {
            check.ranges = vec![plan.erase_range(Some(job.evidence.bytes_verified.try_into()?))?];
        }
        let bytes_erased = check
            .ranges
            .iter()
            .map(|r| u64::from(r.end - r.start))
            .sum();
        ensure!(
            job.evidence.bytes_verified == bytes_erased,
            "Incomplete erase verification"
        );
        if reset_after_erase(&plan) {
            job.check()?;
            job.emit(Stage::Restarting, "Resetting the verified AVR target", None);
            reset::execute_locked(plan.board, &target, &mut job)
                .context("Erase verified, but the subsequent board reset failed")?;
            job.evidence.restart_requested = true;
        }
        Ok(EraseReport {
            operation: "erase",
            bytes_erased,
            notes: check.notes,
            board: &plan.board.id,
            protocol: plan.protocol,
            device: target.id,
            mode: check.mode,
            ranges: check.ranges,
            bootloader: check.bootloader,
            verification,
            capacity_confirmed: match plan.protocol {
                Protocol::Picoboot => job.evidence.physical_flash_capacity.is_some(),
                Protocol::Stm32Dfu => false,
                _ => true,
            },
            boot_state: match plan.protocol {
                _ if reset_after_erase(&plan) => "reset_requested",
                Protocol::Esp | Protocol::Stm32Dfu | Protocol::Stm32Uart | Protocol::Picoboot => {
                    "bootloader"
                }
                Protocol::Bossac => "bootloader",
                Protocol::SamBa => "rom_restart_requested",
                _ => "target_released",
            },
            strategy: check.strategy,
            inactive_image_sha256: check.inactive_image_sha256,
            evidence: std::mem::take(&mut job.evidence),
        })
    })();
    result.map_err(|error| Failure {
        remedy: crate::diagnostics::Remedy::for_error(&error).map(Box::new),
        kind: if error.is::<Cancelled>() {
            FailureKind::Cancelled
        } else if job.changed {
            FailureKind::Flash
        } else {
            FailureKind::Target
        },
        message: format!(
            "{error:#}{}",
            if job.evidence.verification_method.is_some() {
                " Flash verification completed before this failure."
            } else if job.changed {
                " Erase may be incomplete. Re-enter the bootloader before retrying."
            } else {
                ""
            }
        ),
        last_stage: job.stage,
        flash_may_have_changed: job.changed,
        evidence: Box::new(std::mem::take(&mut job.evidence)),
    })
}

pub(super) fn verify_blank(address: u32, bytes: &[u8]) -> Result<()> {
    if let Some(index) = bytes.iter().position(|b| *b != 0xff) {
        bail!(
            "Erase verification failed at 0x{:08x}",
            address + index as u32
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn application_erase_preserves_reviewed_bootloader_sectors() {
        let board = crate::boards::get("btt-octopus-v1.1-f446").unwrap();
        let plan =
            ErasePrepared::new(board, None, Settings::default(), EraseMode::Application).unwrap();
        let check = plan.check().unwrap();
        assert_eq!(
            check.ranges,
            [Range {
                start: 0x08008000,
                end: 0x08080000
            }]
        );
        assert_eq!(plan.0.erase_sectors().unwrap()[0].1.start, 0x08008000);
        let full = ErasePrepared::new(board, None, Settings::default(), EraseMode::Full).unwrap();
        assert_eq!(full.check().unwrap().ranges[0].start, 0x08000000);
    }
    #[test]
    fn unknown_layouts_and_upload_only_transports_are_rejected() {
        for profile in ["arduino-uno-r3", "arduino-leonardo"] {
            assert!(
                ErasePrepared::new(
                    crate::boards::get(profile).unwrap(),
                    None,
                    Settings::default(),
                    EraseMode::Full
                )
                .is_err()
            );
        }
        let esp = crate::boards::get("esp32").unwrap();
        assert!(
            ErasePrepared::new(esp, None, Settings::default(), EraseMode::Application).is_err()
        );
        let plan = ErasePrepared::new(esp, None, Settings::default(), EraseMode::Full).unwrap();
        assert!(!plan.check().unwrap().capacity_confirmed);
        assert_eq!(
            plan.0.erase_range(Some(4 * 1024 * 1024)).unwrap().end,
            4 * 1024 * 1024
        );
    }
    #[test]
    fn missing_confirmation_and_cancellation_fail_before_opening_hardware() {
        let board = crate::boards::get("arduino-due-programming").unwrap();
        let plan =
            ErasePrepared::new(board, None, Settings::default(), EraseMode::Application).unwrap();
        let error = execute_erase(plan, &Cancel::default(), |_| {
            panic!("unexpected hardware stage")
        })
        .unwrap_err();
        assert!(!error.flash_may_have_changed);
        assert!(error.message.contains("confirmation"));
        let settings = Settings {
            confirmed_erase: true,
            ..Settings::default()
        };
        let plan = ErasePrepared::new(board, None, settings, EraseMode::Application).unwrap();
        let cancel = Cancel::default();
        cancel.request();
        let error =
            execute_erase(plan, &cancel, |_| panic!("unexpected hardware stage")).unwrap_err();
        assert_eq!(error.kind, FailureKind::Cancelled);
        assert!(!error.flash_may_have_changed);
    }
    #[test]
    fn rejects_unaligned_protection_and_incompatible_connections() {
        let mut board = crate::boards::get("btt-octopus-v1.1-f446").unwrap().clone();
        board.flash_start += 4;
        assert!(
            ErasePrepared::new(
                Box::leak(Box::new(board)),
                None,
                Settings::default(),
                EraseMode::Application
            )
            .is_err()
        );
        let due = crate::boards::get("arduino-due-native").unwrap();
        let target = Device {
            ports: vec!["wrong-port".into()],
            board_candidates: vec!["arduino-uno-r3".into()],
            ..Device::default()
        };
        assert!(
            ErasePrepared::new(
                due,
                Some(target),
                Settings::default(),
                EraseMode::Application
            )
            .is_err()
        );
        assert!(verify_blank(0x80000, &[0xff, 0xff]).is_ok());
        assert!(
            verify_blank(0x80000, &[0xff, 0])
                .unwrap_err()
                .to_string()
                .contains("00080001")
        );
    }

    #[test]
    fn inactive_image_is_explicit_and_board_specific() -> Result<()> {
        let uno = crate::boards::get("arduino-uno-r3")?;
        let standard =
            ErasePrepared::new(uno, None, Settings::default(), EraseMode::Application)?.check()?;
        assert_eq!(standard.strategy, "blank_flash");
        let settings = Settings {
            allow_inactive_firmware: true,
            ..Default::default()
        };
        let inactive =
            ErasePrepared::new(uno, None, settings.clone(), EraseMode::Application)?.check()?;
        assert_eq!(inactive.strategy, "inactive_firmware");
        assert_eq!(standard.ranges, inactive.ranges);
        assert_eq!(inactive.inactive_image_sha256.unwrap().len(), 64);
        assert!(
            ErasePrepared::new(
                crate::boards::get("arduino-leonardo")?,
                None,
                settings,
                EraseMode::Application
            )
            .is_err()
        );
        Ok(())
    }
}
