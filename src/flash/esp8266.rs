//! ESP8266 ROM transport using espflash framing and Espressif's pinned RAM stub.
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use espflash::{
    command::Command,
    connection::{Connection, ResetBeforeOperation},
    flasher::{SpiAttachParams, SpiSetParams},
};
use md5::{Digest, Md5};
use serde::Deserialize;

use super::mcu_info::{Report, hex};
use super::{Erase, Job, Prepared, Stage, Verification};
use crate::{boards::Board, devices::Device, firmware::Segment};

const STUB: &[u8] = include_bytes!("../../resources/esp8266/esp8266.json");
const STUB_SHA256: &str = "107d561df88f60efae8d4ebf404e8adc68aa4d289f1d8532608c4452740085d3";
const ROM_MAGIC: u32 = 0xfff0_c101;
const DETECT_REGISTER: u32 = 0x4000_1000;

#[derive(Deserialize)]
struct Stub<'a> {
    entry: u32,
    text: &'a str,
    text_start: u32,
    data: &'a str,
    data_start: u32,
}

pub(crate) fn validate_boot_image(image: &[u8]) -> Result<()> {
    let Some(header) = image.get(..8) else {
        bail!("Truncated ESP8266 boot image");
    };
    ensure!(
        header[0] == 0xe9 && (1..=16).contains(&header[1]),
        "Offset zero requires an ESP8266 E9 boot image"
    );
    ensure!(
        header[2] <= 3
            && matches!(header[3] >> 4, 0..=6 | 8 | 9)
            && matches!(header[3] & 15, 0..=2 | 15),
        "Invalid ESP8266 flash settings"
    );
    let entry = word(&header[4..8]);
    ensure!(
        (0x4010_0000..0x4030_0000).contains(&entry),
        "Invalid ESP8266 entry point"
    );

    let mut offset = 8;
    let mut checksum = 0xef;
    for _ in 0..header[1] {
        let segment = image
            .get(offset..offset + 8)
            .context("Truncated ESP8266 segment header")?;
        let address = word(&segment[..4]);
        let length = word(&segment[4..]);
        let end = address
            .checked_add(length)
            .context("ESP8266 segment address overflow")?;
        ensure!(
            [
                (0x3ffe_8000, 0x4000_0000),
                (0x4010_0000, 0x4011_0000),
                (0x4020_0000, 0x4030_0000)
            ]
            .iter()
            .any(|&(first, last)| address >= first && end <= last),
            "Invalid ESP8266 segment address"
        );
        offset += 8;
        let end = offset
            .checked_add(length as usize)
            .context("ESP8266 segment length overflow")?;
        let data = image
            .get(offset..end)
            .context("Truncated ESP8266 segment data")?;
        checksum = data.iter().fold(checksum, |value, byte| value ^ byte);
        offset = end;
    }
    ensure!(
        image.get(offset | 15) == Some(&checksum),
        "ESP8266 boot image checksum mismatch"
    );
    Ok(())
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("a four-byte word"))
}

pub(super) fn identify(connection: &mut Connection) -> Result<bool> {
    Ok(connection.read_reg(DETECT_REGISTER)? == ROM_MAGIC)
}

fn load_stub(connection: &mut Connection, job: &Job<'_>) -> Result<()> {
    ensure!(
        crate::checksum::sha256(STUB) == STUB_SHA256,
        "Embedded ESP8266 stub checksum mismatch"
    );
    let stub: Stub<'_> = serde_json::from_slice(STUB)?;
    let block_size = 0x1800usize;
    for (address, data) in [(stub.text_start, stub.text), (stub.data_start, stub.data)] {
        let decoded = STANDARD.decode(data)?;
        send(
            connection,
            Command::MemBegin {
                size: decoded.len().try_into()?,
                blocks: decoded.len().div_ceil(block_size).try_into()?,
                block_size: block_size.try_into()?,
                offset: address,
                supports_encryption: false,
            },
            decoded.len() as u32,
        )?;
        for (index, chunk) in decoded.chunks(block_size).enumerate() {
            job.check()?;
            send(
                connection,
                Command::MemData {
                    data: chunk,
                    pad_to: chunk.len(),
                    pad_byte: 0,
                    sequence: index.try_into()?,
                },
                chunk.len() as u32,
            )?;
        }
    }
    send(
        connection,
        Command::MemEnd {
            no_entry: false,
            entry: stub.entry,
        },
        0,
    )?;
    let greeting: Vec<u8> = connection
        .read_flash_response()?
        .context("ESP8266 stub did not answer")?
        .value
        .try_into()?;
    ensure!(greeting == b"OHAI", "Unexpected ESP8266 stub greeting");
    Ok(())
}

