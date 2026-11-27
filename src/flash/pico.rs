//! Direct ROM PICOBOOT transport; no mounted drive or external executable.
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use nusb::{
    MaybeFuture,
    transfer::{ControlOut, ControlType, Recipient},
};
use picoboot::{Access, Connection, Picoboot, PicobootCmd, PicobootCmdId};
use picoboot_nusb::UsbDevice;

use super::{Job, Prepared, Stage, Verification};
use crate::{boards::Board, devices::Device, firmware::Segment};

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
    let usb = pollster::block_on(UsbDevice::new(selected_info(target)?))
        .context("Could not open PICOBOOT; check USB permissions / the PICOBOOT interface's WinUSB driver (afk guide permissions)")?;
    let mut pico = Picoboot::new(usb)?;
    pollster::block_on(pico.connect())?;
    Ok(pico)
}

/// Pico SDK reset interface, also implemented by AFK's RP blink firmware.
pub(super) fn request_bootsel(target: &Device) -> Result<()> {
    request_reset(target, 1)
}

pub(super) fn request_flash_boot(target: &Device) -> Result<()> {
    request_reset(target, 2)
}

fn request_reset(target: &Device, request: u8) -> Result<()> {
    let number = target
        .pico_reset_interface
        .context("No Pico USB reset interface")?;
    let device = selected_info(target)?.open().wait()?;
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
        .context("Could not claim Pico reset interface; check USB permissions / WinUSB binding")?;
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
    // Some SDK firmware disconnects before the control ACK. BOOTSEL callers
    // still wait for a ROM device at the selected physical USB location.
    if !matches!(result, Err(nusb::transfer::TransferError::Disconnected)) {
        result.context("Pico USB reset request failed")?;
    }
    Ok(())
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
    let mut desired = Vec::with_capacity(sectors.len());
    for (_, range) in sectors {
        job.check()?;
        job.emit(
            Stage::Connecting,
            "Reading Pico sectors to preserve existing data",
            None,
        );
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
    }
    for (index, sector) in desired.iter().enumerate() {
        job.check()?;
        job.emit(
            Stage::Erasing,
            format!("Erasing Pico sector at 0x{:08x}", sector.address),
            Some(index as f64 / desired.len() as f64),
        );
        job.mutate()?;
        io.erase(sector.address, sector.data.len() as u32)?;
        job.emit(Stage::Writing, "Writing Pico flash", None);
        for (page, bytes) in sector.data.chunks(256).enumerate() {
            job.check()?;
            io.write(sector.address + (page * 256) as u32, bytes)?;
        }
        job.emit(
            Stage::Verifying,
            "Comparing Pico flash, including preserved bytes",
            None,
        );
        job.check()?;
        let actual = io.read(sector.address, sector.data.len() as u32)?;
        ensure!(
            actual == sector.data,
            "Pico flash verification failed in sector 0x{:08x}",
            sector.address
        );
        job.evidence.bytes_verified += actual.len() as u64;
    }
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
    Ok(Some(4096 << size))
}

fn rp2040_capacity(conn: &mut Connection) -> Result<Option<u32>> {
    // Same XIP SRAM window used by picotool's RP2040 flash-ID helper. Only the
    // helper and its eight result bytes are written, and only in volatile RAM.
    const RAM: u32 = 0x1500_0000;
    const CODE: &[u8] = include_bytes!("../../resources/pico/rp2040-jedec.bin");
    pollster::block_on(conn.exit_xip())?;
    pollster::block_on(conn.write(RAM, CODE))?;
    let mut args = [0; 16];
    args[..4].copy_from_slice(&RAM.to_le_bytes());
    pollster::block_on(conn.send_cmd(PicobootCmd::new(PicobootCmdId::Exec, 4, 0, args), None))?;
    let result = pollster::block_on(Connection::read(conn, RAM + CODE.len() as u32 - 8, 8))?;
    let Ok(result) = <[u8; 8]>::try_from(result) else {
        anyhow::bail!("Incomplete RP2040 flash identification reply");
    };
    if result[4] != 1
        || matches!(result[1], 0 | 0x7f | 0xff)
        || matches!(result[2], 0 | 0xff)
        || !(18..=24).contains(&result[3])
    {
        return Ok(None);
    }
    Ok(Some(1 << result[3]))
}

pub(super) fn inspect(target: &Device) -> Result<Option<String>> {
    let mut pico = open(target)?;
    if target.pid != Some(0x000f) {
        return Ok(None);
    }
    let conn = pico.connection().expect("connected");
    let mut args = [0; 16];
    args[0] = 1; // PICOBOOT_GET_INFO_SYS
    args[4] = 1; // SYS_INFO_CHIP_INFO
    let response = pollster::block_on(
        conn.send_cmd(PicobootCmd::new(PicobootCmdId::GetInfo, 16, 20, args), None),
    )?;
    let data: [u8; 20] = response
        .try_into()
        .map_err(|_| anyhow!("Incomplete RP2350 chip information"))?;
    let word = |n: usize| u32::from_le_bytes(data[n * 4..n * 4 + 4].try_into().expect("word"));
    ensure!(
        word(0) >= 4 && word(1) & 1 == 1,
        "The RP2350 ROM did not supply a chip ID"
    );
    Ok(Some(format!("{:08x}{:08x}", word(4), word(3))))
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    ensure!(
        target.boot_ready(crate::boards::Protocol::Picoboot),
        "Select a Pico ROM USB device"
    );
    ensure!(
        matches!(
            (plan.board.mcu.as_str(), target.pid),
            ("rp2040", Some(0x0003)) | ("rp2350", Some(0x000f))
        ),
        "Pico ROM family does not match the board"
    );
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
    fn sparse_unaligned_updates_preserve_and_verify_whole_sectors() -> Result<()> {
        let cancel = Cancel::default();
        let mut progress = |_| {};
        let mut job = Job {
            cancel: &cancel,
            progress: &mut progress,
            changed: false,
            stage: None,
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
