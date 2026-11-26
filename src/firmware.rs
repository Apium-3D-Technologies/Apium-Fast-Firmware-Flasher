use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use object::{
    elf,
    read::elf::{ElfFile32, FileHeader, ProgramHeader},
};
use serde::Serialize;

use crate::boards::{Board, Protocol};

const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Segment {
    pub address: u32,
    pub data: Vec<u8>,
}

impl Segment {
    pub fn end(&self) -> Result<u32> {
        self.address
            .checked_add(self.data.len().try_into()?)
            .ok_or_else(|| anyhow!("Firmware segment address overflows."))
    }
}

#[derive(Clone, Debug)]
pub enum Source {
    File { path: PathBuf, offset: Option<u32> },
    Segments(Vec<(u32, PathBuf)>),
}

#[derive(Debug)]
pub struct Firmware {
    pub segments: Vec<Segment>,
    pub uf2: Option<Vec<u8>>,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

impl Firmware {
    pub fn ranges(&self) -> Vec<Range> {
        self.segments
            .iter()
            .map(|segment| Range {
                start: segment.address,
                end: segment.end().expect("validated segment"),
            })
            .collect()
    }
}

pub fn load(source: &Source, board: &Board, protocol: Protocol) -> Result<Firmware> {
    let mut firmware = match source {
        Source::File { path, offset } => {
            let bytes = read(path)?;
            let extension = extension(path);
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into();
            let (segments, uf2) = match extension.as_str() {
                "bin" if protocol != Protocol::Uf2 => {
                    let address = offset.or(board.offset).ok_or_else(|| {
                        anyhow!(
                            "Set --offset for this raw binary. Run `afk guide offsets` for details."
                        )
                    })?;
                    (
                        vec![Segment {
                            address,
                            data: bytes,
                        }],
                        None,
                    )
                }
                "hex" if supports_elf_hex(protocol) => {
                    ensure!(
                        offset.is_none(),
                        "Intel HEX already specifies its flash addresses."
                    );
                    (intel_hex(&bytes)?, None)
                }
                "elf" if supports_elf_hex(protocol) => {
                    ensure!(
                        offset.is_none(),
                        "ELF already specifies its load addresses."
                    );
                    (elf_segments(&bytes, board)?, None)
                }
                "uf2" if protocol == Protocol::Uf2 => {
                    ensure!(
                        offset.is_none(),
                        "UF2 already specifies its flash addresses."
                    );
                    (uf2_segments(&bytes, board)?, Some(bytes))
                }
                _ => bail!(
                    "Firmware extension `.{extension}` is unsupported for {}.",
                    protocol.name()
                ),
            };
            Firmware {
                segments,
                uf2,
                name,
            }
        }
        Source::Segments(paths) => {
            ensure!(
                protocol == Protocol::Esp,
                "Explicit multi-image segments require the ESP backend."
            );
            let mut segments = Vec::with_capacity(paths.len());
            for (address, path) in paths {
                ensure!(extension(path) == "bin", "ESP segments must be .bin files.");
                segments.push(Segment {
                    address: *address,
                    data: read(path)?,
                });
            }
            Firmware {
                segments,
                uf2: None,
                name: format!("{} image segments", paths.len()),
            }
        }
    };
    normalize(&mut firmware.segments, board, protocol)?;
    Ok(firmware)
}

fn supports_elf_hex(protocol: Protocol) -> bool {
    matches!(
        protocol,
        Protocol::Stk500v1
            | Protocol::Stk500v2
            | Protocol::Jtag2Updi
            | Protocol::Stm32Dfu
            | Protocol::Stm32Uart
            | Protocol::SamBa
    )
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let metadata =
        std::fs::metadata(path).with_context(|| format!("Could not access {}", path.display()))?;
    ensure!(metadata.is_file(), "Firmware input must be a regular file.");
    let file = File::open(path).with_context(|| format!("Could not open {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "Firmware input must be a regular file."
    );
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(!bytes.is_empty(), "{} is empty.", path.display());
    ensure!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "{} exceeds 128 MiB.",
        path.display()
    );
    Ok(bytes)
}

fn normalize(segments: &mut Vec<Segment>, board: &Board, protocol: Protocol) -> Result<()> {
    ensure!(
        !segments.is_empty(),
        "No flash data was found in the firmware."
    );
    segments.sort_by_key(|segment| segment.address);
    let mut previous_end = None;
    for segment in segments.iter() {
        let end = segment.end()?;
        ensure!(!segment.data.is_empty(), "A firmware segment is empty.");
        ensure!(
            segment.address >= board.flash_start && end <= board.flash_end,
            "Range 0x{:08x}–0x{end:08x} is outside the writable range 0x{:08x}–0x{:08x} for {}.",
            segment.address,
            board.flash_start,
            board.flash_end,
            board.name
        );
        if let Some(previous) = previous_end {
            ensure!(segment.address >= previous, "Firmware segments overlap.");
            if protocol == Protocol::Esp {
                ensure!(
                    (previous - 1) / 4096 < segment.address / 4096,
                    "ESP image segments share an erase sector."
                );
            }
        }
        if protocol == Protocol::Esp {
            ensure!(
                segment.address.is_multiple_of(4096),
                "ESP segment addresses must be 4 KiB aligned."
            );
        }
        previous_end = Some(end);
    }
    if protocol != Protocol::Esp {
        let mut merged: Vec<Segment> = Vec::new();
        for segment in std::mem::take(segments) {
            if let Some(previous) = merged.last_mut()
                && previous.end()? == segment.address
            {
                previous.data.extend(segment.data);
            } else {
                merged.push(segment);
            }
        }
        *segments = merged;
    }
    Ok(())
}

fn intel_hex(bytes: &[u8]) -> Result<Vec<Segment>> {
    let mut base = 0u32;
    let mut eof = false;
    let mut segments = Vec::new();
    for (index, line) in std::str::from_utf8(bytes)?.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        ensure!(!eof, "Intel HEX contains a record after EOF.");
        let digits = line
            .strip_prefix(':')
            .ok_or_else(|| anyhow!("Invalid Intel HEX record on line {}.", index + 1))?;
        ensure!(
            digits.len().is_multiple_of(2)
                && digits.len() >= 10
                && digits.len() <= 520
                && digits.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid Intel HEX record length on line {}.",
            index + 1
        );
        let record: Vec<u8> = digits
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair)?, 16).map_err(anyhow::Error::from)
            })
            .collect::<Result<_>>()?;
        let count = usize::from(record[0]);
        ensure!(
            record.len() == count + 5 && record.iter().copied().fold(0u8, u8::wrapping_add) == 0,
            "Invalid Intel HEX checksum or byte count on line {}.",
            index + 1
        );
        let address = u16::from_be_bytes([record[1], record[2]]);
        let data = &record[4..4 + count];
        match (record[3], data) {
            (0, []) => {}
            (0, data) => {
                ensure!(
                    u32::from(address) + data.len() as u32 <= 0x10000,
                    "Intel HEX record crosses an address window."
                );
                let address = base
                    .checked_add(u32::from(address))
                    .ok_or_else(|| anyhow!("Intel HEX address overflows."))?;
                segments.push(Segment {
                    address,
                    data: data.to_vec(),
                });
            }
            (1, []) if address == 0 => eof = true,
            (2, [hi, lo]) if address == 0 => base = u32::from(u16::from_be_bytes([*hi, *lo])) << 4,
            (4, [hi, lo]) if address == 0 => base = u32::from(u16::from_be_bytes([*hi, *lo])) << 16,
            (3 | 5, [_, _, _, _]) if address == 0 => {}
            _ => bail!(
                "Unsupported or malformed Intel HEX record on line {}.",
                index + 1
            ),
        }
    }
    ensure!(eof, "Intel HEX is missing its EOF record.");
    Ok(segments)
}

