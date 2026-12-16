use std::{
    collections::BTreeSet,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use object::{
    Object, ObjectSection, elf,
    read::elf::{ElfFile32, FileHeader, ProgramHeader},
};
use serde::Serialize;

use crate::{
    boards::{Board, Protocol},
    checksum,
};

pub(crate) mod backup;
mod esp_manifest;

const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
const UF2_MAGIC: [u8; 8] = [0x55, 0x46, 0x32, 0x0a, 0x57, 0x51, 0x5d, 0x9e];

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
    Backup(backup::Backup),
    Segments(Vec<(u32, PathBuf)>),
}

#[derive(Debug, thiserror::Error)]
#[error("Set --offset for this raw binary. Run `fff guide offsets` for details.")]
pub(crate) struct MissingOffset;

#[derive(Debug)]
pub struct Firmware {
    pub segments: Vec<Segment>,
    pub uf2: Option<Vec<u8>>,
    pub name: String,
    pub source_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: u32,
    pub end: u32,
}

impl Firmware {
    /// Hash the normalized, addressed image; segment boundaries are included.
    pub fn sha256(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        for segment in &self.segments {
            hash.update(segment.address.to_le_bytes());
            hash.update((segment.data.len() as u64).to_le_bytes());
            hash.update(&segment.data);
        }
        checksum::hex(&hash.finalize())
    }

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
            if backup::is_container(path) || bytes.starts_with(backup::MAGIC) {
                ensure!(
                    offset.is_none(),
                    "An FFF backup supplies its own flash address"
                );
                let backup = backup::from_bytes(path, bytes, None)?;
                return load(&Source::Backup(backup), board, protocol);
            }
            let source_sha256 = checksum::sha256(&bytes);
            let extension = format(&bytes).unwrap_or_else(|| {
                match extension(path).as_str() {
                    "elf" => "elf",
                    "hex" => "hex",
                    "uf2" => "uf2",
                    "json" => "json",
                    _ => "bin",
                }
                .into()
            });
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into();
            let (segments, uf2) = match extension.as_str() {
                "json" if protocol == Protocol::Esp => {
                    ensure!(
                        offset.is_none(),
                        "An ESP-IDF manifest supplies its own addresses."
                    );
                    (esp_manifest::segments(&bytes, path, board)?, None)
                }
                "bin" if protocol != Protocol::Uf2 => {
                    let address = offset
                        .or_else(|| binary_offset(&bytes, board))
                        .ok_or(MissingOffset)?;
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
                "uf2" if matches!(protocol, Protocol::Uf2 | Protocol::Picoboot) => {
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
                source_sha256: Some(source_sha256),
            }
        }
        Source::Backup(backup) => {
            backup.manifest.validate_board(board)?;
            ensure!(
                protocol != Protocol::Uf2,
                "Raw backups require an addressed write transport"
            );
            Firmware {
                segments: vec![Segment {
                    address: backup.manifest.offset,
                    data: backup.data.to_vec(),
                }],
                uf2: None,
                name: backup
                    .path
                    .file_name()
                    .unwrap_or(backup.path.as_os_str())
                    .to_string_lossy()
                    .into(),
                source_sha256: Some(backup.manifest.sha256.clone()),
            }
        }
        Source::Segments(paths) => {
            ensure!(
                protocol == Protocol::Esp,
                "Explicit multi-image segments require the ESP backend."
            );
            let mut segments = Vec::with_capacity(paths.len());
            for (address, path) in paths {
                let data = read(path)?;
                ensure!(
                    format(&data).is_none(),
                    "Explicit ESP segments require raw binary data; provide the addressed HEX/ELF/UF2/manifest as a single input instead"
                );
                segments.push(Segment {
                    address: *address,
                    data,
                });
            }
            Firmware {
                segments,
                uf2: None,
                name: format!("{} image segments", paths.len()),
                source_sha256: None,
            }
        }
    };
    normalize(&mut firmware.segments, board, protocol)?;
    if protocol == Protocol::Esp {
        if board.mcu == "esp8266" {
            if let Some(boot) = firmware.segments.first().filter(|s| s.address == 0) {
                crate::flash::esp8266::validate_boot_image(&boot.data)?;
            }
        } else {
            validate_esp_headers(&firmware.segments, board.mcu.parse()?)?;
        }
    }
    Ok(firmware)
}

