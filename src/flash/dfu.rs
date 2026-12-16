use std::{
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use dfu_core::{DfuIo, DfuProtocol};
use dfu_nusb::DfuNusb;
use nusb::{MaybeFuture, transfer::TransferError};

use super::mcu_info::{self, Report};
use super::{Erase, Job, Prepared, Stage, Verification};
use crate::{
    boards::Board,
    devices::{AccessTransport, Device},
};

const DOWNLOAD: u8 = 1;
const UPLOAD: u8 = 2;
const GET_STATUS: u8 = 3;
const CLEAR_STATUS: u8 = 4;
const GET_STATE: u8 = 5;
const ABORT: u8 = 6;
const IDLE: u8 = 2;
const DOWNLOAD_SYNC: u8 = 3;
const BUSY: u8 = 4;
const DOWNLOAD_IDLE: u8 = 5;
const MANIFEST_SYNC: u8 = 6;
const MANIFEST: u8 = 7;
const MANIFEST_WAIT_RESET: u8 = 8;
const UPLOAD_IDLE: u8 = 9;
const ERROR: u8 = 10;

fn connect(target: &Device) -> Result<DfuNusb> {
    let candidate = nusb::list_devices()
        .wait()?
        .find(|info| {
            target.attachment == format!("{:?}", info.id())
                && target.vid == Some(info.vendor_id())
                && target.pid == Some(info.product_id())
        })
        .ok_or_else(|| anyhow!("The selected DFU device disconnected."))?;
    let diagnostic = if cfg!(windows) {
        "Check the selected DFU interface's WinUSB binding. Run `fff guide permissions`."
    } else {
        "Check permissions for the selected USB device. Run `fff guide permissions`."
    };
    let access_error =
        |error| crate::diagnostics::device_access_error(error, AccessTransport::DirectUsb, None);
    let device = candidate
        .open()
        .wait()
        .with_context(|| format!("Could not open USB DFU. {diagnostic}"))
        .map_err(access_error)?;
    let config = device.active_configuration()?;
    let interface_number = config
        .interface_alt_settings()
        .find(|alt| {
            alt.class() == 0xfe
                && alt.subclass() == 1
                && alt.protocol() == 2
                && alt.alternate_setting() == 0
        })
        .map(|alt| alt.interface_number())
        .ok_or_else(|| anyhow!("Target has no DFU-mode interface at alternate setting 0."))?;
    let interface = device
        .claim_interface(interface_number)
        .wait()
        .with_context(|| format!("Could not claim USB DFU. {diagnostic}"))
        .map_err(access_error)?;
    Ok(pollster::block_on(DfuNusb::open(device, interface, 0))?)
}

pub(super) fn inspect(target: &Device) -> Result<(u32, Vec<u32>)> {
    let dfu = connect(target)?;
    if let DfuProtocol::Dfuse {
        address,
        memory_layout,
    } = dfu.protocol()
    {
        return Ok((*address, memory_layout.to_vec()));
    }
    bail!("Target does not expose a DfuSe flash map")
}

pub(super) fn mcu_info(target: &Device, job: &Job<'_>, report: &mut Report) -> Result<()> {
    let dfu = connect(target)?;
    if let Some(version) = target.usb_revision.filter(|version| *version >> 8 != 0) {
        report.add(
            "bootloader_version",
            "rom_usb_descriptor",
            format!("{:x}.{:x}", version >> 12, (version >> 8) & 15),
        );
    } else {
        report.missing(
            "bootloader_version",
            "ROM USB descriptor did not report a version",
        );
    }
    if let Some(serial) = &target.serial {
        report.add("usb_serial_number", "rom_usb_descriptor", serial);
    }
    let layout_id = if let DfuProtocol::Dfuse {
        address,
        memory_layout,
    } = dfu.protocol()
    {
        report.add("flash_base", "dfu_memory_map", format!("0x{address:08x}"));
        report.add(
            "flash_sector_sizes_bytes",
            "dfu_memory_map",
            memory_layout.as_ref(),
        );
        if let Some(capacity) = memory_layout
            .iter()
            .copied()
            .try_fold(0u32, u32::checked_add)
        {
            report.add(
                "advertised_flash_capacity_bytes",
                "dfu_memory_map",
                capacity,
            );
        }
        // The flash map selects a register family. A live read identifies the MCU.
        crate::boards::all()
            .iter()
            .filter(|board| board.supports(crate::boards::Protocol::Stm32Dfu))
            .find_map(|board| {
                let controller = board.controller();
                (controller.flash_start == *address
                    && controller
                        .sectors()
                        .iter()
                        .map(|range| range.end - range.start)
                        .eq(memory_layout.iter().copied()))
                .then_some(controller.chip_id)
                .flatten()
            })
    } else {
        report.missing(
            "flash_sector_sizes_bytes",
            "The ROM did not supply a DfuSe memory map",
        );
        None
    };
    job.check()?;
    let descriptor = dfu.functional_descriptor();
    let ready = dfu_state(&dfu).is_ok_and(|state| state == IDLE);
    if descriptor.can_upload && ready {
        report.read("bootloader_commands", "rom_response", info_commands(&dfu));
    } else {
        report.missing(
            "bootloader_commands",
            "DFU upload is unavailable or the interface is busy",
        );
    }
    if !ready || !descriptor.can_upload || !descriptor.can_download || descriptor.transfer_size < 12
    {
        for key in [
            "device_id",
            "revision",
            "flash_capacity_bytes",
            "unique_id",
            "readout_protection",
        ] {
            report.missing(
                key,
                "DFU register read is unavailable or the interface is busy",
            );
        }
        return Ok(());
    }

    job.check()?;
    let mut word = [0; 4];
    let debug_address = layout_id.map_or(mcu_info::STM32_DBG_ID, mcu_info::stm32_debug_address);
    let identity = match info_read(&dfu, debug_address, &mut word).and_then(|()| {
        let word = u32::from_le_bytes(word);
        let identity = (word & 0xfff) as u16;
        ensure!(
            identity != 0 && identity != 0xfff,
            "Invalid STM32 debug device ID"
        );
        Ok((identity, word))
    }) {
        Ok((identity, word)) => {
            mcu_info::stm32_identity(report, identity, "chip_register");
            report.add("revision", "chip_register", mcu_info::stm32_revision(word));
            Some(identity)
        }
        Err(error) => {
            report.missing("device_id", format!("{error:#}"));
            report.missing("revision", "DFU did not expose the debug ID register");
            layout_id
        }
    };
    mcu_info::stm32_registers(
        report,
        identity.unwrap_or_default(),
        job,
        |address, bytes| info_read(&dfu, address, bytes),
    )
}

fn dfu_state(dfu: &impl Transport) -> Result<u8> {
    let mut state = [0];
    ensure!(
        dfu.read(GET_STATE, 0, &mut state)? == 1,
        "Short STM32 DFU state reply"
    );
    Ok(state[0])
}

fn finish_info_transfer(dfu: &impl Transport) -> Result<()> {
    match dfu_state(dfu)? {
        ERROR => send(dfu, CLEAR_STATUS, 0, &[]),
        UPLOAD_IDLE | DOWNLOAD_IDLE | DOWNLOAD_SYNC => send(dfu, ABORT, 0, &[]),
        IDLE => Ok(()),
        state => bail!("Could not release DFU transfer in state {state}"),
    }
}

fn info_commands(dfu: &impl Transport) -> Result<Vec<String>> {
    let mut commands = [0; 16];
    let read = dfu.read(UPLOAD, 0, &mut commands);
    finish_info_transfer(dfu)?;
    let count = read?;
    ensure!(count != 0, "STM32 ROM returned an empty DFU command list");
    Ok(commands[..count]
        .iter()
        .map(|command| format!("0x{command:02x}"))
        .collect())
}

fn info_read(dfu: &impl Transport, address: u32, bytes: &mut [u8]) -> Result<()> {
    ensure!(dfu_state(dfu)? == IDLE, "DFU interface is busy");
    let result = read_chunk(dfu, address, bytes);
    let cleanup = finish_info_transfer(dfu);
    result?;
    cleanup
}

fn flash_geometry(dfu: &DfuNusb, board: &Board) -> Result<usize> {
    let descriptor = dfu.functional_descriptor();
    let transfer = usize::from(descriptor.transfer_size).min(2048) / 4 * 4;
    ensure!(
        descriptor.can_upload
            && descriptor.can_download
            && descriptor.transfer_size >= 5
            && transfer >= 4,
        "The DFU interface cannot support verified uploads."
    );

    let DfuProtocol::Dfuse {
        address,
        memory_layout,
    } = dfu.protocol()
    else {
        bail!("Target does not expose a DfuSe flash map.");
    };
    let controller = board.controller();
    let expected: Vec<_> = controller
        .sectors()
        .iter()
        .map(|r| r.end - r.start)
        .collect();
    ensure!(
        *address == controller.flash_start && memory_layout.as_ref() == expected,
        "DFU flash geometry does not match the selected controller"
    );
    Ok(transfer)
}

pub(super) fn katapult_backup(
    board: &Board,
    target: &Device,
    backup: &std::path::Path,
    expected_uuid: Option<crate::katapult::Uuid>,
    job: &mut Job<'_>,
) -> Result<crate::katapult::Uuid> {
    use std::io::Write;

    job.emit(
        Stage::Connecting,
        "Checking the selected ROM DFU device",
        None,
    );
    let dfu = connect(target)?;
    let transfer = flash_geometry(&dfu, board)?;
    let chip = board
        .controller()
        .chip_id
        .context("Missing DFU controller ID")?;
    let (_, address) =
        mcu_info::stm32_factory_addresses(chip).context("Unknown STM32 UID address")?;
    let mut id = [0; 4];
    info_read(&dfu, mcu_info::stm32_debug_address(chip), &mut id)
        .context("Read the STM32 device ID before replacing its bootloader")?;
    ensure!(
        u32::from_le_bytes(id) & 0xfff == u32::from(chip),
        "The selected ROM DFU device has a different MCU"
    );
    let mut uid = [0; 12];
    info_read(&dfu, address, &mut uid)
        .context("Read the STM32 UID to identify the same device after DFU")?;
    ensure!(uid != [0; 12] && uid != [0xff; 12], "Invalid STM32 UID");
    let serial = uid
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let uuid = crate::katapult::Uuid::from_bridge_serial(&serial)
        .context("Could not derive the MCU's CAN UUID")?;
    ensure!(
        expected_uuid.is_none_or(|expected| expected == uuid),
        "The selected DFU board's CAN UUID is {uuid}; it is not the selected Klipper MCU"
    );
    job.emit(Stage::Reading, "Backing up the original boot region", None);
    let data = super::extract::read_range(
        board.flash_start..board.flash_end,
        transfer,
        job,
        |address, bytes, _| info_read(&dfu, address, bytes),
    )?;
    let dir = backup.parent().context("Missing backup directory")?;
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&data)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(backup)?;
    crate::katapult::save_boot_backup_manifest(backup, board, uuid, &data)?;
    Ok(uuid)
}

