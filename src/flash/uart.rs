use std::{
    collections::BTreeSet,
    io::{Read, Write},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serialport::{Parity, SerialPort};
use stm32_uart_loader::protocol::{Command, MAX_CHUNK, UART_ACK, UART_DISC, UART_NACK};

use super::{Erase, Job, Prepared, Stage, Verification};
use crate::devices::Device;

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
        .context("Could not open the STM32 serial port. Run `afk guide permissions`.")?;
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

    send_command(port.as_mut(), Command::Get)?;
    let count = read_byte(port.as_mut())?;
    let mut commands = vec![0; usize::from(count) + 1];
    port.read_exact(&mut commands)?;
    ack(port.as_mut())?;
    for needed in [Command::ReadMemory, Command::WriteMemory, Command::GetId] {
        ensure!(
            commands[1..].contains(&(needed as u8)),
            "STM32 ROM lacks a command required for verified flashing."
        );
    }

    send_command(port.as_mut(), Command::GetId)?;
    ensure!(
        read_byte(port.as_mut())? == 1,
        "Unsupported STM32 device identification response."
    );
    let mut identity = [0; 2];
    port.read_exact(&mut identity)?;
    ack(port.as_mut())?;
    let identity = u16::from_be_bytes(identity);
    ensure!(
        plan.board.chip_id == Some(identity),
        "STM32 ID 0x{identity:04x} does not match {}.",
        plan.board.name
    );

    let mut sectors = BTreeSet::new();
    let mut start = 0x08000000;
    let sizes = [16384, 16384, 16384, 16384, 65536, 131072, 131072, 131072];
    for (index, size) in sizes.into_iter().enumerate() {
        let end = start + size;
        for segment in &plan.firmware.segments {
            ensure!(
                segment.address.is_multiple_of(4),
                "STM32 UART write addresses must be word-aligned."
            );
            if segment.address < end && segment.end()? > start {
                ensure!(
                    start >= plan.board.flash_start && end <= plan.board.flash_end,
                    "STM32 erase would touch a protected sector."
                );
                sectors.insert(index as u16);
            }
        }
        start = end;
    }
    let extended = commands[1..].contains(&(Command::ExtendedErase as u8));
    ensure!(
        extended || commands[1..].contains(&(Command::Erase as u8)),
        "STM32 ROM does not advertise an erase command."
    );

    job.mutate()?;
    job.emit(Stage::Erasing, "Erasing STM32 flash", None);
    erase(port.as_mut(), extended, plan.settings.erase, &sectors)?;

    let total: usize = plan
        .firmware
        .segments
        .iter()
        .map(|segment| segment.data.len())
        .sum();
    let mut written = 0;
    for segment in &plan.firmware.segments {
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
    for segment in &plan.firmware.segments {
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

    if commands[1..].contains(&(Command::Go as u8))
        && plan.firmware.segments[0].address == plan.board.flash_start
        && plan.firmware.segments[0].data.len() >= 8
    {
        job.emit(Stage::Restarting, "Starting STM32 application", None);
        send_command(port.as_mut(), Command::Go)?;
        send_address(port.as_mut(), plan.board.flash_start)?;
    } else {
        job.emit(
            Stage::Restarting,
            "Clear BOOT0 and reset the board to start the application.",
            None,
        );
    }
    Ok(Verification::Verified)
}

fn read_byte(port: &mut dyn SerialPort) -> Result<u8> {
    let mut value = [0];
    port.read_exact(&mut value)?;
    Ok(value[0])
}

fn ack(port: &mut dyn SerialPort) -> Result<()> {
    match read_byte(port)? {
        UART_ACK => Ok(()),
        UART_NACK => bail!("The STM32 bootloader rejected a command."),
        value => bail!("Unexpected STM32 bootloader reply 0x{value:02x}."),
    }
}

fn send_command(port: &mut dyn SerialPort, command: Command) -> Result<()> {
    let command = command as u8;
    port.write_all(&[command, !command])?;
    ack(port)
}

fn send_checksum(port: &mut dyn SerialPort, data: &[u8]) -> Result<()> {
    let mut packet = Vec::with_capacity(data.len() + 1);
    packet.extend_from_slice(data);
    packet.push(data.iter().fold(0, |checksum, &byte| checksum ^ byte));
    port.write_all(&packet)?;
    ack(port)
}

fn send_address(port: &mut dyn SerialPort, address: u32) -> Result<()> {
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