fn supports_elf_hex(protocol: Protocol) -> bool {
    matches!(
        protocol,
        Protocol::Avr109
            | Protocol::AvrProgrammer
            | Protocol::Swd
            | Protocol::Jtag
            | Protocol::Stk500v1
            | Protocol::Stk500v2
            | Protocol::Jtag2Updi
            | Protocol::Stm32Dfu
            | Protocol::ArduinoDfu
            | Protocol::Stm32Uart
            | Protocol::Bossac
            | Protocol::SamBa
            | Protocol::Picoboot
    )
}

/// Content signatures take precedence over a user-controlled filename.
pub(crate) fn format(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(backup::MAGIC) {
        Some("fff".into())
    } else if bytes.starts_with(b"\x7fELF") {
        Some("elf".into())
    } else if bytes.starts_with(&UF2_MAGIC) {
        Some("uf2".into())
    } else if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b':')
    {
        Some("hex".into())
    } else if serde_json::from_slice::<serde_json::Value>(bytes)
        .is_ok_and(|value| value.get("flash_files").is_some())
    {
        Some("json".into())
    } else {
        None
    }
}

pub(crate) fn is_uf2(source: &Source) -> bool {
    let Source::File { path, .. } = source else {
        return false;
    };
    let mut magic = [0; 8];
    path.is_file()
        && File::open(path)
            .and_then(|mut file| file.read_exact(&mut magic))
            .is_ok()
        && magic == UF2_MAGIC
}

/// Only negative evidence for device selection. A file never identifies a physical device.
#[derive(Clone, Debug, Default)]
pub(crate) enum ImageHint {
    #[default]
    Unknown,
    Esp(Option<String>),
    Uf2(String),
    Elf(u16),
    Hex(Range),
}

impl ImageHint {
    pub(crate) fn read(source: &Source) -> Result<Self> {
        let path = match source {
            Source::File { path, .. } => path,
            Source::Backup(_) => return Ok(Self::Unknown),
            Source::Segments(files) => {
                let mut chip = None;
                for (_, path) in files {
                    if let Some(mcu) = esp_image_mcu(&read(path)?) {
                        ensure!(
                            chip.as_ref().is_none_or(|previous| previous == &mcu),
                            "Conflicting ESP chip IDs in firmware segments. Check {}.",
                            path.display()
                        );
                        chip = Some(mcu);
                    }
                }
                return Ok(Self::Esp(chip));
            }
        };
        let bytes = read(path)?;
        match format(&bytes).as_deref() {
            Some("uf2") => {
                let family = bytes.get(28..32).context("Truncated UF2 header")?;
                let family = u32::from_le_bytes(family.try_into()?);
                let board = crate::boards::all()
                    .iter()
                    .find(|b| matches_family(b, family))
                    .with_context(|| format!("Unsupported UF2 family 0x{family:08x}"))?;
                // Check flags, family consistency and block numbering before any USB transition.
                uf2_segments(&bytes, board)?;
                Ok(Self::Uf2(board.mcu.clone()))
            }
            Some("json") => {
                let manifest: serde_json::Value = serde_json::from_slice(&bytes)?;
                let chip = manifest["extra_esptool_args"]["chip"]
                    .as_str()
                    .context("Missing ESP-IDF chip name")?
                    .parse::<espflash::target::Chip>()
                    .context("Unsupported ESP-IDF chip name")?;
                Ok(Self::Esp(Some(chip.to_string())))
            }
            Some("elf") => {
                let elf = ElfFile32::<object::LittleEndian>::parse(&*bytes)
                    .context("Expected a little-endian 32-bit ELF image")?;
                Ok(Self::Elf(elf.elf_header().e_machine(elf.endian()).0))
            }
            Some("hex") => {
                let segments = intel_hex(&bytes)?;
                let start = segments
                    .iter()
                    .map(|s| s.address)
                    .min()
                    .context("Empty Intel HEX image")?;
                let mut end = start;
                for segment in segments {
                    end = end.max(segment.end()?);
                }
                Ok(Self::Hex(Range { start, end }))
            }
            Some(_) => Ok(Self::Unknown),
            None => Ok(esp_image_mcu(&bytes).map_or(Self::Unknown, |mcu| Self::Esp(Some(mcu)))),
        }
    }

