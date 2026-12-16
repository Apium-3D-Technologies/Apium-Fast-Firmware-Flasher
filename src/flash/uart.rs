use std::collections::BTreeSet;
use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serialport::{Parity, SerialPort};
use stm32_uart_loader::protocol::{Command, MAX_CHUNK, UART_ACK, UART_DISC, UART_NACK};

use super::mcu_info::{self, Report};
use super::{Erase, Job, Prepared, Stage, Verification};
use crate::{boards::Board, devices::Device};

const RESPONSE_TIMEOUT: Duration = Duration::from_millis(550);
const ERASE_TIMEOUT: Duration = Duration::from_secs(45);

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let port = target
        .serial_path()?
        .to_str()
        .context("Unsupported serial port name")?;
    let baud = plan.settings.baud.unwrap_or(plan.board.baud[0]);
    let mut port = serialport::new(port, baud)
        .parity(Parity::Even)
        .dtr_on_open(false)
        .timeout(RESPONSE_TIMEOUT)
        .open()
        .context("Could not open the STM32 serial port. Run `fff guide permissions`.")
        .map_err(|error| {
            crate::diagnostics::device_access_error(
                error,
                crate::devices::AccessTransport::Serial,
                Some(std::path::Path::new(port)),
            )
        })?;
    let timeout = plan.settings.wait.map(|duration| Instant::now() + duration);

    loop {
        job.check()?;
        port.clear(serialport::ClearBuffer::Input)?;
        port.write_all(&[UART_DISC])?;
        match ack(port.as_mut()) {
            Ok(()) => break,
            Err(error) if timeout.is_none_or(|end| Instant::now() >= end) => {
                return Err(error).context(plan.board.instructions.clone());
            }
            Err(_) => {
                job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
                job.wait()?;
            }
        }
    }

    let (_, commands) = get_commands(port.as_mut())?;
    for needed in [Command::ReadMemory, Command::GetId]
        .into_iter()
        .chain((plan.erase_only.is_none()).then_some(Command::WriteMemory))
    {
        ensure!(
            commands.contains(&(needed as u8)),
            "STM32 ROM lacks a command required for verified flashing."
        );
    }

    let identity = read_id(port.as_mut())?;
    ensure!(
        plan.board.controller().chip_id == Some(identity),
        "STM32 ID 0x{identity:04x} does not match {}.",
        plan.board.name
    );

    job.evidence.chip_identity = Some(format!("STM32 ID 0x{identity:04x}"));
    let size_address = if plan.board.mcu.starts_with("stm32f103") {
        0x1fff_f7e0
    } else {
        0x1fff_7a22
    };
    let mut capacity = [0; 2];
    read_memory(port.as_mut(), size_address, &mut capacity, job)
        .context("Could not verify controller flash capacity before erase")?;
    ensure!(
        u32::from(u16::from_le_bytes(capacity)) * 1024 == plan.board.controller().flash_size,
        "Detected flash capacity does not match the selected profile"
    );
    let uid_address = if plan.board.mcu.starts_with("stm32f103") {
        0x1fff_f7e8
    } else {
        0x1fff_7a10
    };
    let mut identity_bytes = vec![0; 12];
    read_memory(port.as_mut(), uid_address, &mut identity_bytes, job)?;
    identity_bytes.extend(capacity);
    job.confirm_identity("uart-identity", &identity_bytes)?;
    if plan.erase_only.is_some() {
        let extended = commands.contains(&(Command::ExtendedErase as u8));
        ensure!(
            extended || commands.contains(&(Command::Erase as u8)),
            "STM32 ROM has no erase command"
        );
        let sectors = plan.erase_sectors()?;
        // Erase individual units to honor cancellation and never round into a bootloader.
        let total = super::progress::sector_bytes(&sectors);
        for (index, (id, _)) in sectors.iter().enumerate() {
            job.mutate()?;
            job.emit(
                Stage::Erasing,
                "Erasing STM32 flash",
                Some(index as f64 / sectors.len() as f64),
            );
            erase(port.as_mut(), extended, Erase::Page, &BTreeSet::from([*id]))?;
        }
        for (_, range) in sectors {
            let mut address = range.start;
            while address < range.end {
                let size = (range.end - address).min(MAX_CHUNK as u32) as usize;
                let mut data = vec![0; size];
                read_memory(port.as_mut(), address, &mut data, job)?;
                super::erase::verify_blank(address, &data)?;
                address += size as u32;
                job.evidence.bytes_verified += size as u64;
                job.checking_blank(total);
            }
        }
        job.evidence.verification_method = Some("blank-readback".into());
        return Ok(Verification::Verified);
    }
    let sectors = plan.board.controller().touched_sectors(
        &plan.firmware.segments,
        plan.board.flash_start,
        plan.board.flash_end,
    )?;
    let segments = if let Some(cached) = job.prepared("uart") {
        cached
    } else {
        let mut segments = Vec::new();
        if plan.settings.erase == super::Erase::Page {
            let total = super::progress::sector_bytes(&sectors);
            let mut read = 0;
            job.preserving(read, total);
            for (_, range) in &sectors {
                let mut original = vec![0; (range.end - range.start) as usize];
                for (index, chunk) in original.chunks_mut(MAX_CHUNK).enumerate() {
                    read_memory(
                        port.as_mut(),
                        range.start + (index * MAX_CHUNK) as u32,
                        chunk,
                        job,
                    )?;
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
            segments = plan.firmware.segments.clone();
        }
        job.remember("uart", &segments);
        segments
    };
    let sector_ids = sectors.iter().map(|(id, _)| *id).collect();
    let extended = commands.contains(&(Command::ExtendedErase as u8));
    ensure!(
        extended || commands.contains(&(Command::Erase as u8)),
        "STM32 ROM does not advertise an erase command."
    );

    let mut already_written = job.evidence.recovery_attempts > 0
        && (plan.settings.erase == Erase::Page
            || crate::controllers::covers(
                &segments,
                &crate::firmware::Range {
                    start: plan.board.controller().flash_start,
                    end: plan.board.controller().end(),
                },
            )?);
    if already_written {
        for segment in &segments {
            let mut actual = vec![0; segment.data.len()];
            read_memory(port.as_mut(), segment.address, &mut actual, job)?;
            if actual != segment.data {
                already_written = false;
                break;
            }
        }
    }
    if !already_written {
        job.mutate()?;
        job.emit(Stage::Erasing, "Erasing STM32 flash", None);
        erase(port.as_mut(), extended, plan.settings.erase, &sector_ids)?;
    }

    let total: usize = segments.iter().map(|segment| segment.data.len()).sum();
    let mut written = 0;
    for segment in &segments {
        if already_written {
            break;
        }
        for (index, data) in segment.data.chunks(MAX_CHUNK).enumerate() {
            job.check()?;
            let at = segment.address + (index * MAX_CHUNK) as u32;
            send_command(port.as_mut(), Command::WriteMemory)?;
            send_address(port.as_mut(), at)?;
            let length = data.len().next_multiple_of(4);
            let mut packet = vec![(length - 1) as u8];
            packet.extend_from_slice(data);
            packet.resize(1 + length, 0xff);
            send_checksum(port.as_mut(), &packet)?;
            written += data.len();
            job.emit(
                Stage::Writing,
                "Writing STM32 flash",
                Some(written as f64 / total as f64),
            );
        }
    }

    let mut checked = 0;
    let mut buffer = [0; MAX_CHUNK];
    for segment in &segments {
        for (index, expected) in segment.data.chunks(MAX_CHUNK).enumerate() {
            job.check()?;
            let at = segment.address + (index * MAX_CHUNK) as u32;
            send_command(port.as_mut(), Command::ReadMemory)?;
            send_address(port.as_mut(), at)?;
            let length = (expected.len() - 1) as u8;
            port.write_all(&[length, !length])?;
            ack(port.as_mut())?;
            let found = &mut buffer[..expected.len()];
            port.read_exact(found)?;
            ensure!(
                found == expected,
                "STM32 verification mismatch at 0x{at:08x}."
            );
            checked += expected.len();
            job.emit(
                Stage::Verifying,
                "Verifying STM32 flash",
                Some(checked as f64 / total as f64),
            );
        }
    }

    job.evidence.verification_method = Some("readback".into());
    job.evidence.bytes_verified = checked as u64;
    let mut vectors = [0; 8];
    read_memory(port.as_mut(), plan.board.flash_start, &mut vectors, job)?;
    let bootable = plan
        .board
        .controller()
        .validate_boot_vectors(&vectors, plan.board.flash_start, plan.board.flash_end)
        .is_ok();
    if commands.contains(&(Command::Go as u8)) && bootable {
        job.emit(Stage::Restarting, "Starting STM32 application", None);
        job.evidence.restart_requested = true;
        send_command(port.as_mut(), Command::Go)?;
        send_address(port.as_mut(), plan.board.flash_start)?;
    } else {
        job.emit(
            Stage::Restarting,
            if bootable {
                "Flash verified; clear BOOT0 and reset to start the application."
            } else {
                "Flash verified; no valid application vectors. Staying in the bootloader."
            },
            None,
        );
    }
    Ok(Verification::Verified)
}

fn read_byte<T: Read + Write + ?Sized>(port: &mut T) -> Result<u8> {
    let mut value = [0];
    port.read_exact(&mut value)?;
    Ok(value[0])
}

fn ack<T: Read + Write + ?Sized>(port: &mut T) -> Result<()> {
    match read_byte(port)? {
        UART_ACK => Ok(()),
        UART_NACK => bail!("The STM32 bootloader rejected a command."),
        value => bail!("Unexpected STM32 bootloader reply 0x{value:02x}."),
    }
}

fn send_command<T: Read + Write + ?Sized>(port: &mut T, command: Command) -> Result<()> {
    let command = command as u8;
    port.write_all(&[command, !command])?;
    ack(port)
}

fn get_commands(port: &mut (impl Read + Write + ?Sized)) -> Result<(u8, Vec<u8>)> {
    send_command(port, Command::Get)?;
    let count = read_byte(port)?;
    let version = read_byte(port)?;
    let mut commands = vec![0; usize::from(count)];
    port.read_exact(&mut commands)?;
    ack(port)?;
    Ok((version, commands))
}

fn read_id(port: &mut (impl Read + Write + ?Sized)) -> Result<u16> {
    send_command(port, Command::GetId)?;
    ensure!(
        read_byte(port)? == 1,
        "Unsupported STM32 device identification response"
    );
    let mut identity = [0; 2];
    port.read_exact(&mut identity)?;
    ack(port)?;
    Ok(u16::from_be_bytes(identity))
}

pub(super) fn inspect(target: &Device, baud: u32, job: &Job<'_>) -> Result<(u16, Option<u32>)> {
    let mut port = open_rom(target, baud)?;
    let id = read_id(port.as_mut())?;
    let controller = crate::boards::all()
        .iter()
        .map(|board| board.controller())
        .find(|controller| controller.chip_id == Some(id));
    let capacity = controller.and_then(|controller| {
        let address = if controller.id.starts_with("stm32f103") {
            0x1fff_f7e0
        } else {
            0x1fff_7a22
        };
        let mut bytes = [0; 2];
        read_memory(port.as_mut(), address, &mut bytes, job).ok()?;
        let size = u16::from_le_bytes(bytes);
        (size != 0 && size != u16::MAX).then(|| u32::from(size) * 1024)
    });
    job.check()?;
    Ok((id, capacity))
}

fn open_rom(target: &Device, baud: u32) -> Result<Box<dyn SerialPort>> {
    let name = target
        .serial_path()?
        .to_str()
        .context("Unsupported serial port name")?;
    let mut port = serialport::new(name, baud)
        .parity(Parity::Even)
        .dtr_on_open(false)
        .timeout(RESPONSE_TIMEOUT)
        .open()?;
    port.clear(serialport::ClearBuffer::Input)?;
    port.write_all(&[UART_DISC])?;
    ack(port.as_mut()).context("STM32 ROM did not answer. Enter ROM mode with BOOT0 and RESET.")?;
    Ok(port)
}

pub(super) fn extract(
    board: &Board,
    target: &Device,
    baud: Option<u32>,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    let mut port = open_rom(target, baud.unwrap_or(board.baud[0]))?;
    let (_, commands) = get_commands(port.as_mut())?;
    ensure!(
        [Command::GetId, Command::ReadMemory]
            .into_iter()
            .all(|command| commands.contains(&(command as u8))),
        "STM32 ROM does not provide flash readback"
    );
    let controller = board.controller();
    let identity = read_id(port.as_mut())?;
    ensure!(
        controller.chip_id == Some(identity),
        "STM32 identity does not match {}",
        board.name
    );
    let size_address = if controller.id.starts_with("stm32f103") {
        0x1fff_f7e0
    } else {
        0x1fff_7a22
    };
    let mut capacity = [0; 2];
    read_memory(port.as_mut(), size_address, &mut capacity, job)?;
    ensure!(
        u32::from(u16::from_le_bytes(capacity)) * 1024 == controller.flash_size,
        "Detected flash capacity does not match the selected profile"
    );
    super::extract::read_range(
        board.flash_start..board.flash_end,
        4096,
        job,
        |address, data, job| read_memory(port.as_mut(), address, data, job),
    )
}

pub(super) fn mcu_info(
    target: &Device,
    baud: u32,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    let mut port = open_rom(target, baud)?;
    inspect_rom(port.as_mut(), job, report)
}

fn inspect_rom(
    port: &mut (impl Read + Write + ?Sized),
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    const SOURCE: &str = "rom_response";
    let (version, commands) = get_commands(port)?;
    report.add(
        "bootloader_version",
        SOURCE,
        format!("{}.{}", version >> 4, version & 15),
    );
    report.add(
        "bootloader_commands",
        SOURCE,
        commands
            .iter()
            .map(|code| format!("0x{code:02x}"))
            .collect::<Vec<_>>(),
    );
    job.check()?;
    let identity = if commands.contains(&(Command::GetId as u8)) {
        read_id(port)
    } else {
        Err(anyhow::anyhow!(
            "GET ID is absent from the ROM command list"
        ))
    };
    if let Ok(identity) = identity {
        mcu_info::stm32_identity(report, identity, SOURCE);
        if commands.contains(&(Command::ReadMemory as u8)) {
            job.check()?;
            let mut word = [0; 4];
            report.read(
                "revision",
                "chip_register",
                read_memory(port, mcu_info::STM32_DBG_ID, &mut word, job).and_then(|()| {
                    let word = u32::from_le_bytes(word);
                    ensure!(
                        word & 0xfff == u32::from(identity),
                        "Debug ID register does not match the ROM device ID"
                    );
                    Ok(mcu_info::stm32_revision(word))
                }),
            );
            return mcu_info::stm32_registers(report, identity, job, |address, bytes| {
                read_memory(port, address, bytes, job)
            });
        }
    } else {
        report.read("device_id", SOURCE, identity);
    }
    for key in [
        "revision",
        "flash_capacity_bytes",
        "unique_id",
        "readout_protection",
    ] {
        report.missing(
            key,
            "The ROM must supply a device ID and support READ MEMORY",
        );
    }
    Ok(())
}

fn send_checksum<T: Read + Write + ?Sized>(port: &mut T, data: &[u8]) -> Result<()> {
    let mut packet = Vec::with_capacity(data.len() + 1);
    packet.extend_from_slice(data);
    packet.push(data.iter().fold(0, |checksum, &byte| checksum ^ byte));
    port.write_all(&packet)?;
    ack(port)
}

fn send_address<T: Read + Write + ?Sized>(port: &mut T, address: u32) -> Result<()> {
    send_checksum(port, &address.to_be_bytes())
}

fn erase(
    port: &mut dyn SerialPort,
    extended: bool,
    mode: Erase,
    sectors: &BTreeSet<u16>,
) -> Result<()> {
    let mut payload = match (extended, mode) {
        (true, Erase::Chip) => vec![0xff, 0xff],
        (false, Erase::Chip) => vec![0xff, 0x00],
        (true, Erase::Page) => {
            let mut result = ((sectors.len() - 1) as u16).to_be_bytes().to_vec();
            for index in sectors {
                result.extend_from_slice(&index.to_be_bytes());
            }
            result
        }
        (false, Erase::Page) => {
            let mut result = vec![(sectors.len() - 1) as u8];
            result.extend(sectors.iter().map(|index| *index as u8));
            result
        }
    };
    if extended || mode != Erase::Chip {
        payload.push(payload.iter().fold(0, |checksum, &byte| checksum ^ byte));
    }
    send_command(
        port,
        if extended {
            Command::ExtendedErase
        } else {
            Command::Erase
        },
    )?;
    port.set_timeout(ERASE_TIMEOUT)?;
    port.write_all(&payload)?;
    let result = ack(port);
    port.set_timeout(RESPONSE_TIMEOUT)?;
    result
}

fn read_memory(
    port: &mut (impl Read + Write + ?Sized),
    address: u32,
    bytes: &mut [u8],
    job: &Job<'_>,
) -> Result<()> {
    for (index, chunk) in bytes.chunks_mut(MAX_CHUNK).enumerate() {
        job.check()?;
        send_command(port, Command::ReadMemory)?;
        send_address(port, address + (index * MAX_CHUNK) as u32)?;
        let count = (chunk.len() - 1) as u8;
        port.write_all(&[count, !count])?;
        ack(port)?;
        port.read_exact(chunk)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Wire {
        replies: std::io::Cursor<Vec<u8>>,
        writes: Vec<u8>,
    }
    impl Read for Wire {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.replies.read(b)
        }
    }
    impl Write for Wire {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let count = b.len().min(1);
            self.writes.extend_from_slice(&b[..count]);
            Ok(count)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn commands_reject_nack_bad_ack_and_truncated_replies() {
        for replies in [vec![UART_NACK], vec![0], vec![]] {
            let mut wire = Wire {
                replies: std::io::Cursor::new(replies),
                writes: Vec::new(),
            };
            assert!(send_command(&mut wire, Command::GetId).is_err());
            assert_eq!(wire.writes, [Command::GetId as u8, !(Command::GetId as u8)]);
        }
    }
    #[test]
    fn address_checksum_and_short_reads_are_checked() {
        let mut wire = Wire {
            replies: std::io::Cursor::new(vec![UART_ACK]),
            writes: Vec::new(),
        };
        send_address(&mut wire, 0x08000000).unwrap();
        assert_eq!(wire.writes, [8, 0, 0, 0, 8]);
        assert!(ack(&mut wire).is_err());
    }

    #[test]
    fn mcu_info_preserves_rom_readings_after_register_denial() -> Result<()> {
        let mut wire = Wire {
            replies: std::io::Cursor::new(vec![
                UART_ACK, 3, 0x31, 0x00, 0x02, 0x11, UART_ACK, UART_ACK, 1, 0x04, 0x31, UART_ACK,
                UART_ACK, UART_NACK, // Debug register rejected.
                UART_ACK, UART_ACK, UART_ACK, 0, 2, // 512 KiB flash size.
                UART_ACK, UART_NACK, UART_ACK, UART_NACK,
            ]),
            writes: Vec::new(),
        };
        let job = Job {
            cancel: &super::super::Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut report = Report::new(&Device::default(), crate::boards::Protocol::Stm32Uart, None);
        inspect_rom(&mut wire, &job, &mut report)?;
        let json = serde_json::to_value(report)?;
        assert_eq!(json["readings"]["bootloader_version"]["value"], "3.1");
        assert_eq!(json["readings"]["device_id"]["value"], "0x0431");
        assert_eq!(json["readings"]["flash_capacity_bytes"]["value"], 524_288);
        assert_eq!(json["readings"]["unique_id"]["status"], "unavailable");
        assert_eq!(
            wire.writes,
            [
                0x00, 0xff, 0x02, 0xfd, 0x11, 0xee, 0xe0, 0x04, 0x20, 0x00, 0xc4, 0x11, 0xee, 0x1f,
                0xff, 0x7a, 0x22, 0xb8, 1, 0xfe, 0x11, 0xee, 0x1f, 0xff, 0x7a, 0x10, 0x8a, 0x11,
                0xee, 0x40, 0x02, 0x3c, 0x14, 0x6a,
            ]
        );
        Ok(())
    }
}
