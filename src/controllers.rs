use crate::firmware::{Range, Segment};
use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Controller {
    pub id: String,
    pub architecture: String,
    pub flash_start: u32,
    pub flash_size: u32,
    pub alignment: u32,
    pub chip_id: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avr_signature: Option<String>,
    pub probe_target: Option<String>,
    pub ram_start: Option<u32>,
    pub ram_size: Option<u32>,
    pub erase_size: Option<u32>,
    #[serde(default)]
    pub erase_sizes: Vec<u32>,
}

#[derive(Deserialize)]
struct Database {
    controller: Vec<Controller>,
}
static DATABASE: LazyLock<Database> = LazyLock::new(|| {
    let db: Database = toml::from_str(include_str!("../resources/controllers.toml"))
        .expect("valid controller database");
    for (index, controller) in db.controller.iter().enumerate() {
        assert!(
            !db.controller[..index]
                .iter()
                .any(|other| other.id == controller.id)
        );
        assert!(controller.alignment.is_power_of_two());
        if !controller.erase_sizes.is_empty() {
            assert_eq!(
                controller.erase_sizes.iter().sum::<u32>(),
                controller.flash_size
            );
        } else {
            let size = controller.erase_size.expect("erase geometry");
            assert!(size > 0 && controller.flash_size.is_multiple_of(size));
        }
    }
    db
});

pub(crate) fn all() -> &'static [Controller] {
    &DATABASE.controller
}

pub fn get(id: &str) -> Result<&'static Controller> {
    DATABASE
        .controller
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| anyhow!("Unknown controller {id}"))
}

impl Controller {
    /// External flash chips can be smaller than the controller's supported maximum.
    /// Callers must separately validate the board's protected bounds.
    pub(crate) fn physical_sectors(&self, capacity: u32) -> Result<Vec<(u16, Range)>> {
        ensure!(
            self.architecture == "esp",
            "Measured external geometry requires an ESP controller"
        );
        let size = self
            .erase_size
            .context("Unknown external flash erase size")?;
        ensure!(
            capacity > 0 && capacity <= self.flash_size && capacity.is_multiple_of(size),
            "Invalid measured flash capacity"
        );
        self.sectors()
            .into_iter()
            .take((capacity / size) as usize)
            .enumerate()
            .map(|(index, range)| Ok((index.try_into()?, range)))
            .collect()
    }
    /// Check Cortex-M stack and Thumb reset vectors without touching a device.
    pub(crate) fn validate_boot_vectors(&self, data: &[u8], start: u32, end: u32) -> Result<()> {
        ensure!(
            data.len() >= 8,
            "Firmware must include both Cortex-M boot vectors"
        );
        let stack = u32::from_le_bytes(data[..4].try_into()?);
        let reset = u32::from_le_bytes(data[4..8].try_into()?);
        let ram_start = self
            .ram_start
            .ok_or_else(|| anyhow!("Unknown controller RAM bounds"))?;
        let ram_end = ram_start
            + self
                .ram_size
                .ok_or_else(|| anyhow!("Unknown controller RAM size"))?;
        // SAM3X SRAM0 is also accessible through its separate bank alias.
        // Klipper's SAM3X8E linker uses 0x20000000 + 0x18000 as the initial stack pointer.
        let sam_stack = self.id == "sam3x8e"
            && ((0x2000_0001..=0x2001_0000).contains(&stack) || stack == 0x2001_8000);
        ensure!(
            stack.is_multiple_of(4) && ((stack > ram_start && stack <= ram_end) || sam_stack),
            "Initial stack pointer 0x{stack:08x} is outside controller RAM or unaligned"
        );
        ensure!(
            reset & 1 == 1 && (start..end).contains(&(reset & !1)),
            "Reset vector 0x{reset:08x} must be a Thumb address inside application flash"
        );
        Ok(())
    }

    pub fn end(&self) -> u32 {
        self.flash_start + self.flash_size
    }