    pub(crate) fn controller(&self) -> Option<&str> {
        match self {
            Self::Esp(Some(mcu)) | Self::Uf2(mcu) => Some(mcu),
            _ => None,
        }
    }

    pub(crate) fn matches(&self, board: &Board, protocol: Protocol) -> bool {
        if self
            .controller()
            .is_some_and(|id| !board.mcu.eq_ignore_ascii_case(id))
        {
            return false;
        }
        match self {
            Self::Unknown => true,
            Self::Uf2(_) => matches!(protocol, Protocol::Picoboot | Protocol::Uf2),
            Self::Esp(_) => protocol == Protocol::Esp,
            Self::Elf(machine) => supports_elf_hex(protocol) && board.elf_machine == Some(*machine),
            Self::Hex(range) => {
                supports_elf_hex(protocol)
                    && range.start >= board.flash_start
                    && range.end <= board.flash_end
            }
        }
    }

    pub(crate) fn offline_profile(&self) -> Option<&'static Board> {
        self.controller()?;
        let mut profiles = crate::boards::all()
            .iter()
            .filter(|b| self.matches(b, b.protocol));
        let only = profiles.next()?;
        profiles.next().is_none().then_some(only)
    }
}

fn matches_family(board: &Board, family: u32) -> bool {
    board.family == Some(family)
        || (board.mcu == "rp2350" && matches!(family, 0xe48bff5a | 0xe48bff5b))
}

fn esp_image_mcu(bytes: &[u8]) -> Option<String> {
    // Embedded headers are meaningful only in merged images. Embedded data in
    // unrelated binaries can coincidentally contain 0xe9 and a valid chip ID.
    for offset in [0, 0x1000, 0x2000] {
        if offset != 0 && bytes.get(0x8000..0x8002) != Some(&[0xaa, 0x50]) {
            continue;
        }
        if let Some(header) = bytes
            .get(offset..offset + 24)
            .filter(|header| header[0] == 0xe9 && (1..=16).contains(&header[1]))
        {
            if crate::flash::esp8266::validate_boot_image(&bytes[offset..]).is_ok() {
                return Some("esp8266".into());
            }
            let id = u16::from_le_bytes([header[12], header[13]]);
            if let Some(board) = crate::boards::all().iter().find(|board| {
                board.protocol == Protocol::Esp
                    && board
                        .mcu
                        .parse::<espflash::target::Chip>()
                        .is_ok_and(|chip| {
                            chip.id() == id && (offset == 0 || chip.boot_address() == offset as u32)
                        })
            }) {
                return Some(board.mcu.clone());
            }
        }
    }
    None
}

