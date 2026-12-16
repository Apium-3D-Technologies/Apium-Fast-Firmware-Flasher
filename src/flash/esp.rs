use std::{
    io::Read,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use espflash::{
    command::{Command, CommandType},
    connection::{Connection, Port, ResetAfterOperation, ResetBeforeOperation},
    flasher::{FlashSize, Flasher, SpiAttachParams},
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use serialport::UsbPortInfo;

use super::mcu_info::Report;
use super::{Erase, Job, Prepared, Stage, Verification};
use crate::{boards::Board, devices::Device};

fn connect_base(
    board: &Board,
    target: &Device,
    chip: Chip,
    baud: Option<u32>,
    wait: Option<Duration>,
    job: &mut Job<'_>,
) -> Result<Flasher> {
    let deadline = wait.map(|duration| Instant::now() + duration);
    let mut reset = ResetBeforeOperation::DefaultReset;
    loop {
        job.check()?;
        let connection = connect(target, reset)?;
        match Flasher::connect(connection, true, true, false, Some(chip), baud) {
            Ok(flasher) => return Ok(flasher),
            Err(error) => {
                if matches!(error, espflash::Error::ChipMismatch(..)) {
                    return Err(error.into());
                }
                if deadline.is_none_or(|end| Instant::now() >= end) {
                    return Err(error)
                        .context(crate::diagnostics::Remedy::boot(&board.instructions));
                }
                job.emit(Stage::WaitingForBootloader, &board.instructions, None);
                reset = ResetBeforeOperation::NoReset;
                job.wait()?;
            }
        }
    }
}

pub(super) fn full_flash_bounds(board: &Board, capacity: u32) -> Result<()> {
    ensure!(
        capacity > 0 && capacity <= board.controller().flash_size,
        "Invalid detected ESP flash capacity"
    );
    ensure!(
        board.flash_start == 0 && board.flash_end >= capacity,
        "Full erase would affect protected board regions"
    );
    Ok(())
}

fn connect_flasher(
    board: &Board,
    target: &Device,
    chip: Chip,
    requested: Option<u32>,
    wait: Option<Duration>,
    job: &mut Job<'_>,
) -> Result<Flasher> {
    let mut flasher = Some(connect_base(board, target, chip, None, wait, job)?);
    if !flasher.as_ref().unwrap().secure_download_mode() {
        let current = flasher.as_mut().unwrap();
        let mut identity = chip.mac_address(current.connection())?.into_bytes();
        let capacity = flash_size(current.connection(), chip)?.size();
        identity.extend(capacity.to_le_bytes());
        job.confirm_identity("esp-identity", &identity)?;
        job.evidence.physical_flash_capacity = Some(capacity);
    }
    if super::baud::native_usb(target) {
        job.evidence.transfer = Some(super::TransferInfo {
            mode: "usb",
            requested_baud: requested,
            selected_baud: None,
        });
        return Ok(flasher.take().unwrap());
    }
    if flasher.as_ref().unwrap().secure_download_mode() {
        return Ok(flasher.take().unwrap());
    }
    let identity = chip.mac_address(flasher.as_mut().unwrap().connection())?;
    let candidates = super::baud::candidates(
        requested,
        job.evidence.recovery_attempts,
        job.evidence
            .transfer
            .as_ref()
            .and_then(|transfer| transfer.selected_baud),
    );
    let directory = tempfile::tempdir()?;
    let mut last_error = None;
    for (index, rate) in candidates.into_iter().enumerate() {
        job.check()?;
        if index > 0 {
            drop(flasher.take());
            target.revalidate(&crate::devices::scan()?)?;
            let mut next =
                connect_base(board, target, chip, None, Some(Duration::from_secs(5)), job)?;
            ensure!(
                chip.mac_address(next.connection())? == identity,
                crate::diagnostics::Remedy::new(
                    "chip_mismatch",
                    "The MCU changed during speed negotiation"
                )
            );
            flasher = Some(next);
        }
        job.emit(
            Stage::Connecting,
            format!("Testing ESP transfer at {rate} baud"),
            None,
        );
        let current = flasher.as_mut().unwrap();
        let attempt = (|| -> Result<()> {
            if rate != 115200 {
                current.change_baud(rate)?;
            }
            if requested.is_none() {
                current.read_flash(
                    0,
                    super::baud::PROBE_BYTES,
                    4096,
                    1,
                    directory.path().join("probe.bin"),
                )?;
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
                return Ok(flasher.take().unwrap());
            }
            Err(error) => {
                job.check()?;
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("No usable ESP transfer speed")))
}

pub(super) fn extract(
    board: &Board,
    target: &Device,
    baud: Option<u32>,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    if board.mcu == "esp8266" {
        return super::esp8266::extract(board, target, baud, job);
    }
    let chip = board.mcu.parse::<Chip>()?;
    let mut flasher = connect_flasher(
        board,
        target,
        chip,
        baud,
        Some(Duration::from_secs(30)),
        job,
    )?;
    ensure!(
        !flasher.secure_download_mode(),
        crate::diagnostics::Remedy::new(
            "read_protected",
            "ESP secure download mode prevents flash readback."
        )
    );
    let size = flash_size(flasher.connection(), chip)?;
    ensure!(
        size.size() <= board.flash_end,
        "Detected ESP flash exceeds the profile's supported range"
    );
    flasher.set_flash_size(size);
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("chunk.bin");
    let data = super::extract::read_range(
        board.flash_start..size.size(),
        65536,
        job,
        |address, data, _| {
            flasher.read_flash(address, data.len() as u32, 4096, 1, path.clone())?;
            std::fs::File::open(&path)?.read_exact(data)?;
            Ok(())
        },
    )?;
    job.evidence.chip_identity = Some(format!("{chip}, {} bytes detected flash", size.size()));
    job.evidence.bytes_verified = data.len() as u64;
    job.evidence.verification_method = Some("espflash-readback-md5".into());
    Ok(data)
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    if plan.board.mcu == "esp8266" {
        return super::esp8266::run(plan, target, job);
    }
    let chip = plan.board.mcu.parse::<Chip>()?;
    let mut flasher = connect_flasher(
        plan.board,
        target,
        chip,
        plan.settings.baud,
        plan.settings.wait,
        job,
    )?;
    ensure!(
        !flasher.secure_download_mode(),
        crate::diagnostics::Remedy::new(
            "read_protected",
            "ESP secure download mode prevents verified flashing. Use the firmware and provisioning workflow for this device."
        )
    );
    if chip == Chip::Esp32 {
        // ESP32 ROM predates GET_SECURITY_INFO. Read only the public status fields
        // documented in Espressif's esptool targets/esp32.py; never read key blocks.
        let crypt = flasher.connection().read_reg(0x3ff5_a000)?;
        let boot = flasher.connection().read_reg(0x3ff5_a018)?;
        validate_security(u32::from(boot & 0x30 != 0), ((crypt >> 20) & 0x7f) as u8)?;
    } else {
        let info = flasher
            .security_info()
            .context("Cannot determine ESP security state; no erase or write performed")?;
        validate_security(info.flags, info.flash_crypt_cnt)?;
    }
    let flash_size = flash_size(flasher.connection(), chip)?;
    let capacity = flash_size.size();
    ensure!(
        capacity <= plan.board.controller().flash_size,
        "Detected ESP flash exceeds the profile's supported range"
    );
    flasher.set_flash_size(flash_size);
    job.evidence.physical_flash_capacity = Some(capacity);
    job.evidence.chip_identity = Some(format!("{chip}, {capacity} bytes detected flash"));
    if plan.erase_only.is_some() {
        let range = plan.erase_range(Some(capacity))?;
        ensure!(
            range.start == 0 && range.end == capacity,
            "ESP standalone erase requires detected full flash"
        );
        job.mutate()?;
        job.emit(
            Stage::Erasing,
            "Erasing ESP flash including flash bootloader",
            None,
        );
        flasher.erase_flash()?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("blank.bin");
        let mut address = range.start;
        while address < range.end {
            job.check()?;
            let size = (range.end - address).min(64 * 1024);
            flasher.read_flash(address, size, 4096, 1, path.clone())?;
            let data = std::fs::read(&path)?;
            ensure!(data.len() == size as usize, "Incomplete ESP blank readback");
            super::erase::verify_blank(address, &data)?;
            address += size;
            job.evidence.bytes_verified += u64::from(size);
            job.emit(
                Stage::Verifying,
                "Verifying erased ESP flash",
                Some(f64::from(address) / f64::from(capacity)),
            );
        }
        job.evidence.verification_method = Some("blank-readback".into());
        return Ok(Verification::Verified);
    }
    let prepared = if let Some(prepared) = job.prepared("esp") {
        prepared
    } else {
        let mut aligned = Vec::new();
        if plan.settings.erase == Erase::Page {
            let directory = tempfile::tempdir()?;
            let sectors = plan.board.controller().touched_sectors(
                &plan.firmware.segments,
                plan.board.flash_start,
                plan.board.flash_end,
            )?;
            let total = super::progress::sector_bytes(&sectors);
            let mut read = 0;
            job.preserving(read, total);
            for (_, range) in sectors {
                job.check()?;
                ensure!(
                    range.end <= capacity,
                    "Erase exceeds detected flash capacity"
                );
                let path = directory.path().join("sector.bin");
                let bytes = if crate::controllers::covers(&plan.firmware.segments, &range)? {
                    vec![0xff; (range.end - range.start) as usize]
                } else {
                    flasher.read_flash(
                        range.start,
                        range.end - range.start,
                        4096,
                        1,
                        path.clone(),
                    )?;
                    std::fs::read(path)?
                };
                ensure!(
                    bytes.len() == (range.end - range.start) as usize,
                    "Incomplete preservation read"
                );
                let merged = crate::controllers::preserve_sector(
                    range.start,
                    bytes,
                    &plan.firmware.segments,
                )?;
                read += merged.data.len() as u64;
                job.preserving(read, total);
                aligned.push((merged.address, merged.data));
            }
        } else {
            for segment in &plan.firmware.segments {
                let mut bytes = segment.data.clone();
                bytes.resize(bytes.len().next_multiple_of(4), 0xff);
                ensure!(
                    segment.address as usize + bytes.len() <= capacity as usize,
                    "Firmware exceeds detected flash capacity"
                );
                aligned.push((segment.address, bytes));
            }
        }
        let prepared = crate::controllers::coalesce(
            aligned
                .into_iter()
                .map(|(address, data)| crate::firmware::Segment { address, data })
                .collect(),
            65536,
        )?;
        job.remember("esp", &prepared);
        prepared
    };
    let aligned: Vec<_> = prepared.into_iter().map(|s| (s.address, s.data)).collect();

    let segments: Vec<_> = aligned
        .iter()
        .map(|(address, bytes)| Segment::new(*address, bytes))
        .collect();

    let mut already_written = false;
    if job.evidence.recovery_attempts > 0
        && (plan.settings.erase != Erase::Chip
            || crate::controllers::covers(
                &aligned
                    .iter()
                    .map(|(address, data)| crate::firmware::Segment {
                        address: *address,
                        data: data.clone(),
                    })
                    .collect::<Vec<_>>(),
                &crate::firmware::Range {
                    start: 0,
                    end: capacity,
                },
            )?)
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("recovery.bin");
        already_written = true;
        for (address, bytes) in &aligned {
            job.check()?;
            flasher.read_flash(*address, bytes.len().try_into()?, 4096, 1, path.clone())?;
            if std::fs::read(&path)? != *bytes {
                already_written = false;
                break;
            }
        }
    }
    job.mutate()?;
    if plan.settings.erase == Erase::Chip && !already_written {
        full_flash_bounds(plan.board, capacity)?;
        job.emit(Stage::Erasing, "Erasing ESP flash", None);
        flasher.erase_flash()?;
    }
    let mut progress = EspProgress {
        job,
        finished: 0,
        total: aligned.iter().map(|(_, data)| data.len()).sum(),
        length: 0,
        blocks: 1,
    };
    for (segment, (_, data)) in segments.iter().zip(&aligned) {
        if already_written {
            break;
        }
        progress.job.check()?;
        progress.length = data.len();
        flasher.write_bins_to_flash(std::slice::from_ref(segment), &mut progress)?;
    }
    job.check()?;
    job.evidence.bytes_verified = aligned.iter().map(|(_, data)| data.len() as u64).sum();
    job.evidence.verification_method = Some("espflash-checksum".into());
    job.evidence.restart_requested = true;
    flasher.connection().reset()?;
    job.emit(Stage::Restarting, "ESP flash verified and reset", Some(1.0));
    Ok(Verification::Verified)
}

pub(super) fn reset(target: &Device) -> Result<()> {
    connect(target, ResetBeforeOperation::NoReset)?.reset()?;
    Ok(())
}

pub(super) fn boot_only(
    board: &crate::boards::Board,
    target: &Device,
    job: &Job<'_>,
) -> Result<()> {
    job.check()?;
    let mut connection = connect(target, ResetBeforeOperation::DefaultReset)?;
    connection
        .begin()
        .with_context(|| board.instructions.clone())?;
    job.check()?;
    let matches = if board.mcu == "esp8266" {
        super::esp8266::identify(&mut connection)?
    } else {
        connection.detect_chip(false)? == board.mcu.parse::<Chip>()?
    };
    ensure!(
        matches,
        "ESP ROM identity does not match the selected profile"
    );
    Ok(())
}

pub(super) fn connect(target: &Device, before: ResetBeforeOperation) -> Result<Connection> {
    let path = target
        .serial_path()?
        .to_str()
        .context("Unsupported serial port name")?;
    let port = open(path)?;
    Ok(Connection::new(
        port,
        UsbPortInfo {
            vid: target.vid.unwrap_or_default(),
            pid: target.pid.unwrap_or_default(),
            serial_number: target.serial.clone(),
            manufacturer: None,
            product: None,
            location: None,
            interface: None,
        },
        ResetAfterOperation::NoResetNoStub,
        before,
        115200,
    ))
}

pub(super) fn flash_size(connection: &mut Connection, chip: Chip) -> Result<FlashSize> {
    FlashSize::from_detected((jedec_id(connection, chip)? >> 16) as u8)
        .context("ESP flash capacity could not be confirmed")
}

fn jedec_id(connection: &mut Connection, chip: Chip) -> Result<u32> {
    let spi = chip.spi_registers();
    let (length_register, length) = spi
        .miso_length()
        .map_or((spi.usr1(), 23 << 8), |addr| (addr, 23));
    read_jedec(
        connection,
        spi.cmd(),
        spi.w0(),
        [
            (spi.usr(), (1 << 31) | (1 << 28)),
            (length_register, length),
            (spi.usr2(), (7 << 28) | 0x9f),
            (spi.w0(), 0),
        ],
    )
}

pub(super) fn mcu_info(target: &Device, job: &Job<'_>, report: &mut Report) -> Result<()> {
    let mut connection = connect(target, ResetBeforeOperation::DefaultReset)?;
    connection.begin().context("Could not connect to the ESP ROM. Hold BOOT while resetting if automatic entry is unavailable")?;
    job.check()?;
    if super::esp8266::identify(&mut connection).unwrap_or(false) {
        return super::esp8266::mcu_info(&mut connection, job, report);
    }
    let security = connection.security_info(false);
    let chip = security
        .as_ref()
        .ok()
        .and_then(|info| info.chip_id)
        .and_then(|id| u16::try_from(id).ok())
        .and_then(|id| Chip::try_from(id).ok());
    let chip = match chip {
        Some(chip) => Some(chip),
        None => match connection.detect_chip(false) {
            Ok(chip) => Some(chip),
            Err(error) if security.is_ok() => {
                report.missing("controller", format!("{error:#}"));
                None
            }
            Err(error) => return Err(error.into()),
        },
    };
    if let Some(chip) = chip {
        let name = chip.to_string();
        report.check_controller(&name);
        report.add("controller", "rom_response", name);
    }
    let restricted = security
        .as_ref()
        .is_ok_and(|info| info.flags & (1 << 2) != 0);
    match security {
        Ok(info) => {
            report.add("secure_boot", "rom_response", info.flags & 1 != 0);
            report.add(
                "flash_encryption",
                "rom_response",
                info.flash_crypt_cnt.count_ones() % 2 != 0,
            );
            report.add("secure_download_mode", "rom_response", restricted);
            report.add(
                "security_flags",
                "rom_response",
                format!("0x{:08x}", info.flags),
            );
            if let Some(id) = info.chip_id {
                report.add("device_id", "rom_response", id);
            }
            if let Some(eco) = info.eco_version {
                report.add("eco_version", "rom_response", eco);
            }
        }
        Err(_) if chip == Some(Chip::Esp32) => {
            job.check()?;
            report.read(
                "secure_boot",
                "factory_efuse",
                connection
                    .read_reg(0x3ff5_a018)
                    .map(|boot| boot & 0x30 != 0)
                    .map_err(Into::into),
            );
            job.check()?;
            report.read(
                "flash_encryption",
                "factory_efuse",
                connection
                    .read_reg(0x3ff5_a000)
                    .map(|crypt| ((crypt >> 20) & 0x7f).count_ones() % 2 != 0)
                    .map_err(Into::into),
            );
            report.missing(
                "secure_download_mode",
                "The original ESP32 ROM has no secure download status command",
            );
        }
        Err(error) => {
            for key in ["secure_boot", "flash_encryption", "secure_download_mode"] {
                report.missing(key, format!("{error:#}"));
            }
        }
    }
    let supported = chip.filter(|chip| {
        matches!(
            chip,
            Chip::Esp32
                | Chip::Esp32s2
                | Chip::Esp32s3
                | Chip::Esp32c2
                | Chip::Esp32c61
                | Chip::Esp32c3
                | Chip::Esp32c6
                | Chip::Esp32h2
                | Chip::Esp32c5
                | Chip::Esp32p4
        )
    });
    let Some(chip) = supported.filter(|_| !restricted) else {
        let reason = if restricted {
            "Secure download mode restricts ROM register access"
        } else {
            "FFF has no registered information map for this ESP chip"
        };
        for key in [
            "revision",
            "package_code",
            "factory_mac",
            "crystal_frequency",
            "chip_features",
            "flash_jedec_id",
            "flash_capacity_bytes",
        ] {
            report.missing(key, reason);
        }
        return Ok(());
    };
    job.check()?;
    report.read(
        "revision",
        "factory_efuse",
        chip.revision(&mut connection)
            .map(|(major, minor)| format!("{major}.{minor}"))
            .map_err(Into::into),
    );
    job.check()?;
    report.read(
        "package_code",
        "factory_efuse",
        package_code(chip, &mut connection),
    );
    job.check()?;
    report.read(
        "factory_mac",
        "factory_efuse",
        chip.mac_address(&mut connection).map_err(Into::into),
    );
    job.check()?;
    if chip == Chip::Esp32 {
        report.read(
            "crystal_frequency",
            "chip_register",
            chip.xtal_frequency(&mut connection)
                .map(|value| value.to_string())
                .map_err(Into::into),
        );
    } else {
        report.missing(
            "crystal_frequency",
            "The current ESP library only supplies a nominal crystal frequency for this chip",
        );
    }
    job.check()?;
    if matches!(
        chip,
        Chip::Esp32
            | Chip::Esp32s2
            | Chip::Esp32s3
            | Chip::Esp32c5
            | Chip::Esp32p4
            | Chip::Esp32c2
            | Chip::Esp32c61
    ) {
        report.read(
            "chip_features",
            "factory_efuse",
            chip.chip_features(&mut connection).map_err(Into::into),
        );
    } else {
        // These chips expose the in-package flash SKU in a public factory field.
        let (word, shift) = match chip {
            Chip::Esp32c3 => (3, 27),
            Chip::Esp32c6 => (4, 0),
            Chip::Esp32h2 => (3, 24),
            _ => unreachable!("filtered above"),
        };
        report.read(
            "embedded_flash_code",
            "factory_efuse",
            chip.read_efuse_raw(&mut connection, 1, word)
                .map(|value| (value >> shift) & 7)
                .map_err(Into::into),
        );
    }
    job.check()?;
    match info_jedec_id(&mut connection, chip, job) {
        Ok(id) => {
            report.add(
                "flash_jedec_id",
                "external_flash",
                super::mcu_info::hex(&id.to_le_bytes()[..3]),
            );
            report.read(
                "flash_capacity_bytes",
                "external_flash",
                FlashSize::from_detected((id >> 16) as u8)
                    .map(FlashSize::size)
                    .map_err(Into::into),
            );
        }
        Err(error) => {
            for key in ["flash_jedec_id", "flash_capacity_bytes"] {
                report.missing(key, format!("{error:#}"));
            }
        }
    }
    Ok(())
}

fn info_jedec_id(connection: &mut Connection, chip: Chip, job: &Job<'_>) -> Result<u32> {
    let mut result = jedec_id(connection, chip);
    for spi_params in [SpiAttachParams::default(), SpiAttachParams::esp32_pico_d4()] {
        if result.is_ok() {
            break;
        }
        job.check()?;
        // Attach the ROM's SPI peripheral without starting a write or erase command.
        result = connection
            .with_timeout(CommandType::SpiAttach.timeout(), |connection| {
                connection.command(Command::SpiAttach { spi_params })
            })
            .map_err(anyhow::Error::from)
            .and_then(|_| jedec_id(connection, chip));
        if chip != Chip::Esp32 {
            break;
        }
    }
    result
}

fn package_code(chip: Chip, connection: &mut Connection) -> Result<u32> {
    // Public package fields from the matching Espressif esptool target definitions.
    let (block, word, offset, mask) = match chip {
        Chip::Esp32 => (0, 3, 9, 7),
        Chip::Esp32s2 => (1, 4, 0, 15),
        Chip::Esp32s3 | Chip::Esp32c3 => (1, 3, 21, 7),
        Chip::Esp32c6 => (1, 3, 24, 7),
        Chip::Esp32h2 => (1, 4, 0, 7),
        _ => anyhow::bail!("No public package-code mapping for this ESP chip"),
    };
    let data = chip.read_efuse_raw(connection, block, word)?;
    Ok(((data >> offset) & mask)
        | if chip == Chip::Esp32 {
            ((data >> 2) & 1) << 3
        } else {
            0
        })
}

pub(super) fn read_jedec(
    connection: &mut Connection,
    command: u32,
    data: u32,
    registers: [(u32, u32); 4],
) -> Result<u32> {
    let mut previous = [0; 4];
    for (&(address, _), saved) in registers.iter().zip(&mut previous) {
        *saved = connection.read_reg(address)?;
    }
    let result = (|| -> Result<u32> {
        for (address, value) in registers {
            connection.write_reg(address, value, None)?;
        }
        connection.write_reg(command, 1 << 18, None)?;
        for _ in 0..32 {
            if connection.read_reg(command)? & (1 << 18) == 0 {
                let id = connection.read_reg(data)? & 0x00ff_ffff;
                ensure!(
                    !matches!(id as u8, 0 | 0xff),
                    "Unknown JEDEC flash ID {id:06x}"
                );
                return Ok(id);
            }
        }
        anyhow::bail!("ESP flash identification timed out");
    })();
    let mut restoration = Ok(());
    for ((address, _), value) in registers.into_iter().zip(previous) {
        if let Err(error) = connection.write_reg(address, value, None) {
            restoration = Err(error);
        }
    }
    let id = result?;
    restoration.context("Could not restore ESP SPI configuration")?;
    Ok(id)
}

fn open(path: &str) -> Result<Port> {
    serialport::new(path, 115200)
        .timeout(Duration::from_secs(3))
        .dtr_on_open(false)
        .open_native()
        .context("Could not open the ESP serial port. Run `fff guide permissions`.")
        .map_err(|error| {
            crate::diagnostics::device_access_error(
                error,
                crate::devices::AccessTransport::Serial,
                Some(std::path::Path::new(path)),
            )
        })
}

struct EspProgress<'a, 'b> {
    job: &'a mut Job<'b>,
    finished: usize,
    total: usize,
    length: usize,
    blocks: usize,
}

impl EspProgress<'_, '_> {
    fn report(&mut self, stage: Stage, part: f64) {
        let done = self.finished as f64 + self.length as f64 * part;
        self.job.emit(
            stage,
            "Programming and verifying ESP flash",
            Some(done / self.total as f64),
        );
    }
}

impl ProgressCallbacks for EspProgress<'_, '_> {
    fn init(&mut self, _address: u32, total: usize) {
        self.blocks = total.max(1);
        self.report(Stage::Writing, 0.0);
    }

    fn update(&mut self, current: usize) {
        self.report(
            Stage::Writing,
            0.9 * (current as f64 / self.blocks as f64).min(1.0),
        );
    }

    fn verifying(&mut self) {
        self.report(Stage::Verifying, 0.9);
    }

    fn finish(&mut self, _skipped: bool) {
        self.report(Stage::Verifying, 1.0);
        self.finished += self.length;
    }
}

fn validate_security(flags: u32, crypt_counter: u8) -> Result<()> {
    ensure!(
        flags & 1 == 0 && crypt_counter.count_ones().is_multiple_of(2),
        crate::diagnostics::Remedy::new(
            "protected_target",
            "Secure Boot or Flash Encryption is enabled. Use the firmware and provisioning workflow for this device."
        )
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn segment_progress_counts_bytes_and_skipped_checksums() {
        let mut updates = Vec::new();
        let mut job = Job {
            cancel: &super::super::Cancel::default(),
            progress: &mut |p| updates.push(p),
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut progress = EspProgress {
            job: &mut job,
            finished: 0,
            total: 16384,
            length: 4096,
            blocks: 1,
        };
        // espflash can skip a matching segment without calling init.
        progress.finish(true);
        progress.length = 12288;
        progress.init(4096, 2);
        progress.update(1);
        progress.update(2);
        progress.verifying();
        progress.finish(false);
        let values = updates
            .iter()
            .map(|p| p.fraction.unwrap())
            .collect::<Vec<_>>();
        assert!(values.is_sorted());
        assert_eq!(values[0], 0.25);
        assert_eq!(values[1], 0.25);
        assert!(values[2] > 0.5 && values[3] < 1.0);
        assert_eq!(values.last(), Some(&1.0));
    }

    #[test]
    fn secured_firmware_is_not_overwritten() {
        let error = validate_security(1, 0).unwrap_err();
        assert_eq!(
            crate::diagnostics::Remedy::for_error(&error)
                .unwrap()
                .reason,
            "protected_target"
        );
        assert!(validate_security(0, 1).is_err());
        assert!(validate_security(0, 7).is_err());
        assert!(validate_security(0, 0).is_ok());
        assert!(validate_security(0, 3).is_ok());
    }
}