pub fn write_hex(mut writer: impl std::io::Write, segments: &[Segment]) -> Result<()> {
    fn record(writer: &mut impl std::io::Write, kind: u8, address: u16, data: &[u8]) -> Result<()> {
        let mut bytes = vec![data.len() as u8, (address >> 8) as u8, address as u8, kind];
        bytes.extend_from_slice(data);
        bytes.push(0u8.wrapping_sub(bytes.iter().copied().fold(0u8, u8::wrapping_add)));
        write!(writer, ":")?;
        for byte in bytes {
            write!(writer, "{byte:02X}")?;
        }
        writeln!(writer)?;
        Ok(())
    }

    let mut high = None;
    for segment in segments {
        let mut address = segment.address;
        let mut remaining = segment.data.as_slice();
        while !remaining.is_empty() {
            let window = (address >> 16) as u16;
            if high != Some(window) {
                record(&mut writer, 4, 0, &window.to_be_bytes())?;
                high = Some(window);
            }
            let length = remaining
                .len()
                .min(16)
                .min(0x10000 - (address as u16 as usize));
            record(&mut writer, 0, address as u16, &remaining[..length])?;
            address += length as u32;
            remaining = &remaining[length..];
        }
    }
    record(&mut writer, 1, 0, &[])
}

fn elf_segments(bytes: &[u8], board: &Board) -> Result<Vec<Segment>> {
    let elf_file = ElfFile32::<object::LittleEndian>::parse(bytes)
        .context("Expected a little-endian 32-bit ELF image")?;
    let header = elf_file.elf_header();
    let endian = elf_file.endian();
    let architecture = header.e_machine(endian).0;
    ensure!(
        Some(architecture) == board.elf_machine,
        "ELF architecture does not match {}.",
        board.mcu
    );
    ensure!(
        header.e_type(endian) == elf::ET_EXEC,
        "Expected a linked ELF executable."
    );
    elf_file
        .elf_program_headers()
        .iter()
        .filter(|header| header.p_type(endian) == elf::PT_LOAD && header.p_filesz(endian) != 0)
        .map(|header| {
            let address = header.p_paddr(endian);
            let data = header
                .data(endian, bytes)
                .map_err(|_| anyhow!("Invalid ELF segment."))?;
            Ok(Segment {
                address,
                data: data.to_vec(),
            })
        })
        .collect()
}