/// Hints narrow profiles; they never replace the target's active identity check.
pub(crate) fn controller_hint(source: &Source) -> Result<Option<String>> {
    if let Source::Backup(backup) = source {
        return Ok(Some(backup.manifest.mcu.clone()));
    }
    let Source::File { path, .. } = source else {
        return Ok(None);
    };
    let bytes = read(path)?;
    if backup::is_container(path) || bytes.starts_with(backup::MAGIC) {
        return Ok(Some(backup::from_bytes(path, bytes, None)?.manifest.mcu));
    }
    if format(&bytes).as_deref() == Some("uf2") {
        return Ok(bytes
            .get(28..32)
            .and_then(|value| value.try_into().ok())
            .map(u32::from_le_bytes)
            .and_then(|family| match family {
                0xe48b_ff56 => Some("rp2040"),
                0xe48b_ff59..=0xe48b_ff5b => Some("rp2350"),
                0x68ed_2b88 => Some("samd21g18a"),
                0x5511_4460 => Some("samd51j19a"),
                0xada5_2840 => Some("nrf52840"),
                _ => None,
            })
            .map(str::to_owned));
    }
    if format(&bytes).as_deref() == Some("json") {
        let manifest: serde_json::Value = serde_json::from_slice(&bytes)?;
        return Ok(manifest["extra_esptool_args"]["chip"]
            .as_str()
            .map(str::to_owned));
    }
    // ESP32-family boot image headers contain the exact chip ID at bytes 12..14.
    for offset in [0, 0x1000, 0x2000] {
        if let Some(header) = bytes
            .get(offset..offset + 24)
            .filter(|header| header[0] == 0xe9 && (1..=16).contains(&header[1]))
        {
            let id = u16::from_le_bytes([header[12], header[13]]);
            let mcu = match id {
                0 => "esp32",
                2 => "esp32s2",
                5 => "esp32c3",
                9 => "esp32s3",
                12 => "esp32c6",
                16 => "esp32h2",
                18 => "esp32p4",
                23 => "esp32c5",
                _ => continue,
            };
            // ESP8266 has a different eight-byte header. Its checked image parser
            // takes precedence, avoiding an accidental ID in its segment data.
            if crate::flash::esp8266::validate_boot_image(&bytes[offset..]).is_ok() {
                return Ok(Some("esp8266".into()));
            }
            return Ok(Some(mcu.into()));
        }
    }
    Ok(None)
}

