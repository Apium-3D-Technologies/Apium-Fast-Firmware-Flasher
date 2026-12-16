use super::Prepared;
use crate::{boards::Protocol, firmware::Range};
use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct FlashCheck {
    pub plan: super::planner::OperationPlan,
    pub board: String,
    pub controller: String,
    pub protocol: Protocol,
    pub addressed_image_sha256: String,
    pub source_sha256: Option<String>,
    pub write_ranges: Vec<Range>,
    pub erase_ranges: Vec<Range>,
    pub checks_pending: Vec<String>,
    pub warnings: Vec<String>,
    pub hardware_validation: &'static str,
}

impl FlashCheck {
    pub fn new(plan: &Prepared) -> Result<Self> {
        let controller = plan.board.controller();
        for segment in &plan.firmware.segments {
            ensure!(
                segment.address.is_multiple_of(controller.alignment),
                "Write address must align to {} bytes",
                controller.alignment
            );
            let padded = segment
                .data
                .len()
                .next_multiple_of(controller.alignment as usize);
            ensure!(
                u64::from(segment.address) + padded as u64 <= u64::from(plan.board.flash_end),
                "Write padding crosses a protected flash boundary"
            );
        }
        let erase_ranges = plan
            .upload_erase_sectors()?
            .into_iter()
            .map(|(_, range)| range)
            .collect();
        Ok(Self {
            plan: plan.operation_plan(super::planner::Action::Flash),
            board: plan.board.id.clone(),
            controller: controller.id.clone(),
            protocol: plan.protocol,
            addressed_image_sha256: plan.firmware.sha256(),
            source_sha256: plan.firmware.source_sha256.clone(),
            write_ranges: plan.firmware.ranges(),
            erase_ranges,
            checks_pending: if plan.protocol == Protocol::Bossac {
                vec![
                    "BOSSA chip ID, protection state and application window".into(),
                    "Readback of the complete application window".into(),
                ]
            } else if plan.protocol == Protocol::Picoboot {
                vec![
                    "Selected ROM USB connection and RP family".into(),
                    "Flash capacity uses the selected board profile; no independent capacity query"
                        .into(),
                    "Preservation reads and full-sector readback".into(),
                ]
            } else if plan.protocol == Protocol::Uf2 {
                vec![
                    "Mounted bootloader family and physical connection".into(),
                    "UF2 transport has no silicon capacity query or flash readback".into(),
                ]
            } else if plan.protocol == Protocol::ArduinoDfu {
                vec!["Arduino bootloader USB identity and DFU download capability".into()]
            } else {
                vec![
                    "Physical target identity and capacity".into(),
                    "Read/write protection and transport access".into(),
                    "Preservation reads before partial erase".into(),
                ]
            },
            warnings: if plan.protocol == Protocol::Bossac {
                vec![format!(
                    "Upload replaces the entire {} application (0x{:x}..0x{:x}). The USB bootloader is retained.",
                    plan.board.mcu, plan.board.flash_start, plan.board.flash_end
                )]
            } else if plan.protocol == Protocol::AvrProgrammer {
                vec!["Chip erase removes the bootloader and may erase EEPROM according to existing fuse settings".into(),
                    "Existing boot and clock fuses remain; an application-only image may require a reviewed fuse configuration to boot".into()]
            } else if plan.protocol == Protocol::Uf2 && plan.board.supports(Protocol::Picoboot) {
                vec!["UF2 drive transport provides no flash readback or application-start confirmation".into(),
                    "Unwritten pages in each touched 4 KiB sector are not preserved by the ROM UF2 loader".into()]
            } else if plan.protocol == Protocol::Uf2 {
                vec!["UF2 drive transport provides no flash readback or application-start confirmation".into()]
            } else if plan.protocol == Protocol::Picoboot {
                vec![
                    "Flash capacity is not independently measured; select the exact board profile"
                        .into(),
                ]
            } else if plan.protocol == Protocol::ArduinoDfu {
                vec!["Arduino DFU finishes the upload by restarting the board. Flash readback requires a separate extraction.".into()]
            } else {
                Vec::new()
            },
            hardware_validation: "unconfirmed",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        detection,
        firmware::Source,
        flash::{Erase, Settings},
    };

    #[test]
    fn every_profile_can_plan_an_offline_upload_within_its_writable_region() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for board in crate::boards::all() {
            let protocol = detection::transport(board, None, None);
            let erase = Erase::for_upload(protocol);
            let settings = Settings {
                erase,
                confirmed_erase: erase == Erase::Chip,
                allow_unverified: !protocol.verifies_upload(),
                programmer: (protocol == Protocol::AvrProgrammer).then(|| "usbasp".into()),
                ..Settings::default()
            };
            // Fixtures only exercise addressing and planning, never a hardware backend.
            let path = directory.path().join("test.bin");
            let start = board.flash_start;
            let offset = if protocol == Protocol::Esp {
                Some(0x10000)
            } else {
                None
            };
            let mut image = vec![0x42; 256];
            if protocol == Protocol::Uf2 {
                image.resize(512, 0);
                for (i, value) in [
                    (0, 0x0a324655),
                    (4, 0x9e5d5157),
                    (8, 0x2000),
                    (12, start),
                    (16, 256),
                    (20, 0),
                    (24, 1),
                    (28, board.family.unwrap()),
                    (508, 0x0ab16f30),
                ] {
                    image[i..i + 4].copy_from_slice(&value.to_le_bytes());
                }
            } else if let Some(ram) = board.controller().ram_start {
                image[..4].copy_from_slice(&(ram + 256).to_le_bytes());
                image[4..8].copy_from_slice(&(start + 9).to_le_bytes());
            }
            std::fs::write(&path, image)?;
            let plan = Prepared::new(board, None, settings, &Source::File { path, offset })
                .unwrap_or_else(|e| panic!("{}: {e:#}", board.id));
            let check = FlashCheck::new(&plan)?;
            assert_eq!(check.protocol, protocol, "{}", board.id);
            assert!(!check.erase_ranges.is_empty(), "{}", board.id);
            for range in check.write_ranges.iter().chain(&check.erase_ranges) {
                assert!(
                    range.start >= start && range.end <= board.flash_end,
                    "{}",
                    board.id
                );
            }
        }
        Ok(())
    }

    #[test]
    fn sparse_mega_writes_preserve_the_bootloaders_entire_sequential_erase_range() {
        let board = crate::boards::get("arduino-mega-2560").unwrap();
        let plan = Prepared {
            board,
            protocol: Protocol::Stk500v2,
            device: None,
            settings: Default::default(),
            erase_only: None,
            firmware: crate::firmware::Firmware {
                name: "high".into(),
                uf2: None,
                source_sha256: None,
                segments: vec![crate::firmware::Segment {
                    address: 0x10100,
                    data: vec![0x42; 16],
                }],
            },
        };
        let ranges = FlashCheck::new(&plan).unwrap().erase_ranges;
        assert_eq!(ranges.len(), 258);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges.last().unwrap().end, 0x10200);
        assert!(ranges.windows(2).all(|p| p[0].end == p[1].start));
    }
    #[test]
    fn mounted_uf2_fallback_respects_image_transport_and_verification() {
        use crate::devices::{AccessIssue, AccessReason, AccessTransport, Device};
        use crate::flash::{Settings, flash_protocol};
        let board = crate::boards::get("pico").unwrap();
        let mut drive = Device {
            boot_protocol: Some(Protocol::Uf2),
            volume: Some("BOOTSEL".into()),
            board_candidates: vec![board.id.clone()],
            ..Default::default()
        };
        let automatic = Settings::default();
        assert_eq!(
            flash_protocol(board, Some(&drive), &automatic, true),
            Protocol::Uf2
        );
        let strict = Settings {
            require_verify: true,
            ..Default::default()
        };
        assert_eq!(
            flash_protocol(board, Some(&drive), &strict, true),
            Protocol::Picoboot
        );
        drive.vid = Some(0x2e8a);
        drive.pid = Some(3);
        assert_eq!(
            flash_protocol(board, Some(&drive), &automatic, true),
            Protocol::Picoboot
        );
        drive.access.push(AccessIssue {
            transport: AccessTransport::Picoboot,
            reason: AccessReason::DriverMissing,
            os_code: Some(28),
            interface: Some(1),
            port: None,
            message: "missing WinUSB".into(),
            windows_instance: None,
        });
        assert_eq!(
            flash_protocol(board, Some(&drive), &automatic, true),
            if crate::setup::has_winusb_helper() {
                Protocol::Picoboot
            } else {
                Protocol::Uf2
            }
        );
        assert_eq!(
            flash_protocol(board, Some(&drive), &automatic, false),
            Protocol::Picoboot
        );
        let explicit = Settings {
            protocol: Some(Protocol::Picoboot),
            ..Default::default()
        };
        assert_eq!(
            flash_protocol(board, Some(&drive), &explicit, true),
            Protocol::Picoboot
        );
        drive.volume = None;
        assert_eq!(
            flash_protocol(board, Some(&drive), &automatic, true),
            Protocol::Picoboot
        );
    }

    #[test]
    fn uf2_reports_physical_erase_units_without_promising_preservation() {
        let plan = Prepared {
            board: crate::boards::get("pico").unwrap(),
            protocol: Protocol::Uf2,
            device: None,
            settings: super::super::Settings::default(),
            firmware: crate::firmware::Firmware {
                segments: vec![crate::firmware::Segment {
                    address: 0x1000_0100,
                    data: vec![0x42; 256],
                }],
                uf2: None,
                name: "test.uf2".into(),
                source_sha256: None,
            },
            erase_only: None,
        };
        let check = FlashCheck::new(&plan).unwrap();
        assert_eq!(
            check.erase_ranges,
            [Range {
                start: 0x1000_0000,
                end: 0x1000_1000
            }]
        );
        assert!(
            !check
                .checks_pending
                .iter()
                .any(|s| s.contains("Preservation"))
        );
        assert!(check.warnings.iter().any(|s| s.contains("not preserved")));
    }
}