#[cfg(feature = "maintainer")]
pub fn read_flash_elf(path: &Path, board: &Board) -> Result<Vec<Segment>> {
    let mut segments = elf_segments(&read(path)?, board)?;
    normalize(&mut segments, board, board.protocol)?;
    Ok(segments)
}

fn uf2_segments(bytes: &[u8], board: &Board) -> Result<Vec<Segment>> {
    let mut numbers = BTreeSet::new();
    let mut segments = Vec::new();
    ensure!(
        bytes.len().is_multiple_of(512),
        "UF2 size is not a multiple of 512 bytes."
    );
    for block in bytes.as_chunks::<512>().0 {
        let field = |offset| u32::from_le_bytes(block[offset..offset + 4].try_into().unwrap());
        ensure!(
            field(0) == 0x0a324655 && field(4) == 0x9e5d5157 && field(508) == 0x0ab16f30,
            "Invalid UF2 block signature."
        );
        let flags = field(8);
        let family = field(28);
        ensure!(
            flags & 0x2000 != 0 && flags & 0x1000 == 0,
            "UF2 requires an MCU family ID and a flash image."
        );
        ensure!(
            board.family == Some(family)
                || (board.mcu == "rp2350" && matches!(family, 0xe48bff5a | 0xe48bff5b)),
            "UF2 family 0x{family:08x} is incompatible with {}.",
            board.name
        );
        let block_number = field(20);
        let total = field(24);
        ensure!(
            total as usize == bytes.len() / 512
                && block_number < total
                && numbers.insert(block_number),
            "UF2 blocks are missing or duplicated."
        );
        if flags & 1 == 0 {
            let address = field(12);
            let length = field(16) as usize;
            ensure!(
                length == 256 && address.is_multiple_of(256),
                "Pico UF2 blocks require a 256-byte aligned flash page."
            );
            segments.push(Segment {
                address,
                data: block[32..32 + length].to_vec(),
            });
        }
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards;

    #[test]
    fn intel_hex_round_trip_crosses_an_extended_address_window() -> Result<()> {
        let expected = vec![Segment {
            address: 0xfffc,
            data: (0..20).collect(),
        }];
        let mut bytes = Vec::new();
        write_hex(&mut bytes, &expected)?;
        let mut found = intel_hex(&bytes)?;
        normalize(
            &mut found,
            boards::get("arduino-mega-2560")?,
            Protocol::Stk500v2,
        )?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address, expected[0].address);
        assert_eq!(found[0].data, expected[0].data);
        assert!(intel_hex(b":01000000ff02\n:00000001ff\n").is_err());
        Ok(())
    }

    #[test]
    fn protected_and_overlapping_ranges_are_rejected() -> Result<()> {
        let octopus = boards::get("btt-octopus-v1.1-f446")?;
        assert!(
            normalize(
                &mut vec![Segment {
                    address: 0x08000000,
                    data: vec![1]
                }],
                octopus,
                Protocol::Stm32Dfu
            )
            .is_err()
        );
        let mut overlapping = vec![
            Segment {
                address: 0x08008000,
                data: vec![1, 2, 3],
            },
            Segment {
                address: 0x08008002,
                data: vec![4],
            },
        ];
        assert!(normalize(&mut overlapping, octopus, Protocol::Stm32Dfu).is_err());
        Ok(())
    }

    #[test]
    fn uf2_checks_family_blocks_and_board_flash_size() -> Result<()> {
        fn block(address: u32, number: u32, count: u32, family: u32) -> Vec<u8> {
            let mut bytes = vec![0; 512];
            for (offset, value) in [
                (0, 0x0a324655),
                (4, 0x9e5d5157),
                (8, 0x2000),
                (12, address),
                (16, 256),
                (20, number),
                (24, count),
                (28, family),
                (508, 0x0ab16f30),
            ] {
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            bytes
        }
        let pico = boards::get("pico")?;
        let image = block(0x10000000, 0, 1, 0xe48bff56);
        assert_eq!(uf2_segments(&image, pico)?.len(), 1);
        assert!(uf2_segments(&image, boards::get("pico-2")?).is_err());
        let repeated = [
            block(0x10000000, 0, 2, 0xe48bff56),
            block(0x10000100, 0, 2, 0xe48bff56),
        ]
        .concat();
        assert!(uf2_segments(&repeated, pico).is_err());

        let high = block(0x10200000, 0, 1, 0xe48bff56);
        let nano = boards::get("arduino-nano-rp2040-connect")?;
        normalize(&mut uf2_segments(&high, nano)?, nano, Protocol::Uf2)?;
        for id in ["pico", "pico-w", "btt-skr-pico-v1.0"] {
            let board = boards::get(id)?;
            assert!(normalize(&mut uf2_segments(&high, board)?, board, Protocol::Uf2).is_err());
        }
        Ok(())
    }
}