fn binary_offset(bytes: &[u8], board: &Board) -> Option<u32> {
    board.offset.or_else(|| {
        // A merged flash image carries a partition table at its physical offset.
        // An application alone has no reliable universal load address.
        (board.protocol == Protocol::Esp && bytes.get(0x8000..0x8002) == Some(&[0xaa, 0x50]))
            .then_some(0)
    })
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|part| part.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Reject missing or unusable inputs before discovery can reset a controller.
pub(crate) fn check_inputs(source: &Source) -> Result<()> {
    match source {
        Source::File { path, .. } => check_file(path),
        Source::Segments(paths) => paths.iter().try_for_each(|(_, path)| check_file(path)),
        Source::Backup(_) => Ok(()),
    }
}

fn check_file(path: &Path) -> Result<()> {
    let metadata =
        std::fs::metadata(path).with_context(|| format!("Could not access {}", path.display()))?;
    ensure!(metadata.is_file(), "Firmware input must be a regular file.");
    ensure!(metadata.len() != 0, "{} is empty.", path.display());
    ensure!(
        metadata.len() <= MAX_FILE_BYTES,
        "{} exceeds 128 MiB.",
        path.display()
    );
    Ok(())
}

fn read(path: &Path) -> Result<Vec<u8>> {
    check_file(path)?;
    let mut bytes = Vec::new();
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

pub(crate) fn intel_hex(bytes: &[u8]) -> Result<Vec<Segment>> {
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
    if board.elf_machine == Some(40)
        && let Some(section) = elf_file.section_by_name(".ARM.attributes")
    {
        validate_arm_attributes(section.data()?, &board.mcu)?;
    }
    let header = elf_file.elf_header();
    if board.mcu == "rp2040" || board.mcu == "sam3x8e" || board.mcu.starts_with("stm32f103") {
        ensure!(
            header.e_flags(elf_file.endian()).0 & elf::EF_ARM_ABI_FLOAT_HARD == 0,
            "ELF hard-float ABI is incompatible with {}",
            board.mcu
        );
    }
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
            matches_family(board, family),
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
                "UF2 blocks require a 256-byte aligned flash page."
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
    fn content_signatures_override_misleading_extensions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("renamed.bin");
        std::fs::write(&path, b":0400000001020304F2\n:00000001FF\n")?;
        let image = load(
            &Source::File { path, offset: None },
            crate::boards::get("arduino-uno-r3")?,
            Protocol::Stk500v1,
        )?;
        assert_eq!(image.segments[0].data, [1, 2, 3, 4]);
        assert_eq!(format(b"\x7fELFstuff").as_deref(), Some("elf"));
        assert_eq!(format(b"random raw binary"), None);
        Ok(())
    }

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

fn validate_arm_attributes(bytes: &[u8], mcu: &str) -> Result<()> {
    use object::read::elf::AttributesSection;
    let attributes = AttributesSection::<elf::FileHeader32<object::LittleEndian>>::new(
        object::LittleEndian,
        bytes,
    )?;
    let mut architecture = None;
    let mut profile = None;
    let mut fp = 0;
    for subsection in attributes.subsections()? {
        let subsection = subsection?;
        if subsection.vendor() != b"aeabi" {
            continue;
        }
        for file in subsection.subsubsections() {
            let file = file?;
            if file.tag() != elf::Tag_File {
                continue;
            }
            let mut reader = file.attributes();
            while let Some(tag) = reader.read_tag()? {
                if tag == 4 || tag == 5 || (tag >= 32 && tag % 2 == 1) {
                    reader.read_string()?;
                    continue;
                }
                let value = reader.read_integer()?;
                if tag == 32 {
                    reader.read_string()?;
                }
                match tag {
                    6 => architecture = Some(value),
                    7 => profile = Some(value),
                    10 => fp = value,
                    _ => {}
                }
            }
        }
    }
    if let Some(profile) = profile {
        ensure!(
            profile == 0 || profile == u64::from(b'M'),
            "ELF requires a non-M-profile ARM core"
        );
    }
    if let Some(arch) = architecture {
        let compatible = if mcu == "rp2040" || mcu == "samd21g18a" || mcu.starts_with("stm32g0") {
            matches!(arch, 0..=6 | 11 | 12)
        } else if mcu == "sam3x8e" || mcu.starts_with("stm32f103") {
            matches!(arch, 0..=6 | 10 | 11 | 12)
        } else if mcu == "rp2350" {
            matches!(arch, 0..=6 | 10 | 11 | 12 | 13 | 16 | 17)
        } else {
            matches!(arch, 0..=6 | 10 | 11 | 12 | 13)
        };
        ensure!(
            compatible,
            "ELF ARM instruction set is incompatible with {mcu}"
        );
    }
    if matches!(mcu, "rp2040" | "sam3x8e" | "samd21g18a")
        || mcu.starts_with("stm32f103")
        || mcu.starts_with("stm32g0")
    {
        ensure!(
            fp == 0,
            "ELF requires floating-point instructions unavailable on {mcu}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod arm_tests {
    use super::*;
    fn attributes(values: &[u8]) -> Vec<u8> {
        let mut file = vec![1];
        file.extend_from_slice(&((values.len() + 5) as u32).to_le_bytes());
        file.extend_from_slice(values);
        let mut bytes = vec![b'A'];
        bytes.extend_from_slice(&((4 + 6 + file.len()) as u32).to_le_bytes());
        bytes.extend_from_slice(b"aeabi\0");
        bytes.extend_from_slice(&file);
        bytes
    }
    #[test]
    fn wrong_arm_core_and_fpu_are_rejected() {
        let m4f = attributes(&[6, 13, 7, b'M', 10, 6]);
        assert!(validate_arm_attributes(&m4f, "stm32f411ce").is_ok());
        assert!(validate_arm_attributes(&m4f, "stm32f103c8").is_err());
        assert!(validate_arm_attributes(&m4f, "sam3x8e").is_err());
        assert!(validate_arm_attributes(&attributes(&[6, 10, 7, b'A']), "stm32f411ce").is_err());
        assert!(validate_arm_attributes(&[b'A', 0, 0, 0, 0], "stm32f103c8").is_err());
    }
}

fn validate_esp_headers(segments: &[Segment], chip: espflash::target::Chip) -> Result<()> {
    for segment in segments {
        let boot = chip.boot_address();
        for address in [segment.address, boot] {
            let Some(offset) = address.checked_sub(segment.address).map(|v| v as usize) else {
                continue;
            };
            let Some(header) = segment.data.get(offset..) else {
                continue;
            };
            if header.first() != Some(&0xe9) {
                continue;
            }
            ensure!(header.len() >= 24, "Truncated ESP image header");
            ensure!(
                header[1] > 0 && header[1] <= 16,
                "Invalid ESP image segment count"
            );
            let id = u16::from_le_bytes([header[12], header[13]]);
            ensure!(
                id == chip.id(),
                "ESP image chip ID {id} does not match {chip}"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod esp_header_tests {
    use super::*;

    #[test]
    fn segment_headers_must_agree_and_an_embedded_marker_is_not_a_chip_id() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (boot, app) = (dir.path().join("boot.bin"), dir.path().join("app.bin"));
        let mut header = [0; 24];
        header[..2].copy_from_slice(&[0xe9, 1]);
        std::fs::write(&boot, header)?;
        std::fs::write(&app, header)?;
        let source = Source::Segments(vec![(0x1000, boot), (0x10000, app.clone())]);
        assert_eq!(
            ImageHint::read(&source)?.offline_profile().unwrap().id,
            "esp32"
        );
        header[12..14].copy_from_slice(&espflash::target::Chip::Esp32c3.id().to_le_bytes());
        std::fs::write(app, header)?;
        assert!(ImageHint::read(&source).is_err());
        let mut unrelated = vec![0; 0x1000];
        unrelated.extend(header);
        assert!(esp_image_mcu(&unrelated).is_none());
        Ok(())
    }
    #[test]
    fn all_esp32_profiles_use_the_same_chip_ids_for_detection_and_validation() -> Result<()> {
        let mut header = [0; 24];
        header[0] = 0xe9;
        header[1] = 1;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("app.bin");
        for board in crate::boards::all()
            .iter()
            .filter(|b| b.mcu.starts_with("esp32"))
        {
            let chip = board.mcu.parse::<espflash::target::Chip>()?;
            header[12..14].copy_from_slice(&chip.id().to_le_bytes());
            std::fs::write(&path, header)?;
            let source = Source::File {
                path: path.clone(),
                offset: None,
            };
            assert_eq!(
                ImageHint::read(&source)?.controller(),
                Some(board.mcu.as_str())
            );
        }
        Ok(())
    }

    #[test]
    fn merged_and_application_images_must_match_the_selected_esp_chip() {
        let mut header = vec![0; 24];
        header[0] = 0xe9;
        header[1] = 1;
        header[12] = 9;
        let application = Segment {
            address: 0x10000,
            data: header.clone(),
        };
        assert!(
            validate_esp_headers(
                std::slice::from_ref(&application),
                espflash::target::Chip::Esp32s3
            )
            .is_ok()
        );
        assert!(validate_esp_headers(&[application], espflash::target::Chip::Esp32c3).is_err());
        let mut merged = vec![0xff; 0x1000];
        merged.extend(header);
        assert!(
            validate_esp_headers(
                &[Segment {
                    address: 0,
                    data: merged
                }],
                espflash::target::Chip::Esp32
            )
            .is_err()
        );
        assert!(
            validate_esp_headers(
                &[Segment {
                    address: 0x10000,
                    data: vec![0xe9]
                }],
                espflash::target::Chip::Esp32
            )
            .is_err()
        );
    }
}