    pub fn sectors(&self) -> Vec<Range> {
        let sizes = if let Some(size) = self.erase_size {
            vec![size; (self.flash_size / size) as usize]
        } else {
            self.erase_sizes.clone()
        };
        let mut address = self.flash_start;
        sizes
            .into_iter()
            .map(|size| {
                let range = Range {
                    start: address,
                    end: address + size,
                };
                address += size;
                range
            })
            .collect()
    }

    pub fn touched_sectors(
        &self,
        segments: &[Segment],
        start: u32,
        end: u32,
    ) -> Result<Vec<(u16, Range)>> {
        let mut touched = Vec::new();
        for (index, range) in self.sectors().into_iter().enumerate() {
            if segments.iter().any(|segment| {
                segment.address < range.end && segment.end().is_ok_and(|end| end > range.start)
            }) {
                ensure!(
                    range.start >= start && range.end <= end,
                    "Erase would touch a protected region at 0x{:08x}",
                    range.start
                );
                touched.push((index.try_into()?, range));
            }
        }
        ensure!(!touched.is_empty(), "No writable flash sectors");
        Ok(touched)
    }

    pub fn erase_sectors(
        &self,
        segments: &[Segment],
        start: u32,
        end: u32,
        whole_chip: bool,
    ) -> Result<Vec<(u16, Range)>> {
        if whole_chip {
            ensure!(
                start == self.flash_start && end == self.end(),
                "Full-chip erase would destroy protected board regions; select a full-controller profile"
            );
            self.sectors()
                .into_iter()
                .enumerate()
                .map(|(index, range)| Ok((u16::try_from(index)?, range)))
                .collect()
        } else {
            self.touched_sectors(segments, start, end)
        }
    }
}

/// Merge an image into a complete, previously read erase unit.
pub fn preserve_sector(start: u32, mut original: Vec<u8>, segments: &[Segment]) -> Result<Segment> {
    let end = start
        .checked_add(original.len().try_into()?)
        .ok_or_else(|| anyhow!("Sector address overflow"))?;
    for segment in segments {
        let from = start.max(segment.address);
        let to = end.min(segment.end()?);
        if from < to {
            original[(from - start) as usize..(to - start) as usize].copy_from_slice(
                &segment.data[(from - segment.address) as usize..(to - segment.address) as usize],
            );
        }
    }
    Ok(Segment {
        address: start,
        data: original,
    })
}

