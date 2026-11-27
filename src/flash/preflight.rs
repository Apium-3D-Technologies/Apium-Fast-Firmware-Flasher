use super::{Erase, Prepared};
use crate::{boards::Protocol, firmware::Range};
use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct FlashCheck {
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
        let erase_ranges = controller
            .erase_sectors(
                &plan.firmware.segments,
                plan.board.flash_start,
                plan.board.flash_end,
                plan.settings.erase == Erase::Chip,
            )?
            .into_iter()
            .map(|(_, range)| range)
            .collect();
        Ok(Self {
            board: plan.board.id.clone(),
            controller: controller.id.clone(),
            protocol: plan.protocol,
            addressed_image_sha256: plan.firmware.sha256(),
            source_sha256: plan.firmware.source_sha256.clone(),
            write_ranges: plan.firmware.ranges(),
            erase_ranges,
            checks_pending: if plan.protocol == Protocol::Picoboot {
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
            } else {
                vec![
                    "Physical target identity and capacity".into(),
                    "Read/write protection and transport access".into(),
                    "Preservation reads before partial erase".into(),
                ]
            },
            warnings: if plan.protocol == Protocol::AvrProgrammer {
                vec!["Chip erase removes the bootloader and may erase EEPROM according to existing fuse settings".into(),
                    "Existing boot and clock fuses remain; an application-only image may require a reviewed fuse configuration to boot".into()]
            } else if plan.protocol == Protocol::Uf2 {
                vec!["UF2 drive transport provides no flash readback or application-start confirmation".into(),
                    "Unwritten pages in each touched 4 KiB sector are not preserved by the ROM UF2 loader".into()]
            } else if plan.protocol == Protocol::Picoboot {
                vec![
                    "Flash capacity is not independently measured; select the exact board profile"
                        .into(),
                ]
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
