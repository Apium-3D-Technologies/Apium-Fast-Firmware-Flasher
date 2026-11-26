use std::{
    collections::BTreeSet,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use dfu_core::{DfuIo, DfuProtocol};
use dfu_nusb::DfuNusb;
use nusb::{MaybeFuture, transfer::TransferError};

use super::{Job, Prepared, Stage, Verification};
use crate::devices::Device;

const DOWNLOAD: u8 = 1;
const UPLOAD: u8 = 2;
const GET_STATUS: u8 = 3;
const CLEAR_STATUS: u8 = 4;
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

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let candidate = nusb::list_devices()
        .wait()?
        .find(|info| {
            target.attachment == format!("{:?}", info.id())
                && target.vid == Some(info.vendor_id())
                && target.pid == Some(info.product_id())
        })
        .ok_or_else(|| anyhow!("The selected DFU device disconnected."))?;
    let diagnostic = if cfg!(windows) {
        "Check the selected DFU interface's WinUSB binding. Run `afk guide permissions`."
    } else {
        "Check permissions for the selected USB device. Run `afk guide permissions`."
    };
    let device = candidate
        .open()
        .wait()
        .with_context(|| format!("Could not open STM32 DFU. {diagnostic}"))?;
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
        .ok_or_else(|| anyhow!("Target has no STM32 DFU-mode interface."))?;
    let interface = device
        .claim_interface(interface_number)
        .wait()
        .with_context(|| format!("Could not claim STM32 DFU. {diagnostic}"))?;
    let dfu = pollster::block_on(DfuNusb::open(device, interface, 0))?;
    let descriptor = dfu.functional_descriptor();
    let transfer = usize::from(descriptor.transfer_size);
    ensure!(
        descriptor.can_upload && descriptor.can_download && transfer >= 5,
        "The DFU interface cannot support verified uploads."
    );

    let DfuProtocol::Dfuse {
        address,
        memory_layout,
    } = dfu.protocol()
    else {
        bail!("Target does not expose a DfuSe flash map.");
    };
    let expected = [16384, 16384, 16384, 16384, 65536, 131072, 131072, 131072];
    ensure!(
        *address == 0x08000000 && memory_layout.as_ref() == expected,
        "STM32 DFU flash geometry does not match the selected profile."
    );

    let mut sectors = BTreeSet::new();
    let mut start = *address;
    for size in expected {
        let end = start + size;
        for segment in &plan.firmware.segments {
            if segment.address < end && segment.end()? > start {
                ensure!(
                    start >= plan.board.flash_start && end <= plan.board.flash_end,
                    "DFU erase would touch a protected sector."
                );
                sectors.insert(start);
            }
        }
        start = end;
    }

    let (_, state, _) = status(&dfu)?;
    if state == ERROR {
        send(&dfu, CLEAR_STATUS, 0, &[])?;
    } else if matches!(state, DOWNLOAD_IDLE | UPLOAD_IDLE) {
        send(&dfu, ABORT, 0, &[])?;
    }
    wait_for(&dfu, IDLE)?;

    job.mutate()?;
    for (index, address) in sectors.iter().enumerate() {
        job.check()?;
        job.emit(
            Stage::Erasing,
            format!("Erasing STM32 sector at 0x{address:08x}"),
            Some(index as f64 / sectors.len() as f64),
        );
        addressed(&dfu, 0x41, *address)?;
    }
    let total: usize = plan
        .firmware
        .segments
        .iter()
        .map(|segment| segment.data.len())
        .sum();
    let mut written = 0;
    for segment in &plan.firmware.segments {
        job.check()?;
        addressed(&dfu, 0x21, segment.address)?;
        for (index, data) in segment.data.chunks(transfer).enumerate() {
            job.check()?;
            send(&dfu, DOWNLOAD, u16::try_from(index + 2)?, data)?;
            wait_for(&dfu, DOWNLOAD_IDLE)?;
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
    for segment in &plan.firmware.segments {
        job.check()?;
        addressed(&dfu, 0x21, segment.address)?;
        send(&dfu, ABORT, 0, &[])?;
        wait_for(&dfu, IDLE)?;
        for (index, expected) in segment.data.chunks(transfer).enumerate() {
            job.check()?;
            let data = &mut buffer[..expected.len()];
            let size = dfu.read_control(0xa1, UPLOAD, u16::try_from(index + 2)?, data)?;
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
        send(&dfu, ABORT, 0, &[])?;
        wait_for(&dfu, IDLE)?;
    }

    job.emit(Stage::Restarting, "Leaving STM32 DFU", None);
    addressed(&dfu, 0x21, plan.board.flash_start)?;
    send(&dfu, DOWNLOAD, 2, &[])?;
    match status(&dfu) {
        Ok((0, MANIFEST_SYNC | MANIFEST | MANIFEST_WAIT_RESET | IDLE, _))
        | Err(dfu_nusb::Error::Transfer(TransferError::Disconnected)) => {}
        Ok((code, state, _)) => bail!("STM32 DFU restart returned status {code}, state {state}."),
        Err(error) => return Err(error).context("Could not complete the STM32 DFU restart"),
    }
    Ok(Verification::Verified)
}

fn send(dfu: &DfuNusb, request: u8, value: u16, data: &[u8]) -> Result<()> {
    let written = dfu.write_control(0x21, request, value, data)?;
    ensure!(written == data.len(), "Short STM32 DFU control write.");
    Ok(())
}

fn addressed(dfu: &DfuNusb, command: u8, address: u32) -> Result<()> {
    let mut bytes = [command; 5];
    bytes[1..].copy_from_slice(&address.to_le_bytes());
    send(dfu, DOWNLOAD, 0, &bytes)?;
    wait_for(dfu, DOWNLOAD_IDLE)
}

fn status(dfu: &DfuNusb) -> Result<(u8, u8, Duration), dfu_nusb::Error> {
    let mut bytes = [0; 6];
    let length = dfu.read_control(0xa1, GET_STATUS, 0, &mut bytes)?;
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

fn wait_for(dfu: &DfuNusb, expected: u8) -> Result<()> {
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