/// Whether every byte in an erase unit is supplied by the input image.
pub(crate) fn covers(segments: &[Segment], range: &Range) -> Result<bool> {
    let mut spans = segments
        .iter()
        .map(|s| Ok((s.address, s.end()?)))
        .collect::<Result<Vec<_>>>()?;
    spans.sort_unstable();
    let mut next = range.start;
    for (start, end) in spans {
        if start > next {
            break;
        }
        next = next.max(end);
        if next >= range.end {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn coalesce(segments: Vec<Segment>, limit: usize) -> Result<Vec<Segment>> {
    let mut result: Vec<Segment> = Vec::new();
    for segment in segments {
        if let Some(last) = result.last_mut()
            && last.end()? == segment.address
            && last.data.len() + segment.data.len() <= limit
        {
            last.data.extend_from_slice(&segment.data);
        } else {
            result.push(segment);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_esp_geometry_and_covered_units_do_not_use_profile_maximum() -> Result<()> {
        let controller = get("esp8266")?;
        let sectors = controller.physical_sectors(4 * 1024 * 1024)?;
        assert_eq!(sectors.len(), 1024);
        assert_eq!(sectors.last().unwrap().1.end, 4 * 1024 * 1024);
        assert!(controller.physical_sectors(0).is_err());
        assert!(controller.physical_sectors(4097).is_err());
        let image = [
            Segment {
                address: 0,
                data: vec![0; 2048],
            },
            Segment {
                address: 2048,
                data: vec![1; 2048],
            },
        ];
        assert!(covers(
            &image,
            &Range {
                start: 0,
                end: 4096
            }
        )?);
        assert!(!covers(
            &image,
            &Range {
                start: 0,
                end: 8192
            }
        )?);
        assert!(!covers(
            &[
                image[0].clone(),
                Segment {
                    address: 2049,
                    data: vec![0; 2047]
                }
            ],
            &Range {
                start: 0,
                end: 4096
            }
        )?);
        let merged = coalesce(
            (0..17)
                .map(|index| Segment {
                    address: index * 4096,
                    data: vec![index as u8; 4096],
                })
                .collect(),
            65536,
        )?;
        assert_eq!(
            merged
                .iter()
                .map(|segment| segment.data.len())
                .collect::<Vec<_>>(),
            [65536, 4096]
        );
        assert_eq!(merged[0].data[4096], 1);
        Ok(())
    }

    #[test]
    fn cortex_vectors_require_a_valid_stack_and_thumb_entry() -> Result<()> {
        for id in [
            "sam3x8e",
            "stm32f103c8",
            "stm32f103cb",
            "stm32f401cc",
            "stm32f411ce",
            "stm32f446",
        ] {
            let controller = get(id)?;
            let stack = controller.ram_start.unwrap() + controller.ram_size.unwrap();
            let entry = controller.flash_start + 0x101;
            let vectors = |sp: u32, pc: u32| [sp.to_le_bytes(), pc.to_le_bytes()].concat();
            controller.validate_boot_vectors(
                &vectors(stack, entry),
                controller.flash_start,
                controller.end(),
            )?;
            for data in [
                vectors(stack + 4, entry),
                vectors(stack - 1, entry),
                vectors(stack, entry & !1),
                vectors(stack, controller.end() | 1),
                vec![0xff; 8],
                vec![0; 4],
            ] {
                assert!(
                    controller
                        .validate_boot_vectors(&data, controller.flash_start, controller.end())
                        .is_err(),
                    "{id}"
                );
            }
        }
        get("sam3x8e")?.validate_boot_vectors(
            &[0x2001_0000u32.to_le_bytes(), 0x0008_0101u32.to_le_bytes()].concat(),
            0x80000,
            0x100000,
        )?;
        Ok(())
    }
    #[test]
    fn geometry_distinguishes_f1_pages_and_f4_sectors() -> Result<()> {
        assert_eq!(get("stm32f103c8")?.sectors().len(), 64);
        assert_eq!(get("stm32f103cb")?.sectors().len(), 128);
        assert_eq!(get("stm32f401cc")?.sectors().len(), 6);
        assert_eq!(get("stm32f411ce")?.sectors().len(), 8);
        Ok(())
    }
    #[test]
    fn partial_sector_updates_preserve_unwritten_bytes() -> Result<()> {
        let merged = preserve_sector(
            100,
            vec![7; 8],
            &[Segment {
                address: 102,
                data: vec![1, 2],
            }],
        )?;
        assert_eq!(merged.data, [7, 7, 1, 2, 7, 7, 7, 7]);
        let image = [Segment {
            address: 0x0800_8000,
            data: vec![0; 4],
        }];
        assert!(
            get("stm32f411ce")?
                .touched_sectors(&image, 0x0800_8001, 0x0808_0000)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn explicit_chip_erase_covers_every_sector_and_rejects_protected_profiles() -> Result<()> {
        let controller = get("stm32f411ce")?;
        let segments = [Segment {
            address: controller.flash_start,
            data: vec![0; 4],
        }];
        assert_eq!(
            controller
                .erase_sectors(&segments, controller.flash_start, controller.end(), false)?
                .len(),
            1
        );
        let all =
            controller.erase_sectors(&segments, controller.flash_start, controller.end(), true)?;
        assert_eq!(all.len(), 8);
        assert_eq!(all.last().unwrap().1.end, controller.end());
        assert!(
            controller
                .erase_sectors(
                    &segments,
                    controller.flash_start + 32768,
                    controller.end(),
                    true
                )
                .is_err()
        );
        Ok(())
    }
}