pub(super) fn extract(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Vec<u8>> {
    let dfu = connect(target)?;
    let transfer = flash_geometry(&dfu, board)?;
    super::extract::read_range(
        board.flash_start..board.flash_end,
        transfer,
        job,
        |address, data, _| info_read(&dfu, address, data),
    )
}

pub(super) fn arduino_transfer(target: &Device, upload: bool) -> Result<(DfuNusb, usize)> {
    ensure!(
        target.boot_ready(crate::boards::Protocol::ArduinoDfu),
        "Double-tap RESET to enter the Arduino DFU bootloader"
    );
    let dfu = connect(target)?;
    let descriptor = dfu.functional_descriptor();
    let size = usize::from(descriptor.transfer_size);
    ensure!(
        matches!(dfu.protocol(), DfuProtocol::Dfu)
            && size > 0
            && if upload {
                descriptor.can_upload
            } else {
                descriptor.can_download
            },
        "This Arduino bootloader does not advertise the required USB DFU transfer"
    );
    Ok((dfu, size))
}

pub(super) fn extract_arduino(
    board: &Board,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    let (dfu, size) = arduino_transfer(target, true)?;
    ensure!(
        ((board.flash_end - board.flash_start) as usize).is_multiple_of(size),
        "Arduino DFU readback requires full, fixed-size blocks"
    );
    wait_for(&dfu, IDLE)?;
    let result = super::extract::read_range(
        board.flash_start..board.flash_end,
        size,
        job,
        |address, data, _| {
            let block = u16::try_from((address - board.flash_start) as usize / size)?;
            ensure!(
                dfu.read(UPLOAD, block, data)? == data.len(),
                "Short Arduino DFU read"
            );
            Ok(())
        },
    );
    let cleanup = finish_info_transfer(&dfu);
    result.and_then(|data| cleanup.map(|()| data))
}

pub(super) fn run_arduino(
    plan: &Prepared,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<Verification> {
    let (dfu, size) = arduino_transfer(target, false)?;
    let segment = &plan.firmware.segments[0];
    let blocks = u16::try_from(segment.data.len().div_ceil(size))?;
    // Arduino's DFU target maps block zero to the application, as in dfu-util -a 0.
    let (_, state, _) = status(&dfu)?;
    if state == ERROR {
        send(&dfu, CLEAR_STATUS, 0, &[])?;
    } else if matches!(state, DOWNLOAD_IDLE | UPLOAD_IDLE) {
        send(&dfu, ABORT, 0, &[])?;
    }
    wait_for(&dfu, IDLE)?;
    for (block, data) in (0..blocks).zip(segment.data.chunks(size)) {
        job.mutate()?;
        send(&dfu, DOWNLOAD, block, data)?;
        wait_for(&dfu, DOWNLOAD_IDLE)?;
        job.emit(
            Stage::Writing,
            "Writing Arduino application over USB DFU",
            Some(f64::from(block + 1) / f64::from(blocks)),
        );
    }
    job.check()?;
    job.emit(Stage::Restarting, "Finishing Arduino DFU upload", None);
    if leave(&dfu, blocks)? {
        dfu.usb_reset()
            .context("Arduino DFU requires a USB reset")?;
    }
    job.evidence.restart_requested = true;
    Ok(Verification::Unverified)
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let dfu = connect(target)?;
    let transfer = flash_geometry(&dfu, plan.board)?;
    let controller = plan.board.controller();
    let sectors = if plan.erase_only.is_some() {
        plan.erase_sectors()?
    } else {
        controller.erase_sectors(
            &plan.firmware.segments,
            plan.board.flash_start,
            plan.board.flash_end,
            plan.settings.erase == Erase::Chip,
        )?
    };
    let (_, state, _) = status(&dfu)?;
    if state == ERROR {
        send(&dfu, CLEAR_STATUS, 0, &[])?;
    } else if matches!(state, DOWNLOAD_IDLE | UPLOAD_IDLE) {
        send(&dfu, ABORT, 0, &[])?;
    }
    wait_for(&dfu, IDLE)?;

    if plan.erase_only.is_some() {
        job.evidence.chip_identity = Some(format!(
            "{} (DFU geometry match; silicon not independently identified)",
            controller.id
        ));
        let total = super::progress::sector_bytes(&sectors);
        for (index, (_, range)) in sectors.iter().enumerate() {
            job.mutate()?;
            job.emit(
                Stage::Erasing,
                "Erasing STM32 flash",
                Some(index as f64 / sectors.len() as f64),
            );
            addressed(&dfu, 0x41, range.start)?;
        }
        for (_, range) in sectors {
            let mut address = range.start;
            while address < range.end {
                job.check()?;
                let mut data = vec![0; (range.end - address).min(transfer as u32) as usize];
                read_chunk(&dfu, address, &mut data)?;
                super::erase::verify_blank(address, &data)?;
                address += data.len() as u32;
                job.evidence.bytes_verified += data.len() as u64;
                send(&dfu, ABORT, 0, &[])?;
                wait_for(&dfu, IDLE)?;
                job.checking_blank(total);
            }
        }
        job.evidence.verification_method = Some("blank-readback".into());
        return Ok(Verification::Verified);
    }
    let segments = if let Some(cached) = job.prepared("dfu") {
        cached
    } else {
        let mut segments = Vec::new();
        if plan.settings.erase == Erase::Page {
            let total = super::progress::sector_bytes(&sectors);
            let mut read = 0;
            job.preserving(read, total);
            for (_, range) in &sectors {
                let mut original = vec![0; (range.end - range.start) as usize];
                for (index, chunk) in original.chunks_mut(transfer).enumerate() {
                    job.check()?;
                    read_chunk(&dfu, range.start + (index * transfer) as u32, chunk)?;
                    read += chunk.len() as u64;
                    job.preserving(read, total);
                }
                segments.push(crate::controllers::preserve_sector(
                    range.start,
                    original,
                    &plan.firmware.segments,
                )?);
            }
        } else {
            segments.clone_from(&plan.firmware.segments);
            for segment in &mut segments {
                segment
                    .data
                    .resize(segment.data.len().next_multiple_of(4), 0xff);
            }
        }
        job.remember("dfu", &segments);
        segments
    };
    job.evidence.chip_identity = Some(format!(
        "{} (DFU geometry match; exact silicon not independently identified)",
        controller.id
    ));
    let mut already_written = job.evidence.recovery_attempts > 0
        && (plan.settings.erase == Erase::Page
            || crate::controllers::covers(
                &segments,
                &crate::firmware::Range {
                    start: controller.flash_start,
                    end: controller.end(),
                },
            )?);
    if already_written {
        for segment in &segments {
            for (index, expected) in segment.data.chunks(transfer).enumerate() {
                job.check()?;
                let mut actual = vec![0; expected.len()];
                read_chunk(
                    &dfu,
                    segment.address + (index * transfer) as u32,
                    &mut actual,
                )?;
                if actual != expected {
                    already_written = false;
                    break;
                }
            }
            if !already_written {
                break;
            }
        }
    }
    job.mutate()?;
    for (index, (_, range)) in sectors.iter().enumerate() {
        if already_written {
            break;
        }
        let address = range.start;
        job.check()?;
        job.emit(
            Stage::Erasing,
            "Erasing STM32 flash",
            Some(index as f64 / sectors.len() as f64),
        );
        addressed(&dfu, 0x41, address)?;
    }
    let total: usize = segments.iter().map(|segment| segment.data.len()).sum();
    let mut written = 0;
    for segment in &segments {
        if already_written {
            break;
        }
        job.check()?;
        for (index, data) in segment.data.chunks(transfer).enumerate() {
            job.check()?;
            write_chunk(&dfu, segment.address + (index * transfer) as u32, data)?;
            written += data.len();
            job.emit(
                Stage::Writing,
                "Writing STM32 flash",
                Some(written as f64 / total as f64),
            );
        }
    }

    let mut checked = 0;
    let mut buffer = vec![0; transfer];
    for segment in &segments {
        job.check()?;
        for (index, expected) in segment.data.chunks(transfer).enumerate() {
            job.check()?;
            let data = &mut buffer[..expected.len()];
            let size = read_chunk(&dfu, segment.address + (index * transfer) as u32, data)?;
            ensure!(
                size == expected.len() && data == expected,
                "STM32 verification mismatch at 0x{:08x}.",
                segment.address as usize + index * transfer
            );
            checked += size;
            job.emit(
                Stage::Verifying,
                "Verifying STM32 flash",
                Some(checked as f64 / total as f64),
            );
        }
    }

    job.evidence.bytes_verified = checked as u64;
    job.evidence.verification_method = Some("readback".into());
    let mut vectors = [0; 8];
    read_chunk(&dfu, plan.board.flash_start, &mut vectors)?;
    if controller
        .validate_boot_vectors(&vectors, plan.board.flash_start, plan.board.flash_end)
        .is_err()
    {
        job.emit(
            Stage::Restarting,
            "Flash verified; no valid application vectors. Staying in DFU.",
            None,
        );
        return Ok(Verification::Verified);
    }
    job.evidence.restart_requested = true;
    job.emit(Stage::Restarting, "Leaving STM32 DFU", None);
    addressed(&dfu, 0x21, plan.board.flash_start)?;
    if leave(&dfu, 2)? {
        dfu.usb_reset()
            .context("DFU requires a USB reset; clear BOOT0 before restarting")?;
    }
    Ok(Verification::Verified)
}

fn send(dfu: &impl Transport, request: u8, value: u16, data: &[u8]) -> Result<()> {
    let written = dfu.write(request, value, data)?;
    ensure!(written == data.len(), "Short STM32 DFU control write.");
    Ok(())
}

fn addressed(dfu: &impl Transport, command: u8, address: u32) -> Result<()> {
    let mut bytes = [command; 5];
    bytes[1..].copy_from_slice(&address.to_le_bytes());
    send(dfu, DOWNLOAD, 0, &bytes)?;
    wait_for(dfu, DOWNLOAD_IDLE)
}

fn status(dfu: &impl Transport) -> Result<(u8, u8, Duration), dfu_nusb::Error> {
    let mut bytes = [0; 6];
    let length = dfu.read(GET_STATUS, 0, &mut bytes)?;
    if length != bytes.len() {
        return Err(dfu_core::Error::ResponseTooShort {
            got: length,
            expected: bytes.len(),
        }
        .into());
    }
    let interval = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], 0]);
    Ok((
        bytes[0],
        bytes[4],
        Duration::from_millis(u64::from(interval)),
    ))
}

