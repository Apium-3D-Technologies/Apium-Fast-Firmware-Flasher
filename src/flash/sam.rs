use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serialport::SerialPort;

use super::{Job, Prepared, Stage, Verification, touch_1200};
use crate::{
    boards::{Protocol, Reset},
    devices::{self, Device},
    firmware::Segment,
};

// SAM3X8E flash geometry and register addresses are defined in the SAM3X/A datasheet.
const FLASH_BASE: u32 = 0x0008_0000;
const FLASH_END: u32 = 0x0010_0000;
const BANK_SIZE: u32 = 256 * 1024;
const PAGE_SIZE: usize = 256;
const EEFC: [u32; 2] = [0x400e_0a00, 0x400e_0c00];
const CHIP_ID: u32 = 0x400e_0940;
const SAM3X8E: u32 = 0x285e_0a60;
const RESET_CONTROL: u32 = 0x400e_1a00;
const WRITE_PAGE: u8 = 0x01;
const ERASE_ALL: u8 = 0x05;
const SET_BOOT_BIT: u8 = 0x0b;
const CLEAR_BOOT_BIT: u8 = 0x0c;
const READ_BOOT_BITS: u8 = 0x0d;
const BOOT_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let pages = firmware_pages(&plan.firmware.segments)?;
    let mut monitor = enter_bootloader(plan, target, job)?;
    monitor.check_chip()?;

    job.mutate()?;
    job.emit(Stage::Erasing, "Erasing both SAM3X8E flash banks", None);
    for controller in EEFC {
        job.check()?;
        // The SAM3X programming erratum requires six flash wait states.
        monitor.write_word(controller, 6 << 8)?;
        monitor.flash_command(controller, ERASE_ALL, 0)?;
    }

    let total = pages.len();
    for (index, (&address, data)) in pages.iter().enumerate() {
        job.check()?;
        monitor.write_page(address, data)?;
        job.emit(
            Stage::Writing,
            "Writing Arduino Due flash",
            Some((index + 1) as f64 / total as f64),
        );
    }

    for (index, (&address, data)) in pages.iter().enumerate() {
        job.check()?;
        monitor.verify_page(address, data)?;
        job.emit(
            Stage::Verifying,
            "Verifying Arduino Due flash",
            Some((index + 1) as f64 / total as f64),
        );
    }

    job.emit(
        Stage::Restarting,
        "Booting the Arduino Due from flash",
        None,
    );
    monitor.flash_command(EEFC[0], CLEAR_BOOT_BIT, 2)?;
    monitor.flash_command(EEFC[0], SET_BOOT_BIT, 1)?;
    monitor.flash_command(EEFC[0], READ_BOOT_BITS, 0)?;
    let boot_bits = monitor.read_word(EEFC[0] + 0x0c)?;
    ensure!(
        boot_bits & 0b110 == 0b010,
        "SAM3X8E did not select flash bank 0 for boot."
    );
    // USB can disconnect as soon as the reset command reaches the monitor.
    monitor.send_word(RESET_CONTROL, 0xa500_000d)?;
    Ok(Verification::Verified)
}

