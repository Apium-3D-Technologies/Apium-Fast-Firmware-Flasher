//! Direct ROM PICOBOOT transport; no mounted drive or external executable.
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use nusb::{
    MaybeFuture,
    transfer::{ControlOut, ControlType, Recipient, TransferError},
};
use picoboot::{Access, Connection, Picoboot, PicobootCmd, PicobootCmdId};
use picoboot_nusb::UsbDevice;

use super::mcu_info::{Report, hex};
use super::{Job, Prepared, Stage, Verification};
use crate::{
    boards::Board,
    devices::{AccessTransport, Device},
    firmware::Segment,
};

const RESET_REQUEST_BOOTSEL: u8 = 1;
const RESET_REQUEST_FLASH: u8 = 2;

fn selected_info(target: &Device) -> Result<nusb::DeviceInfo> {
    nusb::list_devices()
        .wait()?
        .find(|info| {
            target.attachment == format!("{:?}", info.id())
                && target.vid == Some(info.vendor_id())
                && target.pid == Some(info.product_id())
                && target.serial.as_deref() == info.serial_number().filter(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| anyhow!("The selected Pico USB connection changed or disconnected"))
}

fn open(target: &Device) -> Result<Picoboot> {
    let target = &crate::setup::prepare_active(target)?;
    if let Some(issue) = target.protocol_access_issue(crate::boards::Protocol::Picoboot) {
        return Err(issue.clone().into());
    }
    let usb = pollster::block_on(UsbDevice::new(selected_info(target)?))
        .context("Could not open PICOBOOT; check USB permissions / the PICOBOOT interface's WinUSB driver (fff guide permissions)")
        .map_err(|error| crate::diagnostics::device_access_error(error, AccessTransport::Picoboot, None))?;
    let mut pico = Picoboot::new(usb)?;
    pollster::block_on(pico.connect())?;
    Ok(pico)
}

/// Pico SDK reset interface, also implemented by FFF's RP blink firmware.
fn request_bootsel(target: &Device) -> Result<()> {
    request_reset(target, RESET_REQUEST_BOOTSEL).map(|_| ())
}

/// A stalled direct restart can fall back to BOOTSEL.
pub(super) fn try_request_flash_boot(target: &Device) -> Result<bool> {
    request_reset(target, RESET_REQUEST_FLASH)
}

pub(super) fn request_bootloader(
    target: &Device,
    board: &Board,
    allow_klipper_takeover: bool,
    job: &mut Job<'_>,
) -> Result<Option<Result<()>>> {
    if !target.can_restart_into_uf2(board) {
        return Ok(None);
    }
    job.check()?;
    if target.can_pico_reset(board) {
        job.emit(Stage::Connecting, "Requesting Pico BOOTSEL over USB", None);
        return Ok(Some(
            crate::setup::prepare_active(target).and_then(|device| request_bootsel(&device)),
        ));
    }
    request_serial_bootloader(target, allow_klipper_takeover, job)
}

fn request_serial_bootloader(
    target: &Device,
    allow_klipper_takeover: bool,
    job: &mut Job<'_>,
) -> Result<Option<Result<()>>> {
    let target = crate::access::prepare(target, allow_klipper_takeover)?;
    job.check()?;
    job.emit(
        Stage::Connecting,
        "Requesting BOOTSEL over USB serial",
        None,
    );
    Ok(Some(super::touch_1200_cancellable(
        target.serial_path()?,
        job,
    )))
}

pub(super) fn enter_bootsel(
    target: &Device,
    board: &Board,
    allow_klipper_takeover: bool,
    timeout: Duration,
    job: &mut Job<'_>,
) -> Result<Device> {
    let request = request_bootloader(target, board, allow_klipper_takeover, job)?;
    wait_for_selected_bootsel(target, board, timeout, job, request)
}

pub(super) fn enter_bootsel_over_serial(
    target: &Device,
    board: &Board,
    timeout: Duration,
    job: &mut Job<'_>,
) -> Result<Device> {
    let target = target.revalidate(&crate::devices::scan()?)?;
    let request = request_serial_bootloader(&target, false, job)?;
    wait_for_selected_bootsel(&target, board, timeout, job, request)
}

fn wait_for_selected_bootsel(
    target: &Device,
    board: &Board,
    timeout: Duration,
    job: &mut Job<'_>,
    request: Option<Result<()>>,
) -> Result<Device> {
    use crate::boards::Protocol;

    super::wait_for_pico_bootloader(
        request,
        timeout,
        &board.instructions,
        job,
        |timeout, job| {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                job.wait()?;
                if let Some(boot) = super::recovery::boot_candidate(
                    &crate::devices::scan()?,
                    target,
                    board,
                    Protocol::Picoboot,
                )? {
                    return Ok(Some(boot));
                }
            }
            Ok(None)
        },
    )?
    .ok_or_else(|| anyhow!(crate::diagnostics::Remedy::boot(&board.instructions)))
    .context("Timed out waiting for the selected Pico in BOOTSEL")
}

fn request_reset(target: &Device, request: u8) -> Result<bool> {
    let access_error =
        |error| crate::diagnostics::device_access_error(error, AccessTransport::Picoboot, None);
    if let Some(issue) = target.protocol_access_issue(crate::boards::Protocol::Picoboot) {
        return Err(issue.clone().into());
    }
    let number = target
        .pico_reset_interface
        .context("No Pico USB reset interface")?;
    let device = selected_info(target)?
        .open()
        .wait()
        .context("Could not open the Pico USB reset device")
        .map_err(access_error)?;
    ensure!(
        device
            .active_configuration()?
            .interface_alt_settings()
            .any(|alt| {
                alt.interface_number() == number
                    && alt.class() == 0xff
                    && alt.subclass() == 0
                    && alt.protocol() == 1
            }),
        "The Pico reset interface changed"
    );
    let interface = device
        .claim_interface(number)
        .wait()
        .context("Could not claim Pico reset interface; check USB permissions / WinUSB binding")
        .map_err(access_error)?;
    let result = interface
        .control_out(
            ControlOut {
                control_type: ControlType::Class,
                recipient: Recipient::Interface,
                request,
                value: 0, // keep both ROM USB interfaces enabled
                index: u16::from(number),
                data: &[],
            },
            Duration::from_secs(2),
        )
        .wait();
    check_reset_transfer(request, result)
}

fn check_reset_transfer(request: u8, result: Result<(), TransferError>) -> Result<bool> {
    match result {
        Ok(()) | Err(TransferError::Disconnected) => Ok(true),
        // The Pico SDK can reboot during the setup stage, before the control
        // transfer completes. BOOTSEL callers confirm the ROM at the same USB port.
        Err(TransferError::Stall) if request == RESET_REQUEST_BOOTSEL => Ok(true),
        Err(TransferError::Stall) if request == RESET_REQUEST_FLASH => Ok(false),
        Err(error) => Err(error).context("Pico USB reset request failed"),
    }
}

pub(super) fn reset(target: &Device) -> Result<()> {
    let mut pico = open(target)?;
    let conn = pico.connection().expect("connected");
    pollster::block_on(conn.reset_interface())?;
    pollster::block_on(conn.reboot(Duration::from_millis(200)))?;
    Ok(())
}

trait FlashIo {
    fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>>;
    fn erase(&mut self, address: u32, length: u32) -> Result<()>;
    fn write(&mut self, address: u32, bytes: &[u8]) -> Result<()>;
}

impl FlashIo for Connection {
    fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>> {
        // Flash reads require XIP; erase/program require command mode.
        pollster::block_on(self.enter_xip())?;
        let bytes = pollster::block_on(self.flash_read(address, length))?;
        ensure!(
            bytes.len() == length as usize,
            "Short Pico flash read at 0x{address:08x}"
        );
        Ok(bytes)
    }
    fn erase(&mut self, address: u32, length: u32) -> Result<()> {
        pollster::block_on(self.exit_xip())?;
        pollster::block_on(self.flash_erase(address, length))?;
        Ok(())
    }
    fn write(&mut self, address: u32, bytes: &[u8]) -> Result<()> {
        pollster::block_on(self.flash_write(address, bytes))?;
        Ok(())
    }
}

const PAGE_SIZE: usize = 256;

/// Count a preservation read, an erase, each page write and a readback per
/// sector. These are completed operations, not an estimate of elapsed time.
struct ProgramProgress {
    total: usize,
    done: usize,
    last: Option<(bool, usize)>,
}

impl ProgramProgress {
    fn report(&mut self, job: &mut Job<'_>, stage: Stage) {
        let preparing = stage == Stage::Connecting;
        // Round down so only a successful final comparison can show 100%.
        let percent = self.done * 100 / self.total;
        if self.last == Some((preparing, percent)) {
            // Keep failure and recovery diagnostics precise even between UI updates.
            job.stage = Some(stage);
            return;
        }
        self.last = Some((preparing, percent));
        let message = if preparing {
            "Reading Pico sectors to preserve existing data"
        } else {
            "Programming and verifying Pico flash"
        };
        job.emit(stage, message, Some(percent as f64 / 100.0));
    }
}

/// Read every touched sector before the first erase, preserving sparse images.
fn program(
    io: &mut impl FlashIo,
    board: &Board,
    image: &[Segment],
    job: &mut Job<'_>,
) -> Result<()> {
    let sectors =
        board
            .controller()
            .erase_sectors(image, board.flash_start, board.flash_end, false)?;
    let mut progress = ProgramProgress {
        total: sectors
            .iter()
            .map(|(_, range)| 3 + ((range.end - range.start) as usize).div_ceil(PAGE_SIZE))
            .sum(),
        done: 0,
        last: None,
    };
    let desired = if let Some(cached) = job.prepared("pico") {
        progress.done = cached.len();
        cached
    } else {
        let mut desired = Vec::with_capacity(sectors.len());
        for (_, range) in sectors {
            job.check()?;
            progress.report(job, Stage::Connecting);
            let original = io.read(range.start, range.end - range.start)?;
            ensure!(
                original.len() == (range.end - range.start) as usize,
                "Short Pico sector read"
            );
            desired.push(crate::controllers::preserve_sector(
                range.start,
                original,
                image,
            )?);
            progress.done += 1;
        }
        job.remember("pico", &desired);
        desired
    };
    for sector in &desired {
        job.check()?;
        let pages = sector.data.chunks(PAGE_SIZE);
        if job.evidence.recovery_attempts > 0 {
            progress.report(job, Stage::Verifying);
            if io.read(sector.address, sector.data.len() as u32)? == sector.data {
                job.evidence.bytes_verified += sector.data.len() as u64;
                progress.done += 2 + pages.len();
                continue;
            }
        }
        progress.report(job, Stage::Erasing);
        job.mutate()?;
        io.erase(sector.address, sector.data.len() as u32)?;
        progress.done += 1;
        for (page, bytes) in pages.enumerate() {
            progress.report(job, Stage::Writing);
            job.check()?;
            io.write(sector.address + (page * PAGE_SIZE) as u32, bytes)?;
            progress.done += 1;
        }
        progress.report(job, Stage::Verifying);
        job.check()?;
        let actual = io.read(sector.address, sector.data.len() as u32)?;
        ensure!(
            actual == sector.data,
            "Pico flash verification failed in sector 0x{:08x}",
            sector.address
        );
        job.evidence.bytes_verified += actual.len() as u64;
        progress.done += 1;
    }
    progress.report(job, Stage::Verifying);
    job.evidence.verification_method = Some("picoboot-sector-readback".into());
    Ok(())
}

fn erase_flash(
    io: &mut impl FlashIo,
    range: &crate::firmware::Range,
    job: &mut Job<'_>,
) -> Result<()> {
    let length = range.end - range.start;
    for address in (range.start..range.end).step_by(65536) {
        job.mutate()?;
        job.emit(
            Stage::Erasing,
            "Erasing Pico flash",
            Some(f64::from(address - range.start) / f64::from(length)),
        );
        io.erase(address, (range.end - address).min(65536))?;
    }
    for address in (range.start..range.end).step_by(4096) {
        job.check()?;
        let size = (range.end - address).min(4096);
        let data = io.read(address, size)?;
        ensure!(
            data.len() == size as usize,
            "Incomplete Pico blank readback"
        );
        super::erase::verify_blank(address, &data)?;
        job.evidence.bytes_verified += u64::from(size);
        job.emit(
            Stage::Verifying,
            "Verifying blank Pico flash",
            Some(job.evidence.bytes_verified as f64 / f64::from(length)),
        );
    }
    job.evidence.verification_method = Some("picoboot-blank-readback".into());
    Ok(())
}

/// Read provisioning data only if the ROM's triplicated validity flag is set.
/// A ROM default (16 MiB) is not evidence that a flash chip of that size is fitted.
fn rp2350_capacity(conn: &mut Connection) -> Result<Option<u32>> {
    rp2350_provisioned_flash(conn)?
        .map(rp2350_single_flash_capacity)
        .transpose()
}

fn rp2350_provisioned_flash(conn: &mut Connection) -> Result<Option<u16>> {
    let flags = pollster::block_on(conn.otp_read_raw(0x48, 3))?;
    let Some(&[a, b, c]) = flags.as_slice().first_chunk::<3>() else {
        anyhow::bail!("Incomplete RP2350 boot flags");
    };
    if ((a & b) | (a & c) | (b & c)) & 0x20 == 0 {
        return Ok(None);
    }
    let info = pollster::block_on(conn.otp_read_ecc(0x54, 1))?;
    let [info] = info.as_slice() else {
        anyhow::bail!("Incomplete RP2350 flash information");
    };
    Ok(Some(*info))
}

fn rp2350_single_flash_capacity(info: u16) -> Result<u32> {
    // CS1 may be a second boot source or PSRAM. Neither is represented by our Pico profiles.
    ensure!(
        info & 0xf000 == 0,
        "A second RP2350 QSPI chip is configured"
    );
    let size = (info >> 8) & 0x0f;
    ensure!(
        (1..=12).contains(&size),
        "Unsupported RP2350 flash capacity"
    );
    Ok(4096 << size)
}

fn rp2040_capacity(conn: &mut Connection) -> Result<Option<u32>> {
    Ok(rp2040_hardware(conn)?.capacity())
}

struct Rp2040Hardware {
    chip_id: u32,
    jedec: Option<[u8; 3]>,
}

impl Rp2040Hardware {
    fn capacity(&self) -> Option<u32> {
        let [_, _, size] = self.jedec?;
        (18..=24).contains(&size).then(|| 1 << size)
    }
}

fn rp2040_hardware(conn: &mut Connection) -> Result<Rp2040Hardware> {
    // Same XIP SRAM window used by picotool's RP2040 flash-ID helper. Only the
    // helper and its result bytes are written, and only in volatile RAM.
    const RAM: u32 = 0x1500_0000;
    const CODE: &[u8] = include_bytes!("../../resources/pico/rp2040-jedec.bin");
    pollster::block_on(conn.exit_xip())?;
    pollster::block_on(conn.write(RAM, CODE))?;
    let mut args = [0; 16];
    args[..4].copy_from_slice(&RAM.to_le_bytes());
    pollster::block_on(conn.send_cmd(PicobootCmd::new(PicobootCmdId::Exec, 4, 0, args), None))?;
    let result = pollster::block_on(Connection::read(conn, RAM + CODE.len() as u32 - 12, 12))?;
    let Ok(result) = <[u8; 12]>::try_from(result) else {
        anyhow::bail!("Incomplete RP2040 flash identification reply");
    };
    let jedec =
        (result[4] == 1 && !matches!(result[1], 0 | 0x7f | 0xff) && !matches!(result[2], 0 | 0xff))
            .then_some([result[1], result[2], result[3]]);
    Ok(Rp2040Hardware {
        chip_id: u32::from_le_bytes(result[8..12].try_into().expect("chip ID word")),
        jedec,
    })
}

pub(super) fn inspect(target: &Device) -> Result<Option<String>> {
    let mut pico = open(target)?;
    if target.pid != Some(0x000f) {
        return Ok(None);
    }
    let conn = pico.connection().expect("connected");
    let [_, low, high] = rp2350_info(conn, 0x01)?;
    Ok(Some(format!("{high:08x}{low:08x}")))
}

fn rp2350_info<const N: usize>(conn: &mut Connection, mask: u32) -> Result<[u32; N]> {
    let mut args = [0; 16];
    args[0] = 1; // PICOBOOT_GET_INFO_SYS
    args[4..8].copy_from_slice(&mask.to_le_bytes());
    let response = pollster::block_on(conn.send_cmd(
        PicobootCmd::new(PicobootCmdId::GetInfo, 16, ((N + 2) * 4) as u32, args),
        None,
    ))?;
    decode_rp2350_info(&response, mask)
}

fn decode_rp2350_info<const N: usize>(response: &[u8], mask: u32) -> Result<[u32; N]> {
    let mut words = response
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes);
    ensure!(
        response.len() == (N + 2) * 4,
        "Incomplete RP2350 system information"
    );
    ensure!(
        words.next().is_some_and(|count| count as usize > N)
            && words.next().is_some_and(|returned| returned & mask == mask),
        "The RP2350 ROM did not supply the requested system information"
    );
    Ok(std::array::from_fn(|_| {
        words.next().expect("validated word count")
    }))
}