fn send(connection: &mut Connection, command: Command<'_>, size: u32) -> Result<()> {
    connection.with_timeout(command.timeout_for_size(size), |connection| {
        connection.command(command)
    })?;
    Ok(())
}

fn flash_capacity(connection: &mut Connection) -> Result<u32> {
    jedec_capacity(jedec_id(connection)?)
}

fn jedec_id(connection: &mut Connection) -> Result<u32> {
    const BASE: u32 = 0x6000_0200;
    super::esp::read_jedec(
        connection,
        BASE,
        BASE + 0x40,
        [
            (BASE + 0x1c, (1 << 31) | (1 << 28)),
            (BASE + 0x20, 23 << 8),
            (BASE + 0x24, (7 << 28) | 0x9f),
            (BASE + 0x40, 0),
        ],
    )
}

pub(super) fn mcu_info(
    connection: &mut Connection,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    report.add("controller", "rom_response", "esp8266");
    report.check_controller("esp8266");
    job.check()?;
    let factory_info = (|| -> Result<_> {
        let low = connection.read_reg(0x3ff0_0050)?;
        let high = connection.read_reg(0x3ff0_0054)?;
        let package = connection.read_reg(0x3ff0_0058);
        let oui = connection.read_reg(0x3ff0_005c);
        Ok((low, high, package, oui))
    })();
    if let Ok((low, high, package, oui)) = factory_info {
        report.add(
            "device_id",
            "factory_efuse",
            format!("0x{:08x}", (low >> 24) | ((high & 0xff_ffff) << 8)),
        );
        report.read(
            "package",
            "factory_efuse",
            package
                .map(|word| {
                    if low & (1 << 4) != 0 || word & (1 << 16) != 0 {
                        "ESP8285"
                    } else {
                        "ESP8266EX"
                    }
                })
                .map_err(Into::into),
        );
        report.read(
            "factory_mac",
            "factory_efuse",
            oui.map_err(anyhow::Error::from).and_then(|oui| {
                let [_, a, b, c] = oui.to_be_bytes();
                let prefix = if oui != 0 {
                    [a, b, c]
                } else {
                    match (high >> 16) & 0xff {
                        0 => [0x18, 0xfe, 0x34],
                        1 => [0xac, 0xd0, 0x74],
                        _ => bail!("Unknown ESP8266 MAC prefix"),
                    }
                };
                let mac = [
                    prefix[0],
                    prefix[1],
                    prefix[2],
                    (high >> 8) as u8,
                    high as u8,
                    (low >> 24) as u8,
                ];
                Ok(mac
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(":"))
            }),
        );
    } else if let Err(error) = factory_info {
        for key in ["device_id", "package", "factory_mac"] {
            report.missing(key, format!("{error:#}"));
        }
    }
    job.check()?;
    report.read(
        "crystal_frequency",
        "chip_register",
        (|| -> Result<_> {
            let divisor = connection.read_reg(0x6000_0014)? & 0xf_ffff;
            let estimate = u64::from(connection.baud()?) * u64::from(divisor) / 2_000_000;
            ensure!(
                (20..=46).contains(&estimate),
                "Invalid ESP8266 crystal estimate"
            );
            Ok(if estimate > 33 { "40 MHz" } else { "26 MHz" })
        })(),
    );
    report.missing("revision", "ESP8266 ROM does not report a silicon revision");
    report.missing(
        "security_status",
        "ESP8266 ROM has no security status command",
    );
    job.check()?;
    let id = jedec_id(connection).or_else(|_| {
        job.check()?;
        load_stub(connection, job)?;
        report.set_mode("ESP8266 RAM loader");
        send(
            connection,
            Command::SpiAttachStub {
                spi_params: SpiAttachParams::default(),
            },
            0,
        )?;
        jedec_id(connection)
    });
    match id {
        Ok(id) => {
            report.add(
                "flash_jedec_id",
                "external_flash",
                hex(&id.to_le_bytes()[..3]),
            );
            report.read("flash_capacity_bytes", "external_flash", jedec_capacity(id));
        }
        Err(error) => {
            for key in ["flash_jedec_id", "flash_capacity_bytes"] {
                report.missing(key, format!("{error:#}"));
            }
        }
    }
    Ok(())
}