fn wait_for(dfu: &impl Transport, expected: u8) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (code, state, interval) = status(dfu)?;
        ensure!(
            code == 0,
            "STM32 DFU reported status 0x{code:02x} in state {state}."
        );
        if state == expected {
            return Ok(());
        }
        ensure!(
            matches!(state, DOWNLOAD_SYNC | BUSY),
            "Unexpected STM32 DFU state {state}."
        );
        ensure!(
            Instant::now() + interval <= deadline,
            "STM32 DFU status polling timed out."
        );
        thread::sleep(interval.max(Duration::from_millis(1)));
    }
}

trait Transport {
    fn read(&self, request: u8, value: u16, data: &mut [u8]) -> Result<usize, dfu_nusb::Error>;
    fn write(&self, request: u8, value: u16, data: &[u8]) -> Result<usize, dfu_nusb::Error>;
}

impl Transport for DfuNusb {
    fn read(&self, request: u8, value: u16, data: &mut [u8]) -> Result<usize, dfu_nusb::Error> {
        self.read_control(0xa1, request, value, data)
    }
    fn write(&self, request: u8, value: u16, data: &[u8]) -> Result<usize, dfu_nusb::Error> {
        self.write_control(0x21, request, value, data)
    }
}

fn read_chunk(dfu: &impl Transport, address: u32, bytes: &mut [u8]) -> Result<usize> {
    send(dfu, ABORT, 0, &[])?;
    wait_for(dfu, IDLE)?;
    addressed(dfu, 0x21, address)?;
    send(dfu, ABORT, 0, &[])?;
    wait_for(dfu, IDLE)?;
    let count = dfu.read(UPLOAD, 2, bytes)?;
    ensure!(count == bytes.len(), "Short STM32 DFU read");
    send(dfu, ABORT, 0, &[])?;
    wait_for(dfu, IDLE)?;
    Ok(count)
}