#[cfg(test)]
#[test]
fn rp2350_system_info_validates_length_and_flags() -> Result<()> {
    let response: Vec<_> = [4u32, 1, 0, 0x1020_3040, 0x5060_7080]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    assert_eq!(
        decode_rp2350_info::<3>(&response, 1)?,
        [0, 0x1020_3040, 0x5060_7080]
    );
    assert!(decode_rp2350_info::<3>(&response, 2).is_err());
    assert!(decode_rp2350_info::<3>(&response[..16], 1).is_err());
    Ok(())
}

pub(super) fn mcu_info(
    target: &Device,
    allow_reset: bool,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    ensure!(
        target.boot_ready(crate::boards::Protocol::Picoboot),
        "Select a PICOBOOT ROM endpoint"
    );
    let mut pico = open(target)?;
    let conn = pico.connection().expect("connected");
    let rp2040 = target.pid == Some(0x0003);
    let family = if rp2040 { "rp2040" } else { "rp2350" };
    report.add("controller_family", "rom_usb_descriptor", family);
    report.check_controller(family);
    job.check()?;
    report.read(
        "boot_rom_version",
        "rom_memory",
        (|| {
            let bytes = pollster::block_on(Connection::read(conn, 0x10, 4))?;
            let [b'M', b'u', _, version] = bytes.as_slice() else {
                anyhow::bail!("ROM version header was not available")
            };
            Ok(*version)
        })(),
    );
    job.check()?;
    if rp2040 {
        let hardware = if allow_reset {
            let exclusive = pollster::block_on(conn.set_exclusive_access(Access::Exclusive));
            exclusive.map_err(anyhow::Error::from).and_then(|()| {
                let result = rp2040_hardware(conn);
                let xip = pollster::block_on(conn.enter_xip());
                let release = pollster::block_on(conn.set_exclusive_access(Access::NotExclusive));
                if release.is_err() {
                    pollster::block_on(conn.reset_interface())
                        .context("Could not release exclusive PICOBOOT access")?;
                }
                xip.context("Could not restore standard XIP access")?;
                result
            })
        } else {
            Err(anyhow!(
                "Reading these fields requires the temporary PICOBOOT RAM helper. Remove --no-reset to allow the read"
            ))
        };
        match hardware {
            Ok(data) => {
                report.add(
                    "device_id",
                    "chip_register",
                    format!("0x{:08x}", data.chip_id),
                );
                report.add("revision", "chip_register", data.chip_id >> 28);
                report.read(
                    "flash_jedec_id",
                    "external_flash",
                    data.jedec
                        .map(|bytes| hex(&bytes))
                        .context("External flash did not return a valid JEDEC ID"),
                );
                report.read(
                    "flash_capacity_bytes",
                    "external_flash",
                    data.capacity().context("Unknown JEDEC flash capacity"),
                );
            }
            Err(error) => {
                for key in [
                    "device_id",
                    "revision",
                    "flash_jedec_id",
                    "flash_capacity_bytes",
                ] {
                    report.missing(key, format!("{error:#}"));
                }
            }
        }
        return Ok(());
    }

    match rp2350_info(conn, 0x01) {
        Ok([package, low, high]) => {
            report.add("package_code", "rom_response", package);
            report.add("unique_id", "rom_response", format!("{high:08x}{low:08x}"));
        }
        Err(error) => {
            for key in ["package_code", "unique_id"] {
                report.missing(key, format!("{error:#}"));
            }
        }
    }
    job.check()?;
    report.read(
        "cpu",
        "rom_response",
        rp2350_info(conn, 0x04).map(|[word]| if word & 1 == 0 { "Arm" } else { "RISC-V" }),
    );
    job.check()?;
    report.read("boot_status", "rom_response", rp2350_info(conn, 0x40).map(|[info, diagnostic, _, _]| {
        serde_json::json!({"info": format!("0x{info:08x}"), "diagnostics": format!("0x{diagnostic:08x}")})
    }));
    job.check()?;
    report.read(
        "critical_status",
        "rom_response",
        rp2350_info(conn, 0x02).map(|[word]| format!("0x{word:08x}")),
    );
    job.check()?;
    match rp2350_provisioned_flash(conn)
        .and_then(|value| value.context("Flash information is not provisioned in OTP"))
    {
        Ok(info) => {
            report.add(
                "provisioned_flash_info",
                "factory_otp",
                format!("0x{info:04x}"),
            );
            report.read(
                "provisioned_flash_capacity_bytes",
                "factory_otp",
                rp2350_single_flash_capacity(info),
            );
        }
        Err(error) => report.missing("provisioned_flash_capacity_bytes", format!("{error:#}")),
    }
    Ok(())
}