fn jedec_capacity(jedec: u32) -> Result<u32> {
    let manufacturer = jedec as u8;
    let exponent = (jedec >> 16) as u8;
    ensure!(
        !matches!(manufacturer, 0 | 255) && (18..=24).contains(&exponent),
        "Unrecognized ESP8266 JEDEC ID {jedec:06x}; flash capacity is unknown"
    );
    Ok(1 << exponent)
}

fn read_flash(
    connection: &mut Connection,
    address: u32,
    length: u32,
    job: &Job<'_>,
) -> Result<Vec<u8>> {
    read_packets(connection, address, length, |_| job.check())
}

fn read_packets(
    connection: &mut Connection,
    address: u32,
    length: u32,
    mut before_packet: impl FnMut(usize) -> Result<()>,
) -> Result<Vec<u8>> {
    let block_size = 1024;
    send(
        connection,
        Command::ReadFlash {
            offset: address,
            size: length,
            block_size,
            max_in_flight: 1,
        },
        length,
    )?;
    let mut data = Vec::with_capacity(length as usize);
    while data.len() < length as usize {
        before_packet(data.len())?;
        let packet: Vec<u8> = connection
            .read_flash_response()?
            .context("Missing ESP8266 flash data")?
            .value
            .try_into()?;
        ensure!(
            packet.len() == (length as usize - data.len()).min(block_size as usize),
            "Incomplete ESP8266 flash readback"
        );
        data.extend_from_slice(&packet);
        connection.write_raw(data.len().try_into()?)?;
    }
    let digest: Vec<u8> = connection
        .read_flash_response()?
        .context("Missing ESP8266 flash checksum")?
        .value
        .try_into()?;
    ensure!(
        digest == Md5::digest(&data)[..],
        super::recovery::ChecksumMismatch
    );
    Ok(data)
}

fn write_flash(
    connection: &mut Connection,
    segment: &Segment,
    job: &mut Job<'_>,
    offset: usize,
    total: usize,
) -> Result<()> {
    let block_size = 1024usize;
    let size = segment.data.len().try_into()?;
    job.mutate()?;
    send(
        connection,
        Command::FlashBegin {
            size,
            blocks: segment.data.len().div_ceil(block_size).try_into()?,
            block_size: block_size.try_into()?,
            offset: segment.address,
            supports_encryption: true,
        },
        size,
    )?;
    let mut written = offset;
    for (index, chunk) in segment.data.chunks(block_size).enumerate() {
        job.check()?;
        send(
            connection,
            Command::FlashData {
                data: chunk,
                pad_to: chunk.len(),
                pad_byte: 0xff,
                sequence: index.try_into()?,
            },
            chunk.len() as u32,
        )?;
        written += chunk.len();
        job.emit(
            Stage::Writing,
            "Writing ESP8266 flash",
            Some(written as f64 / total as f64),
        );
    }
    send(connection, Command::FlashEnd { reboot: false }, 0)
}

fn factory_identity(connection: &mut Connection) -> Result<[u32; 2]> {
    Ok([
        connection.read_reg(0x3ff0_0050)?,
        connection.read_reg(0x3ff0_0054)?,
    ])
}

fn connect_stub(
    board: &Board,
    target: &Device,
    wait: Option<Duration>,
    job: &mut Job<'_>,
) -> Result<(Connection, u32)> {
    let deadline = Instant::now() + wait.unwrap_or(Duration::from_secs(15));
    let mut before = ResetBeforeOperation::DefaultReset;
    let mut connection = loop {
        job.check()?;
        let mut connection = super::esp::connect(target, before)?;
        match connection.begin() {
            Ok(()) => break connection,
            Err(error) if Instant::now() >= deadline => {
                return Err(error).context(crate::diagnostics::Remedy::boot(&board.instructions));
            }
            Err(_) => {
                before = ResetBeforeOperation::NoReset;
                job.emit(Stage::WaitingForBootloader, &board.instructions, None);
                job.wait()?;
            }
        }
    };
    ensure!(
        identify(&mut connection)?,
        crate::diagnostics::Remedy::new(
            "chip_mismatch",
            "ROM signature does not match ESP8266. Check the selected board profile."
        )
    );
    job.evidence.chip_identity = Some("ESP8266 family (ROM signature)".into());
    load_stub(&mut connection, job)?;
    send(
        &mut connection,
        Command::SpiAttachStub {
            spi_params: SpiAttachParams::default(),
        },
        0,
    )?;
    let capacity = flash_capacity(&mut connection)?;
    let mut identity = factory_identity(&mut connection)?
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<_>>();
    identity.extend(capacity.to_le_bytes());
    job.confirm_identity("esp8266-identity", &identity)?;
    job.evidence.physical_flash_capacity = Some(capacity);
    send(
        &mut connection,
        Command::SpiSetParams {
            spi_params: SpiSetParams::default(capacity),
        },
        0,
    )?;
    Ok((connection, capacity))
}