fn write_chunk(dfu: &impl Transport, address: u32, bytes: &[u8]) -> Result<()> {
    // A short final DfuSe transfer must not change the offset calculation.
    addressed(dfu, 0x21, address)?;
    send(dfu, DOWNLOAD, 2, bytes)?;
    wait_for(dfu, DOWNLOAD_IDLE)
}

/// True means the device requires a host USB reset to finish manifestation.
fn leave(dfu: &impl Transport, block: u16) -> Result<bool> {
    send(dfu, DOWNLOAD, block, &[])?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match status(dfu) {
            Ok((0, MANIFEST, _)) => return Ok(false),
            Ok((0, MANIFEST_WAIT_RESET, _)) => return Ok(true),
            Err(dfu_nusb::Error::Transfer(TransferError::Disconnected)) => return Ok(false),
            Ok((0, MANIFEST_SYNC | BUSY, interval)) => {
                ensure!(
                    Instant::now() + interval <= deadline,
                    "STM32 DFU restart timed out"
                );
                thread::sleep(interval.max(Duration::from_millis(1)));
            }
            Ok((code, state, _)) => {
                bail!("STM32 DFU restart returned status {code}, state {state}")
            }
            Err(error) => return Err(error).context("Could not complete the STM32 DFU restart"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    struct Rom {
        pointer: Cell<u32>,
        state: Cell<u8>,
        memory: RefCell<Vec<u8>>,
        statuses: RefCell<VecDeque<u8>>,
        short_status: Cell<bool>,
        short_upload: Cell<bool>,
        info_writes: RefCell<Vec<(u8, u16, Vec<u8>)>>,
    }
    impl Rom {
        fn new() -> Self {
            Self {
                pointer: Cell::new(0x08000000),
                state: Cell::new(IDLE),
                memory: RefCell::new(vec![0xff; 1024]),
                statuses: RefCell::new(VecDeque::new()),
                short_status: Cell::new(false),
                short_upload: Cell::new(false),
                info_writes: RefCell::new(Vec::new()),
            }
        }
    }
    impl Transport for Rom {
        fn read(
            &self,
            request: u8,
            value: u16,
            bytes: &mut [u8],
        ) -> Result<usize, dfu_nusb::Error> {
            if request == GET_STATE {
                bytes[0] = self.state.get();
                return Ok(1);
            }
            if request == GET_STATUS {
                let state = self
                    .statuses
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or(self.state.get());
                if state == 255 {
                    return Err(dfu_nusb::Error::Transfer(TransferError::Disconnected));
                }
                bytes.fill(0);
                bytes[4] = state;
                return Ok(if self.short_status.get() { 5 } else { 6 });
            }
            assert_eq!(request, UPLOAD);
            if value == 0 {
                bytes[..4].copy_from_slice(&[0x00, 0x21, 0x41, 0x92]);
                self.state.set(UPLOAD_IDLE);
                return Ok(4);
            }
            let offset =
                (self.pointer.get() - 0x08000000) as usize + usize::from(value - 2) * bytes.len();
            bytes.copy_from_slice(&self.memory.borrow()[offset..offset + bytes.len()]);
            self.state.set(UPLOAD_IDLE);
            Ok(bytes.len() - usize::from(self.short_upload.get()))
        }
        fn write(&self, request: u8, value: u16, bytes: &[u8]) -> Result<usize, dfu_nusb::Error> {
            self.info_writes
                .borrow_mut()
                .push((request, value, bytes.to_vec()));
            if request == ABORT {
                self.state.set(IDLE);
            } else {
                assert_eq!(request, DOWNLOAD);
                if value == 0 {
                    assert_eq!(bytes[0], 0x21);
                    self.pointer
                        .set(u32::from_le_bytes(bytes[1..5].try_into().unwrap()));
                    self.state.set(DOWNLOAD_IDLE);
                } else if bytes.is_empty() {
                    self.state.set(MANIFEST_SYNC);
                } else {
                    let offset = (self.pointer.get() - 0x08000000) as usize
                        + usize::from(value - 2) * bytes.len();
                    self.memory.borrow_mut()[offset..offset + bytes.len()].copy_from_slice(bytes);
                    self.state.set(DOWNLOAD_IDLE);
                }
            }
            Ok(bytes.len())
        }
    }
    #[test]
    fn short_final_transfer_uses_the_correct_address_for_write_and_readback() -> Result<()> {
        let rom = Rom::new();
        let image = (0..260).map(|n| n as u8).collect::<Vec<_>>();
        for (i, chunk) in image.chunks(256).enumerate() {
            write_chunk(&rom, 0x08000000 + (i * 256) as u32, chunk)?;
        }
        let mut found = vec![0; image.len()];
        for (i, chunk) in found.chunks_mut(256).enumerate() {
            read_chunk(&rom, 0x08000000 + (i * 256) as u32, chunk)?;
        }
        assert_eq!(found, image);
        assert!(rom.memory.borrow()[260..].iter().all(|b| *b == 0xff));
        Ok(())
    }
    #[test]
    fn manifestation_waits_for_completion_and_rejects_idle_or_short_status() {
        let rom = Rom::new();
        rom.statuses.borrow_mut().extend([MANIFEST_SYNC, MANIFEST]);
        assert!(!leave(&rom, 2).unwrap());
        rom.statuses.borrow_mut().push_back(MANIFEST_WAIT_RESET);
        assert!(leave(&rom, 2).unwrap());
        rom.statuses.borrow_mut().push_back(255);
        assert!(!leave(&rom, 2).unwrap());
        rom.statuses.borrow_mut().push_back(IDLE);
        assert!(leave(&rom, 2).is_err());
        rom.short_status.set(true);
        assert!(status(&rom).is_err());
    }

    #[test]
    fn info_read_releases_dfu_state_after_short_upload_and_uses_only_set_address() -> Result<()> {
        let rom = Rom::new();
        assert_eq!(info_commands(&rom)?, ["0x00", "0x21", "0x41", "0x92"]);
        rom.short_upload.set(true);
        assert!(info_read(&rom, 0x0800_0000, &mut [0; 4]).is_err());
        assert_eq!(rom.state.get(), IDLE);
        for (request, value, bytes) in &*rom.info_writes.borrow() {
            assert!(matches!(
                (*request, *value, bytes.as_slice()),
                (ABORT, 0, []) | (DOWNLOAD, 0, [0x21, ..])
            ));
        }
        assert!(rom.memory.borrow().iter().all(|byte| *byte == 0xff));
        Ok(())
    }
}