fn check_family(board: &Board, target: &Device) -> Result<()> {
    ensure!(
        target.boot_ready(crate::boards::Protocol::Picoboot),
        "Select a Pico ROM USB device"
    );
    ensure!(
        matches!(
            (board.mcu.as_str(), target.pid),
            ("rp2040", Some(0x0003)) | ("rp2350", Some(0x000f))
        ),
        "Pico ROM family does not match the board"
    );
    Ok(())
}

pub(super) fn extract(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Vec<u8>> {
    check_family(board, target)?;
    let mut pico = open(target)?;
    let conn = pico.connection().expect("connected");
    pollster::block_on(conn.reset_interface())?;
    pollster::block_on(conn.set_exclusive_access(Access::Exclusive))?;
    let result = (|| {
        let capacity = if board.mcu == "rp2350" {
            rp2350_capacity(conn)?
        } else {
            rp2040_capacity(conn)?
        };
        ensure!(
            capacity.is_none_or(|size| board.flash_end - board.controller().flash_start <= size),
            "The profile range exceeds the installed Pico flash capacity"
        );
        pollster::block_on(conn.enter_xip())?;
        super::extract::read_range(
            board.flash_start..board.flash_end,
            16384,
            job,
            |address, data, _| {
                let bytes = pollster::block_on(conn.flash_read(address, data.len() as u32))?;
                ensure!(bytes.len() == data.len(), "Short PICOBOOT flash read");
                data.copy_from_slice(&bytes);
                Ok(())
            },
        )
    })();
    let released = pollster::block_on(conn.reset_interface());
    let data = result?;
    released.context("Could not release the PICOBOOT interface")?;
    Ok(data)
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    check_family(plan.board, target)?;
    let mut pico = open(target)?;
    let conn = pico.connection().expect("connected");
    pollster::block_on(conn.reset_interface())?;
    pollster::block_on(conn.set_exclusive_access(Access::ExclusiveAndEject))?;
    job.evidence.chip_identity = Some(format!(
        "{} (ROM USB family; flash capacity uses selected board profile)",
        plan.board.mcu
    ));
    if let Some(mode) = plan.erase_only {
        let result = (|| -> Result<()> {
            let rp2350 = plan.board.mcu == "rp2350";
            let capacity = match if rp2350 {
                rp2350_capacity(conn)
            } else {
                rp2040_capacity(conn)
            } {
                Ok(capacity) => capacity,
                Err(error) if !rp2350 && mode == super::EraseMode::Application => {
                    pollster::block_on(conn.reset_interface())?;
                    pollster::block_on(conn.set_exclusive_access(Access::ExclusiveAndEject))?;
                    job.emit(
                    Stage::Connecting,
                    format!(
                        "Flash capacity unavailable; verifying the selected board range: {error:#}"
                    ),
                    None,
                );
                    None
                }
                Err(error) => {
                    return Err(error).context("Could not confirm physical flash capacity");
                }
            };
            let declared = plan.board.flash_end - plan.board.flash_start;
            if let Some(capacity) = capacity {
                ensure!(
                    capacity == declared,
                    "Pico flash capacity does not match the selected board profile"
                );
            }
            ensure!(
                mode != super::EraseMode::Full || capacity.is_some(),
                "Physical flash capacity could not be confirmed. Use application erase for the selected board's declared flash range."
            );
            job.evidence.physical_flash_capacity = capacity;
            erase_flash(conn, &plan.erase_range(capacity)?, job)
        })();
        // Release exclusive access and keep the ROM running; never boot the application.
        let release = pollster::block_on(conn.reset_interface());
        result?;
        release.context("Flash is blank but PICOBOOT interface cleanup failed")?;
        return Ok(Verification::Verified);
    }
    let capacity = if plan.board.mcu == "rp2350" {
        rp2350_capacity(conn)?
    } else {
        rp2040_capacity(conn)?
    };
    if let Some(capacity) = capacity {
        ensure!(
            plan.board.flash_end - plan.board.controller().flash_start <= capacity,
            "Selected Pico flash range exceeds physical capacity"
        );
        job.confirm_identity("pico-capacity", &capacity.to_le_bytes())?;
        job.evidence.physical_flash_capacity = Some(capacity);
    }
    let result = program(conn, plan.board, &plan.firmware.segments, job);
    if result.is_err() {
        // Restore the ROM interface after failure, leaving the application stopped.
        let _ = pollster::block_on(conn.reset_interface());
    }
    result?;
    job.check()?;
    job.emit(Stage::Restarting, "Starting Pico firmware", Some(1.0));
    pollster::block_on(conn.reboot(Duration::from_millis(200)))?;
    job.evidence.restart_requested = true;
    Ok(Verification::Verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::{Cancel, Evidence};

    #[test]
    fn a_stalled_application_reset_can_fall_back_to_bootsel() -> Result<()> {
        assert!(check_reset_transfer(
            RESET_REQUEST_BOOTSEL,
            Err(TransferError::Stall)
        )?);
        assert!(!check_reset_transfer(
            RESET_REQUEST_FLASH,
            Err(TransferError::Stall)
        )?);
        assert!(check_reset_transfer(RESET_REQUEST_FLASH, Ok(()))?);
        assert!(check_reset_transfer(
            RESET_REQUEST_FLASH,
            Err(TransferError::Disconnected)
        )?);
        assert!(check_reset_transfer(RESET_REQUEST_FLASH, Err(TransferError::Fault)).is_err());
        assert!(check_reset_transfer(RESET_REQUEST_BOOTSEL, Err(TransferError::Fault)).is_err());
        Ok(())
    }

    #[test]
    fn usb_async_syscalls_can_run_without_a_tokio_runtime() {
        // Enumeration is read-only. Even a host that denies USB access must
        // return an error rather than panic about a missing async runtime.
        let _ = pollster::block_on(nusb::list_devices());
    }

    struct Memory {
        bytes: Vec<u8>,
        erased: Vec<u32>,
        reads: usize,
        fail_read: Option<usize>,
        corrupt: bool,
    }
    impl FlashIo for Memory {
        fn read(&mut self, address: u32, length: u32) -> Result<Vec<u8>> {
            self.reads += 1;
            ensure!(self.fail_read != Some(self.reads), "read failed");
            let start = (address - 0x1000_0000) as usize;
            Ok(self.bytes[start..start + length as usize].to_vec())
        }
        fn erase(&mut self, address: u32, length: u32) -> Result<()> {
            assert_eq!(address % 4096, 0);
            assert!(length.is_multiple_of(4096));
            self.erased.push(address);
            let start = (address - 0x1000_0000) as usize;
            self.bytes[start..start + length as usize].fill(0xff);
            Ok(())
        }
        fn write(&mut self, address: u32, bytes: &[u8]) -> Result<()> {
            assert_eq!(address % 256, 0);
            assert_eq!(bytes.len(), 256);
            let start = (address - 0x1000_0000) as usize;
            self.bytes[start..start + bytes.len()].copy_from_slice(bytes);
            if self.corrupt {
                self.bytes[start] ^= 1;
            }
            Ok(())
        }
    }

    fn memory() -> Memory {
        Memory {
            bytes: vec![0xa5; 12288],
            erased: Vec::new(),
            reads: 0,
            fail_read: None,
            corrupt: false,
        }
    }

    #[test]
    fn progress_stays_measured_across_sectors_until_verified() -> Result<()> {
        let board = crate::boards::get("pico")?;
        let cancel = Cancel::default();
        let mut io = memory();
        let sectors = 32;
        io.bytes.resize(sectors * 4096, 0xa5);
        let image = [Segment {
            address: board.flash_start,
            data: vec![0x42; io.bytes.len()],
        }];
        // Fail the last comparison after all page writes have succeeded.
        io.fail_read = Some(sectors * 2);
        let mut updates = Vec::new();
        let mut job = Job {
            cancel: &cancel,
            progress: &mut |p| updates.push(p),
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        assert!(program(&mut io, board, &image, &mut job).is_err());
        assert_eq!(job.stage, Some(Stage::Verifying));
        assert_eq!(job.evidence.bytes_verified, ((sectors - 1) * 4096) as u64);

        // On recovery every sector already matches, including the last one.
        let mut retry = Vec::new();
        job.evidence.recovery_attempts = 1;
        job.evidence.bytes_verified = 0;
        let mut record_retry = |p| retry.push(p);
        job.progress = &mut record_retry;
        program(&mut io, board, &image, &mut job)?;
        assert_eq!(io.erased.len(), sectors);
        assert_eq!(job.evidence.bytes_verified, io.bytes.len() as u64);
        assert_eq!(updates.first().unwrap().fraction, Some(0.0));
        assert_eq!(updates.last().unwrap().fraction, Some(0.99));
        assert_eq!(retry.last().unwrap().fraction, Some(1.0));
        for events in [&updates, &retry] {
            assert!(events.len() <= 102);
            assert!(
                events
                    .windows(2)
                    .all(|pair| { pair[0].fraction.unwrap() <= pair[1].fraction.unwrap() })
            );
            let mut messages = events.iter().map(|p| &p.message).collect::<Vec<_>>();
            messages.dedup();
            assert!(messages.len() <= 2);
        }
        Ok(())
    }

    #[test]
    fn retry_uses_original_preserved_bytes_and_skips_a_completed_sector() -> Result<()> {
        let cancel = Cancel::default();
        let mut progress = |_| {};
        let mut job = Job {
            cancel: &cancel,
            progress: &mut progress,
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let image = [
            Segment {
                address: 0x1000_0100,
                data: vec![0x42; 256],
            },
            Segment {
                address: 0x1000_2100,
                data: vec![0x24; 256],
            },
        ];
        let mut io = memory();
        // Two preservation reads, one successful verify, then a link failure on verify.
        io.fail_read = Some(4);
        assert!(program(&mut io, crate::boards::get("pico")?, &image, &mut job).is_err());
        // Simulate a partially corrupted last sector, including bytes outside the image.
        io.bytes[8192..12288].fill(0xff);
        job.evidence.recovery_attempts = 1;
        job.evidence.bytes_verified = 0;
        io.fail_read = None;
        program(&mut io, crate::boards::get("pico")?, &image, &mut job)?;
        assert_eq!(io.erased, [0x1000_0000, 0x1000_2000, 0x1000_2000]);
        let mut expected = vec![0xa5; 12288];
        expected[256..512].fill(0x42);
        expected[8448..8704].fill(0x24);
        assert_eq!(io.bytes, expected);
        assert_eq!(job.evidence.bytes_verified, 8192);
        Ok(())
    }

    #[test]
    fn sparse_unaligned_updates_preserve_and_verify_whole_sectors() -> Result<()> {
        let cancel = Cancel::default();
        let mut updates = Vec::new();
        let mut job = Job {
            cancel: &cancel,
            progress: &mut |p| updates.push(p),
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let mut io = memory();
        let image = [
            Segment {
                address: 0x1000_00ff,
                data: vec![0x42; 300],
            },
            Segment {
                address: 0x1000_2003,
                data: vec![0x24; 17],
            },
        ];
        program(&mut io, crate::boards::get("pico")?, &image, &mut job)?;
        assert_eq!(io.erased, [0x1000_0000, 0x1000_2000]);
        let mut expected = vec![0xa5; 12288];
        expected[255..555].fill(0x42);
        expected[8195..8212].fill(0x24);
        assert_eq!(io.bytes, expected);
        assert_eq!(job.evidence.bytes_verified, 8192);
        assert_eq!(updates.last().unwrap().fraction, Some(1.0));
        assert!(updates.iter().filter(|p| p.stage == Stage::Writing).count() > 2);
        assert!(
            updates
                .windows(2)
                .all(|pair| { pair[0].fraction.unwrap() < pair[1].fraction.unwrap() })
        );
        Ok(())
    }

    #[test]
    fn preservation_failure_and_cancellation_precede_erase_and_corruption_fails_verification()
    -> Result<()> {
        let cancel = Cancel::default();
        let mut progress = |_| {};
        let mut job = Job {
            cancel: &cancel,
            progress: &mut progress,
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let image = [Segment {
            address: 0x1000_0000,
            data: vec![0x42; 4097],
        }];
        let mut io = memory();
        io.fail_read = Some(2);
        assert!(program(&mut io, crate::boards::get("pico")?, &image, &mut job).is_err());
        assert!(io.erased.is_empty() && !job.changed);
        cancel.request();
        assert!(program(&mut io, crate::boards::get("pico")?, &image, &mut job).is_err());
        assert!(io.erased.is_empty() && !job.changed);
        let cancel = Cancel::default();
        job.cancel = &cancel;
        let mut io = memory();
        io.corrupt = true;
        assert!(
            program(&mut io, crate::boards::get("pico")?, &image, &mut job)
                .unwrap_err()
                .to_string()
                .contains("verification failed")
        );
        assert!(job.changed);
        assert_eq!(job.evidence.bytes_verified, 0);
        Ok(())
    }

    #[test]
    fn erase_requires_readback_of_the_entire_selected_range() -> Result<()> {
        let mut io = memory();
        let cancel = super::super::Cancel::default();
        let mut progress = |_| {};
        let mut job = Job {
            cancel: &cancel,
            progress: &mut progress,
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let range = crate::firmware::Range {
            start: 0x1000_0000,
            end: 0x1000_2000,
        };
        let untouched = io.bytes[8192..].to_vec();
        erase_flash(&mut io, &range, &mut job)?;
        assert!(io.bytes[..8192].iter().all(|&b| b == 0xff));
        assert_eq!(io.bytes[8192..], untouched);
        assert_eq!(job.evidence.bytes_verified, 8192);
        let mut io = memory();
        io.fail_read = Some(2);
        job.evidence.bytes_verified = 0;
        assert!(erase_flash(&mut io, &range, &mut job).is_err());
        assert_eq!(job.evidence.bytes_verified, 4096);
        Ok(())
    }
}