pub(super) fn extract(
    board: &Board,
    target: &Device,
    baud: Option<u32>,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    let (connection, capacity) = connect_stub(board, target, Some(Duration::from_secs(30)), job)?;
    let mut connection = select_baud(board, target, connection, capacity, baud, job)?;
    ensure!(
        capacity <= board.flash_end,
        "Detected ESP8266 flash exceeds the profile's supported range"
    );
    let data = super::extract::read_range(
        board.flash_start..capacity,
        65536,
        job,
        |address, data, job| {
            data.copy_from_slice(&read_flash(
                &mut connection,
                address,
                data.len() as u32,
                job,
            )?);
            Ok(())
        },
    )?;
    job.evidence.bytes_verified = data.len() as u64;
    job.evidence.verification_method = Some("esp8266-readback-md5".into());
    Ok(data)
}

fn select_baud(
    board: &Board,
    target: &Device,
    connection: Connection,
    capacity: u32,
    requested: Option<u32>,
    job: &mut Job<'_>,
) -> Result<Connection> {
    let mut connection = Some(connection);
    let identity = factory_identity(connection.as_mut().unwrap())?;
    let candidates = super::baud::candidates(
        requested,
        job.evidence.recovery_attempts,
        job.evidence
            .transfer
            .as_ref()
            .and_then(|transfer| transfer.selected_baud),
    );
    let mut last_error = None;
    for (index, rate) in candidates.into_iter().enumerate() {
        job.check()?;
        if index > 0 {
            drop(connection.take());
            target.revalidate(&crate::devices::scan()?)?;
            let (mut next, detected_capacity) =
                connect_stub(board, target, Some(Duration::from_secs(5)), job)?;
            ensure!(
                detected_capacity == capacity && factory_identity(&mut next)? == identity,
                crate::diagnostics::Remedy::new(
                    "chip_mismatch",
                    "The MCU changed during speed negotiation"
                )
            );
            connection = Some(next);
        }
        job.emit(
            Stage::Connecting,
            format!("Testing ESP8266 transfer at {rate} baud"),
            None,
        );
        let current = connection.as_mut().unwrap();
        let attempt = (|| -> Result<()> {
            if rate != 115200 {
                send(
                    current,
                    Command::ChangeBaudrate {
                        new_baud: rate,
                        prior_baud: 115200,
                    },
                    0,
                )?;
                current.set_baud(rate)?;
                std::thread::sleep(Duration::from_millis(50));
                current.flush()?;
            }
            // Fixed rates remain fixed; auto must qualify an actual checked transfer.
            if requested.is_none() {
                read_flash(current, 0, capacity.min(super::baud::PROBE_BYTES), job)?;
            }
            Ok(())
        })();
        match attempt {
            Ok(()) => {
                job.evidence.transfer = Some(super::TransferInfo {
                    mode: if requested.is_some() { "fixed" } else { "auto" },
                    requested_baud: requested,
                    selected_baud: Some(rate),
                });
                return Ok(connection.take().unwrap());
            }
            Err(error) => {
                job.check()?;
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("No usable ESP8266 baud rate")))
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let (connection, capacity) = connect_stub(plan.board, target, plan.settings.wait, job)?;
    let mut connection = select_baud(
        plan.board,
        target,
        connection,
        capacity,
        plan.settings.baud,
        job,
    )?;
    if plan.erase_only.is_some() {
        super::esp::full_flash_bounds(plan.board, capacity)?;
        job.mutate()?;
        job.emit(Stage::Erasing, "Erasing the full ESP8266 flash", None);
        send(&mut connection, Command::EraseFlash, capacity)?;
        for address in (0..capacity).step_by(65536) {
            let size = (capacity - address).min(65536);
            job.emit(
                Stage::Verifying,
                "Verifying blank ESP8266 flash",
                Some(f64::from(address) / f64::from(capacity)),
            );
            super::erase::verify_blank(address, &read_flash(&mut connection, address, size, job)?)?;
            job.evidence.bytes_verified += u64::from(size);
        }
        job.evidence.verification_method = Some("blank-readback".into());
        return Ok(Verification::Verified);
    }

    let sectors = if plan.settings.erase == Erase::Chip {
        super::esp::full_flash_bounds(plan.board, capacity)?;
        plan.board.controller().physical_sectors(capacity)?
    } else {
        plan.board
            .controller()
            .touched_sectors(&plan.firmware.segments, 0, capacity)?
    };
    let desired = if let Some(desired) = job.prepared("esp8266") {
        desired
    } else {
        let touched =
            plan.board
                .controller()
                .touched_sectors(&plan.firmware.segments, 0, capacity)?;
        let mut desired = Vec::with_capacity(touched.len());
        let total = super::progress::sector_bytes(&touched);
        let mut read = 0;
        job.preserving(read, total);
        for (_, range) in touched {
            let length = range.end - range.start;
            let original = if plan.settings.erase == Erase::Chip
                || crate::controllers::covers(&plan.firmware.segments, &range)?
            {
                vec![0xff; length as usize]
            } else {
                read_flash(&mut connection, range.start, length, job)?
            };
            desired.push(crate::controllers::preserve_sector(
                range.start,
                original,
                &plan.firmware.segments,
            )?);
            read += u64::from(length);
            job.preserving(read, total);
        }
        let desired = crate::controllers::coalesce(desired, 65536)?;
        job.remember("esp8266", &desired);
        desired
    };
    let already_written = job.evidence.recovery_attempts > 0
        && (plan.settings.erase != Erase::Chip
            || crate::controllers::covers(
                &desired,
                &crate::firmware::Range {
                    start: 0,
                    end: capacity,
                },
            )?)
        && desired
            .iter()
            .try_fold(true, |matches, segment| -> Result<bool> {
                Ok(matches
                    && read_flash(
                        &mut connection,
                        segment.address,
                        segment.data.len() as u32,
                        job,
                    )? == segment.data)
            })?;
    if plan.settings.erase == Erase::Chip && !already_written {
        ensure!(
            sectors
                .last()
                .is_some_and(|(_, range)| range.end == capacity),
            "Invalid ESP8266 erase range"
        );
        job.mutate()?;
        job.emit(Stage::Erasing, "Erasing the full ESP8266 flash", None);
        send(&mut connection, Command::EraseFlash, capacity)?;
    }
    let total: usize = desired.iter().map(|s| s.data.len()).sum();
    let mut written = 0;
    for segment in &desired {
        if already_written {
            break;
        }
        write_flash(&mut connection, segment, job, written, total)?;
        written += segment.data.len();
    }
    for segment in desired {
        let size = segment.data.len().try_into()?;
        let actual = read_packets(&mut connection, segment.address, size, |received| {
            job.check()?;
            let done = job.evidence.bytes_verified + received as u64;
            job.emit(
                Stage::Verifying,
                "Verifying ESP8266 flash",
                Some(done as f64 / total as f64),
            );
            Ok(())
        })?;
        ensure!(
            actual == segment.data,
            "ESP8266 flash verification failed at 0x{:08x}",
            segment.address
        );
        job.evidence.bytes_verified += u64::from(size);
        job.emit(
            Stage::Verifying,
            "Verifying ESP8266 flash",
            Some(job.evidence.bytes_verified as f64 / total as f64),
        );
    }
    job.evidence.verification_method = Some("esp8266-readback".into());
    job.check()?;
    job.emit(Stage::Restarting, "Starting ESP8266 application", None);
    connection.reset()?;
    job.evidence.restart_requested = true;
    Ok(Verification::Verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_boot_header_segments_and_checksum() {
        let image = [
            0xe9, 1, 2, 0x40, 0, 0, 0x10, 0x40, 0, 0, 0x10, 0x40, 3, 0, 0, 0, 1, 2, 3, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0xef,
        ];
        assert!(validate_boot_image(&image).is_ok());
        assert!(validate_boot_image(&image[..31]).is_err());
        let mut changed = image;
        changed[16] ^= 0x80;
        assert!(validate_boot_image(&changed).is_err());
    }

    #[test]
    fn unknown_flash_ids_have_no_default_capacity() {
        assert_eq!(jedec_capacity(0x0016_40ef).unwrap(), 4 * 1024 * 1024);
        assert!(jedec_capacity(0x00ff_ffff).is_err());
        assert!(jedec_capacity(0x0019_40ef).is_err());
    }
}