fn enter_bootloader(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<SerialMonitor> {
    let native = plan.board.reset == Reset::DueNative;
    let path = target.serial_path()?;
    if native && target.boot_protocol == Some(Protocol::SamBa) {
        return SerialMonitor::connect(path, true)
            .context("Could not open the native SAM-BA bootloader");
    }
    if !native && let Ok(monitor) = SerialMonitor::connect(path, false) {
        return Ok(monitor);
    }
    if native {
        ensure!(
            target.location.is_some(),
            "Native USB upload requires a detected USB location. Use the Programming port or enter SAM-BA manually."
        );
    }
    job.emit(
        Stage::Erasing,
        "Entering SAM-BA with a 1200-baud erase and reset",
        None,
    );
    job.mutate()?;
    let touch_error = touch_1200(path).err();
    if !native && let Some(error) = touch_error {
        return Err(error).context("Could not trigger the Programming port reset");
    }

    job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
    let deadline = Instant::now() + plan.settings.wait.unwrap_or(BOOT_TIMEOUT);
    loop {
        job.wait()?;
        let devices = devices::scan()?;
        if let Some(device) = devices.iter().find(|device| {
            if native {
                device.location == target.location
                    && device.boot_protocol == Some(Protocol::SamBa)
                    && device.ports.len() == 1
            } else {
                device.same_attachment(target) && device.matches_port(path)
            }
        }) {
            let boot_port = if native { device.serial_path()? } else { path };
            if let Ok(monitor) = SerialMonitor::connect(boot_port, native) {
                return Ok(monitor);
            }
        }
        if Instant::now() >= deadline {
            let message = format!(
                "Timed out waiting for the selected Arduino Due. {}",
                plan.board.instructions
            );
            return match touch_error {
                Some(error) => Err(error).context(message),
                None => Err(anyhow::anyhow!(message)),
            };
        }
    }
}

pub(super) fn validate_boot_vectors(segments: &[Segment]) -> Result<()> {
    ensure!(
        segments
            .first()
            .is_some_and(|segment| segment.address == FLASH_BASE && segment.data.len() >= 8),
        "Arduino Due firmware must begin with the boot vectors at 0x00080000."
    );
    Ok(())
}

fn firmware_pages(segments: &[Segment]) -> Result<BTreeMap<u32, [u8; PAGE_SIZE]>> {
    let mut pages = BTreeMap::new();
    for segment in segments {
        ensure!(
            segment.address >= FLASH_BASE && segment.end()? <= FLASH_END,
            "Firmware exceeds SAM3X8E flash."
        );
        let mut address = segment.address;
        let mut data = segment.data.as_slice();
        while !data.is_empty() {
            let start = address & !(PAGE_SIZE as u32 - 1);
            let offset = (address - start) as usize;
            let size = (PAGE_SIZE - offset).min(data.len());
            pages.entry(start).or_insert([0xff; PAGE_SIZE])[offset..offset + size]
                .copy_from_slice(&data[..size]);
            address += size as u32;
            data = &data[size..];
        }
    }
    Ok(pages)
}

struct Monitor<T> {
    port: T,
    native: bool,
}

type SerialMonitor = Monitor<Box<dyn SerialPort>>;

impl SerialMonitor {
    fn connect(path: &Path, native: bool) -> Result<Self> {
        let mut port = serialport::new(
            path.to_str().context("Unsupported serial port name")?,
            115200,
        )
        .dtr_on_open(true)
        .timeout(Duration::from_millis(450))
        .open()?;
        port.clear(serialport::ClearBuffer::Input)?;
        if !native {
            // The ROM UART synchronizes with two autobaud bytes and a delimiter.
            let mut reply = [0; 1];
            for value in [0x80, 0x80] {
                port.write_all(&[value])?;
                let _ = port.read(&mut reply);
            }
            port.write_all(b"#")?;
            let _ = port.read_exact(&mut [0; 3]);
            port.clear(serialport::ClearBuffer::Input)?;
        }
        port.write_all(b"N#")?;
        let mut reply = [0; 2];
        port.read_exact(&mut reply)
            .context("SAM-BA did not enter binary mode")?;
        ensure!(
            matches!(&reply, b"\n\r" | b"\r\n"),
            "Unexpected SAM-BA binary mode response."
        );
        Ok(Self { port, native })
    }
}

impl<T: Read + Write> Monitor<T> {
    fn check_chip(&mut self) -> Result<()> {
        let cpu = self.read_word(0xe000_ed00)?;
        ensure!(
            cpu & 0xfff0 == 0xc230,
            "SAM-BA endpoint is not a Cortex-M3."
        );
        let chip = self.read_word(CHIP_ID)?;
        ensure!(
            chip & 0x7fff_ffe0 == SAM3X8E,
            "Expected SAM3X8E, found chip ID 0x{chip:08x}."
        );
        Ok(())
    }

    fn send_word(&mut self, address: u32, value: u32) -> Result<()> {
        self.port
            .write_all(format!("W{address:08X},{value:08X}#").as_bytes())?;
        Ok(())
    }

    fn write_word(&mut self, address: u32, value: u32) -> Result<()> {
        self.send_word(address, value)?;
        if self.native {
            self.port.flush()?;
        }
        Ok(())
    }

    fn read_word(&mut self, address: u32) -> Result<u32> {
        self.port
            .write_all(format!("w{address:08X},4#").as_bytes())?;
        let mut bytes = [0; 4];
        self.port.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn wait_ready(&mut self, controller: u32) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = self.read_word(controller + 8)?;
            ensure!(
                status & 0b110 == 0,
                "SAM3X8E flash controller reported status 0x{status:08x}."
            );
            if status & 1 != 0 {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("SAM3X8E flash controller timed out.");
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn flash_command(&mut self, controller: u32, command: u8, value: u32) -> Result<()> {
        self.wait_ready(controller)?;
        self.write_word(
            controller + 4,
            0x5a00_0000 | value << 8 | u32::from(command),
        )?;
        self.wait_ready(controller)
    }

    fn write_page(&mut self, address: u32, data: &[u8; PAGE_SIZE]) -> Result<()> {
        let position = address - FLASH_BASE;
        let controller = EEFC[(position / BANK_SIZE) as usize];
        let page = (position % BANK_SIZE) / PAGE_SIZE as u32;
        self.wait_ready(controller)?;
        // The EEFC page latch requires complete 32-bit writes.
        for (index, word) in data.as_chunks::<4>().0.iter().enumerate() {
            self.write_word(address + index as u32 * 4, u32::from_le_bytes(*word))?;
        }
        self.flash_command(controller, WRITE_PAGE, page)
    }

    fn verify_page(&mut self, address: u32, data: &[u8; PAGE_SIZE]) -> Result<()> {
        for (index, word) in data.as_chunks::<4>().0.iter().enumerate() {
            let address = address + index as u32 * 4;
            ensure!(
                self.read_word(address)?.to_le_bytes() == *word,
                "Arduino Due verification mismatch at 0x{address:08x}."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Wire {
        replies: Cursor<Vec<u8>>,
        commands: Vec<u8>,
    }

    impl Read for Wire {
        fn read(&mut self, data: &mut [u8]) -> std::io::Result<usize> {
            self.replies.read(data)
        }
    }

    impl Write for Wire {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.commands.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn monitor(replies: &[u32]) -> Monitor<Wire> {
        Monitor {
            port: Wire {
                replies: Cursor::new(
                    replies
                        .iter()
                        .flat_map(|value| value.to_le_bytes())
                        .collect(),
                ),
                commands: Vec::new(),
            },
            native: false,
        }
    }

    #[test]
    fn checks_rom_chip_id_before_flash_operations() -> Result<()> {
        let mut due = monitor(&[0x412f_c230, SAM3X8E | 1]);
        due.check_chip()?;
        assert_eq!(due.port.commands, b"wE000ED00,4#w400E0940,4#");

        let mut other = monitor(&[0x412f_c230, 0x285b_0960]);
        assert!(other.check_chip().is_err());
        assert!(!other.port.commands.contains(&b'W'));
        Ok(())
    }

    #[test]
    fn uses_the_second_controller_for_the_second_flash_bank() -> Result<()> {
        let mut due = monitor(&[1, 1, 1]);
        due.write_page(FLASH_BASE + BANK_SIZE, &[0x42; PAGE_SIZE])?;
        let commands = String::from_utf8(due.port.commands)?;
        assert!(commands.contains("W000C0000,42424242#"));
        assert!(commands.contains("W400E0C04,5A000001#"));
        assert!(!commands.contains("W400E0A04"));
        Ok(())
    }

    #[test]
    fn pages_preserve_sparse_gaps_and_require_boot_vectors() -> Result<()> {
        let image = [
            Segment {
                address: FLASH_BASE,
                data: vec![1; 8],
            },
            Segment {
                address: FLASH_BASE + 255,
                data: vec![2, 3],
            },
        ];
        validate_boot_vectors(&image)?;
        assert!(validate_boot_vectors(&image[1..]).is_err());
        let pages = firmware_pages(&image)?;
        assert_eq!(&pages[&FLASH_BASE][..9], &[1, 1, 1, 1, 1, 1, 1, 1, 0xff]);
        assert_eq!(pages[&FLASH_BASE][255], 2);
        assert_eq!(pages[&(FLASH_BASE + 256)][0], 3);
        Ok(())
    }
}
