use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serialport::SerialPort;

use super::mcu_info::{Report, hex};
use super::{Job, Prepared, Stage, Verification, touch_1200};
use crate::{
    boards::{Board, Protocol, Reset},
    devices::{self, Device},
    firmware::Segment,
};

pub(crate) mod isp;
pub(super) mod klipper;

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
const BOOT_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn read_endpoint(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Device> {
    if target.boot_ready(Protocol::SamBa) {
        return Ok(target.clone());
    }
    ensure!(
        board.reset == Reset::DueNative && crate::detection::due_read_transition(target),
        crate::diagnostics::Remedy::new(
            "read_transport_required",
            "This Due application does not promise a non-erasing boot transition. Use an already active SAM-BA endpoint or SWD; info/extract never invoke Programming-port erase entry"
        )
    );
    job.check()?;
    target.revalidate(&devices::scan()?)?;
    job.emit(
        Stage::WaitingForBootloader,
        "Entering FFF Due ROM without erasing flash",
        None,
    );
    touch_1200(target.serial_path()?)?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        job.wait()?;
        if let Some(boot) =
            super::recovery::boot_candidate(&devices::scan()?, target, board, Protocol::SamBa)?
        {
            return Ok(boot);
        }
        ensure!(
            Instant::now() < deadline,
            "FFF Due did not reappear in ROM within 30 seconds; no erase was requested"
        );
    }
}

pub(super) fn extract(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Vec<u8>> {
    // Only the versioned fixture promises a non-erasing Native USB transition.
    let selected;
    let target = if crate::detection::due_read_transition(target) {
        selected = read_endpoint(board, target, job)?;
        &selected
    } else {
        target
    };
    let native = target.boot_ready(Protocol::SamBa);
    let mut monitor = SerialMonitor::connect(target.serial_path()?, native).context(
        crate::diagnostics::Remedy::new("read_transport_required", "No active SAM-BA connection. To read installed Due firmware, connect an external SWD probe and select it in Extract Firmware. The normal USB bootloader entry erases flash."),
    )?;
    monitor.check_chip()?;
    let uid = monitor.read_uid(job)?;
    job.confirm_identity("sam-identity", uid.as_bytes())?;
    job.evidence.chip_identity = Some(format!("SAM3X8E UID {uid}"));
    let data = super::extract::read_range(
        board.flash_start..board.flash_end,
        PAGE_SIZE,
        job,
        |address, data, _| monitor.read_bytes(address, data),
    )?;
    ensure!(
        monitor.read_uid(job)? == uid,
        crate::diagnostics::Remedy::new(
            "read_inconsistent",
            "Due identity changed during extraction; no file saved"
        )
    );
    monitor.check_chip()?;
    job.evidence.verification_method = Some(
        if monitor.word_reads {
            "sam-ba-checked-words"
        } else {
            "sam-ba-cross-checked-bulk"
        }
        .into(),
    );
    job.evidence.bytes_verified = data.len() as u64;
    Ok(data)
}

pub(super) fn read_chip_registers(
    mut read_word: impl FnMut(u32) -> Result<u32>,
) -> Result<(u32, u32)> {
    let cpu = read_word(0xe000_ed00)?;
    ensure!(
        cpu & 0xfff0 == 0xc230,
        "Expected a Cortex-M3, found CPUID 0x{cpu:08x}."
    );
    let chip = read_word(CHIP_ID)?;
    ensure!(
        chip & 0x7fff_ffe0 == SAM3X8E,
        "Expected SAM3X8E, found chip ID 0x{chip:08x}."
    );
    Ok((cpu, chip))
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let pages = firmware_pages(&plan.firmware.segments)?;
    let mut monitor = enter_bootloader(plan.board, plan.settings.wait, target, job)?;
    monitor.check_chip()?;
    let uid = monitor.read_uid(job)?;
    job.confirm_identity("sam-identity", uid.as_bytes())?;
    job.evidence.chip_identity = Some(format!("SAM3X8E UID {uid} (CHIPID verified)"));

    let mut already_written = plan.erase_only.is_none()
        && job.evidence.recovery_attempts > 0
        && job.prepared("sam-erased").is_some();
    if already_written {
        for (&address, expected) in &pages {
            let mut actual = [0; PAGE_SIZE];
            job.check()?;
            monitor.read_bytes(address, &mut actual)?;
            if actual != *expected {
                already_written = false;
                break;
            }
        }
    }
    if !already_written {
        job.mutate()?;
        job.emit(Stage::Erasing, "Erasing both SAM3X8E flash banks", None);
        for (index, controller) in EEFC.into_iter().enumerate() {
            job.check()?;
            monitor.write_word(controller, 6 << 8)?;
            monitor.flash_command(controller, ERASE_ALL, 0)?;
            job.emit(
                Stage::Erasing,
                "Erasing both SAM3X8E flash banks",
                Some((index + 1) as f64 / EEFC.len() as f64),
            );
        }
        job.remember("sam-erased", &[]);
    }

    if plan.erase_only.is_some() {
        let mut address = FLASH_BASE;
        while address < FLASH_END {
            job.check()?;
            let mut data = [0; PAGE_SIZE];
            monitor.read_bytes(address, &mut data)?;
            super::erase::verify_blank(address, &data)?;
            address += PAGE_SIZE as u32;
            job.evidence.bytes_verified += PAGE_SIZE as u64;
            job.emit(
                Stage::Verifying,
                "Verifying erased Due flash",
                Some(f64::from(address - FLASH_BASE) / f64::from(FLASH_END - FLASH_BASE)),
            );
        }
        monitor.flash_command(EEFC[0], CLEAR_BOOT_BIT, 1)?;
        monitor.flash_command(EEFC[0], READ_BOOT_BITS, 0)?;
        ensure!(
            monitor.read_word(EEFC[0] + 0x0c)? & 2 == 0,
            "Could not select ROM boot"
        );
        job.evidence.verification_method = Some("blank-readback".into());
        job.evidence.restart_requested = true;
        monitor.send_word(RESET_CONTROL, 0xa500_000d)?;
        return Ok(Verification::Verified);
    }

    let total = pages.len();
    for (index, (&address, data)) in pages.iter().enumerate() {
        if already_written {
            break;
        }
        job.check()?;
        // Both banks were erased above. A backup can contain hundreds of KiB
        // of blank pages; leave these erased and still verify them below.
        if !data.iter().all(|&byte| byte == 0xff) {
            monitor.write_page(address, data)?;
        }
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

    job.evidence.verification_method = Some("readback".into());
    job.evidence.bytes_verified = (pages.len() * PAGE_SIZE) as u64;

    job.emit(
        Stage::Restarting,
        "Booting the Arduino Due from flash",
        None,
    );
    monitor.select_flash_boot()?;
    // USB can disconnect as soon as the reset command reaches the monitor.
    job.evidence.restart_requested = true;
    monitor.send_word(RESET_CONTROL, 0xa500_000d)?;
    Ok(Verification::Verified)
}

pub(super) fn reset(target: &Device) -> Result<()> {
    ensure!(
        target.boot_protocol == Some(Protocol::SamBa),
        "Reset requires an active SAM-BA bootloader"
    );
    let mut monitor = SerialMonitor::connect(target.serial_path()?, true)?;
    monitor.check_chip()?;
    let mut vectors = [0; 8];
    monitor.read_bytes(FLASH_BASE, &mut vectors)?;
    let valid_application = crate::controllers::get("sam3x8e")?
        .validate_boot_vectors(&vectors, FLASH_BASE, FLASH_END)
        .is_ok();
    if valid_application {
        monitor.flash_command(EEFC[0], CLEAR_BOOT_BIT, 2)?;
        monitor.flash_command(EEFC[0], SET_BOOT_BIT, 1)?;
    } else {
        // After Erase, reset back into ROM rather than jumping into empty flash.
        monitor.flash_command(EEFC[0], CLEAR_BOOT_BIT, 1)?;
    }
    monitor.flash_command(EEFC[0], READ_BOOT_BITS, 0)?;
    let bits = monitor.read_word(EEFC[0] + 0x0c)?;
    ensure!(
        if valid_application {
            bits & 0b110 == 0b010
        } else {
            bits & 0b010 == 0
        },
        "Could not select a valid Due reset boot source"
    );
    monitor.send_word(RESET_CONTROL, 0xa500_000d)
}

pub(super) fn boot_only(
    board: &crate::boards::Board,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<()> {
    enter_bootloader(board, None, target, job)?.check_chip()
}

pub(super) fn inspect(target: &Device, native: bool) -> Result<u32> {
    SerialMonitor::connect(target.serial_path()?, native)?.chip_id()
}

pub(super) fn mcu_info(
    target: &Device,
    native: bool,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    let mut monitor = SerialMonitor::connect(target.serial_path()?, native)
        .context("SAM-BA must already be active on the selected Due connection")?;
    let (cpu, chip) = monitor.chip_registers()?;
    report.add("controller", "chip_register", "sam3x8e");
    report.check_controller("sam3x8e");
    report.add("cpu_id", "chip_register", format!("0x{cpu:08x}"));
    report.add("device_id", "chip_register", format!("0x{chip:08x}"));
    report.add("revision", "chip_register", chip & 0x1f);
    // The verified SAM3X8E CIDR declares 512 KiB of embedded program memory.
    if (chip >> 8) & 0xf == 0xa {
        report.add("flash_capacity_bytes", "chip_register", 512 * 1024);
    }
    if chip >> 31 != 0 {
        report.read(
            "extended_device_id",
            "chip_register",
            monitor
                .read_word(CHIP_ID + 4)
                .map(|word| format!("0x{word:08x}")),
        );
    }
    for (index, controller) in EEFC.into_iter().enumerate() {
        job.check()?;
        let geometry = (|| {
            monitor.flash_command(controller, 0x00, 0)?; // GETD: read flash descriptor.
            let id = monitor.read_word(controller + 0xc)?;
            let bytes = monitor.read_word(controller + 0xc)?;
            let page = monitor.read_word(controller + 0xc)?;
            ensure!(
                bytes > 0 && page > 0 && bytes.is_multiple_of(page),
                "Invalid EEFC flash descriptor"
            );
            Ok(
                serde_json::json!({"flash_id": format!("0x{id:08x}"), "capacity_bytes": bytes, "page_bytes": page}),
            )
        })();
        report.read(
            ["flash_bank_0", "flash_bank_1"][index],
            "flash_controller",
            geometry,
        );
    }
    job.check()?;
    report.read("boot_and_security_bits", "flash_controller", monitor.flash_command(EEFC[0], READ_BOOT_BITS, 0)
        .and_then(|()| monitor.read_word(EEFC[0] + 0xc))
        .map(|bits| serde_json::json!({"security_bit": bits & 1 != 0, "boot_from_flash": bits & 2 != 0, "boot_flash_bank": u8::from(bits & 4 != 0)})));
    job.check()?;
    report.read("unique_id", "flash_controller", monitor.read_uid(job));
    job.check()?;
    report.read("bootloader_version", "rom_response", monitor.read_version());
    Ok(())
}

fn enter_bootloader(
    board: &crate::boards::Board,
    wait: Option<Duration>,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<SerialMonitor> {
    let native = board.reset == Reset::DueNative;
    if native && crate::detection::due_read_transition(target) {
        let boot = read_endpoint(board, target, job)?;
        return SerialMonitor::connect(boot.serial_path()?, true);
    }
    let path = target.serial_path()?;
    if native && target.boot_protocol == Some(Protocol::SamBa) {
        return SerialMonitor::connect(path, true)
            .context("Could not open the native SAM-BA bootloader");
    }
    if !native {
        match SerialMonitor::connect(path, false) {
            Ok(monitor) => return Ok(monitor),
            Err(error) if crate::diagnostics::linux_access_denied(&error) => return Err(error),
            Err(_) => {}
        }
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
    let touch_error = super::recovery::serial_bootloader_request(touch_1200(path))?;
    if !native && let Some(error) = touch_error {
        return Err(error).context("Could not trigger the Programming port reset");
    }

    job.emit(Stage::WaitingForBootloader, &board.instructions, None);
    let deadline = Instant::now() + wait.unwrap_or(BOOT_TIMEOUT);
    loop {
        job.wait()?;
        let devices = devices::scan()?;
        let candidate = if native {
            super::recovery::boot_candidate(&devices, target, board, Protocol::SamBa)?
        } else {
            devices
                .iter()
                .find(|device| device.same_attachment(target) && device.matches_port(path))
                .cloned()
        };
        if let Some(device) = candidate {
            let boot_port = if native { device.serial_path()? } else { path };
            match SerialMonitor::connect(boot_port, native) {
                Ok(monitor) => return Ok(monitor),
                Err(error) if crate::diagnostics::linux_access_denied(&error) => {
                    return Err(error).context("The selected SAM-BA bootloader appeared");
                }
                Err(_) => {}
            }
        }
        if Instant::now() >= deadline {
            let message = format!(
                "Timed out waiting for the selected Arduino Due. {}",
                board.instructions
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
    let vectors = &segments[0].data;
    crate::controllers::get("sam3x8e")?.validate_boot_vectors(vectors, FLASH_BASE, FLASH_END)?;
    let reset = u32::from_le_bytes(vectors[4..8].try_into()?) & !1;
    ensure!(
        segments
            .iter()
            .any(|s| reset >= s.address && s.end().is_ok_and(|end| reset < end)),
        "Due reset handler is missing from the image; chip erase would remove it"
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
    word_reads: bool,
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
        .open()
        .with_context(|| format!("Could not open {} for SAM-BA", path.display()))
        .map_err(|error| {
            crate::diagnostics::device_access_error(
                error,
                devices::AccessTransport::Serial,
                Some(path),
            )
        })?;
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
        Ok(Self {
            port,
            native,
            word_reads: false,
        })
    }
}

impl<T: Read + Write> Monitor<T> {
    fn check_chip(&mut self) -> Result<()> {
        self.chip_id().map(drop)
    }

    fn chip_id(&mut self) -> Result<u32> {
        Ok(self.chip_registers()?.1)
    }

    fn chip_registers(&mut self) -> Result<(u32, u32)> {
        read_chip_registers(|address| self.read_word(address))
    }

    fn read_uid(&mut self, job: &Job<'_>) -> Result<String> {
        job.check()?;
        let controller = EEFC[0];
        self.wait_ready(controller)?;
        // STUI and SPUI only control a temporary mapping of the factory UID.
        let read = (|| {
            self.write_word(controller + 4, 0x5a00_000e)?;
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.read_word(controller + 8)? & 1 != 0 {
                job.check()?;
                ensure!(
                    Instant::now() < deadline,
                    "SAM3X8E did not enter UID read mode"
                );
                thread::sleep(Duration::from_millis(5));
            }
            let mut uid = [0; 16];
            for (index, word) in uid.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                job.check()?;
                word.copy_from_slice(&self.read_word(FLASH_BASE + index as u32 * 4)?.to_le_bytes());
            }
            Ok(hex(&uid))
        })();
        let cleanup = self
            .write_word(controller + 4, 0x5a00_000f)
            .and_then(|()| self.wait_ready(controller));
        cleanup.context("Could not exit the SAM3X8E UID read mode")?;
        read
    }

    fn read_version(&mut self) -> Result<String> {
        self.port.write_all(b"V#")?;
        self.port.flush()?;
        let mut version = String::new();
        for _ in 0..96 {
            let mut byte = [0];
            self.port.read_exact(&mut byte)?;
            match byte[0] {
                b'>' | b'\n' | b'\r' if !version.trim().is_empty() => {
                    return Ok(version.trim().to_owned());
                }
                b' '..=b'~' => version.push(char::from(byte[0])),
                _ => (),
            }
        }
        bail!("Invalid SAM-BA version response")
    }

    fn select_flash_boot(&mut self) -> Result<()> {
        self.flash_command(EEFC[0], CLEAR_BOOT_BIT, 2)?;
        self.flash_command(EEFC[0], SET_BOOT_BIT, 1)?;
        self.flash_command(EEFC[0], READ_BOOT_BITS, 0)?;
        let boot_bits = self.read_word(EEFC[0] + 0x0c)?;
        ensure!(
            boot_bits & 0b110 == 0b010,
            "SAM3X8E did not select flash bank 0 for boot."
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

    fn read_words(&mut self, address: u32, data: &mut [u8]) -> Result<()> {
        ensure!(
            address.is_multiple_of(4) && data.len().is_multiple_of(4),
            "SAM read alignment"
        );
        for (index, chunk) in data.chunks_mut(4).enumerate() {
            chunk.copy_from_slice(&self.read_word(address + (index * 4) as u32)?.to_le_bytes());
        }
        Ok(())
    }

    fn read_bytes(&mut self, address: u32, data: &mut [u8]) -> Result<()> {
        ensure!(
            address.is_multiple_of(4) && data.len().is_multiple_of(4),
            "SAM read alignment"
        );
        if data.is_empty() {
            return Ok(());
        }
        if !self.native || self.word_reads {
            return self.read_words(address, data);
        }
        // Compare independent SAM-BA commands. Some ROM/USB sessions returned
        // complete, zero-filled R replies even though w still read real flash.
        let offsets = [0, (data.len() / 2) & !3, data.len() - 4];
        let mut reference = [0u32; 3];
        for (slot, &offset) in reference.iter_mut().zip(&offsets) {
            *slot = self.read_word(address + offset as u32)?;
        }
        for (index, chunk) in data.chunks_mut(63).enumerate() {
            let start = address + (index * 63) as u32;
            self.port
                .write_all(format!("R{start:08X},{:08X}#", chunk.len()).as_bytes())?;
            self.port.read_exact(chunk)?;
        }
        let mismatch = offsets
            .iter()
            .zip(reference)
            .any(|(&offset, word)| data[offset..offset + 4] != word.to_le_bytes());
        if mismatch || data.iter().all(|&byte| byte == 0) {
            // Zero is legal flash content. Accept it only after an independent
            // word read; never publish an unconfirmed zero-filled dump.
            self.read_words(address, data)?;
            ensure!(
                offsets
                    .iter()
                    .zip(reference)
                    .all(|(&offset, word)| data[offset..offset + 4] == word.to_le_bytes()),
                crate::diagnostics::Remedy::new(
                    "read_inconsistent",
                    "SAM-BA read methods disagree; no firmware file saved"
                )
            );
            self.word_reads = true;
        }
        for (&offset, word) in offsets.iter().zip(reference) {
            ensure!(
                self.read_word(address + offset as u32)? == word,
                crate::diagnostics::Remedy::new(
                    "read_inconsistent",
                    "SAM-BA returned unstable flash data; no firmware file saved"
                )
            );
        }
        Ok(())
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
        self.write_page_command(address, data, WRITE_PAGE)
    }

    fn write_page_command(
        &mut self,
        address: u32,
        data: &[u8; PAGE_SIZE],
        command: u8,
    ) -> Result<()> {
        let position = address - FLASH_BASE;
        let controller = EEFC[(position / BANK_SIZE) as usize];
        let page = (position % BANK_SIZE) / PAGE_SIZE as u32;
        self.wait_ready(controller)?;
        // The EEFC page latch requires complete 32-bit writes.
        for (index, word) in data.as_chunks::<4>().0.iter().enumerate() {
            self.write_word(address + index as u32 * 4, u32::from_le_bytes(*word))?;
        }
        self.flash_command(controller, command, page)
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
            word_reads: false,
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
    fn factory_uid_restores_flash_mapping_on_success_and_failed_transfer() -> Result<()> {
        let cancel = super::super::Cancel::default();
        let job = Job {
            cancel: &cancel,
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut due = monitor(&[1, 0, 0x04030201, 0x08070605, 0x0c0b0a09, 0x100f0e0d, 1]);
        assert_eq!(due.read_uid(&job)?, "0102030405060708090a0b0c0d0e0f10");
        let commands = String::from_utf8(due.port.commands)?;
        assert_eq!(commands.matches('W').count(), 2);
        assert!(commands.contains("W400E0A04,5A00000E#"));
        assert!(commands.ends_with("W400E0A04,5A00000F#w400E0A08,4#"));

        let mut due = monitor(&[1, 0]);
        assert!(due.read_uid(&job).is_err());
        assert!(String::from_utf8(due.port.commands)?.ends_with("W400E0A04,5A00000F#w400E0A08,4#"));
        let mut cancelled = monitor(&[]);
        cancel.request();
        assert!(cancelled.read_uid(&job).is_err());
        assert!(cancelled.port.commands.is_empty());
        Ok(())
    }

    #[test]
    fn pages_preserve_sparse_gaps_and_require_boot_vectors() -> Result<()> {
        let image = [
            Segment {
                address: FLASH_BASE,
                data: [
                    0x2008_8000u32.to_le_bytes(),
                    (FLASH_BASE + 257).to_le_bytes(),
                ]
                .concat(),
            },
            Segment {
                address: FLASH_BASE + 255,
                data: vec![2, 3],
            },
        ];
        validate_boot_vectors(&image)?;
        assert!(validate_boot_vectors(&image[1..]).is_err());
        let pages = firmware_pages(&image)?;
        assert_eq!(&pages[&FLASH_BASE][..8], &image[0].data);
        assert_eq!(pages[&FLASH_BASE][8], 0xff);
        assert_eq!(pages[&FLASH_BASE][255], 2);
        assert_eq!(pages[&(FLASH_BASE + 256)][0], 3);
        Ok(())
    }
    #[test]
    fn native_blank_readback_avoids_rom_bulk_length_erratum_and_rejects_short_reads() -> Result<()>
    {
        let mut due = Monitor {
            port: Wire {
                replies: Cursor::new(vec![0xff; 128 + 24]),
                commands: Vec::new(),
            },
            native: true,
            word_reads: false,
        };
        let mut data = [0; 128];
        due.read_bytes(FLASH_BASE, &mut data)?;
        assert_eq!(
            due.port.commands,
            b"w00080000,4#w00080040,4#w0008007C,4#R00080000,0000003F#R0008003F,0000003F#R0008007E,00000002#w00080000,4#w00080040,4#w0008007C,4#"
        );
        super::super::erase::verify_blank(FLASH_BASE, &data)?;
        assert!(due.read_bytes(FLASH_BASE, &mut data).is_err());
        Ok(())
    }
    #[test]
    fn zero_bulk_replies_are_cross_checked_and_fall_back_to_words() -> Result<()> {
        let expected = vec![0x42; 128];
        let mut replies = vec![0x42; 12]; // word references
        replies.extend([0; 128]); // broken, complete R reply
        replies.extend(&expected); // independent word fallback
        replies.extend([0x42; 12]); // stable reference check
        let mut due = Monitor {
            port: Wire {
                replies: Cursor::new(replies),
                commands: Vec::new(),
            },
            native: true,
            word_reads: false,
        };
        let mut actual = vec![0; 128];
        due.read_bytes(FLASH_BASE, &mut actual)?;
        assert_eq!(actual, expected);
        assert!(due.word_reads);
        let mut replies = vec![1; 12];
        replies.extend([0; 256]); // inconsistent fallback
        let mut due = Monitor {
            port: Wire {
                replies: Cursor::new(replies),
                commands: Vec::new(),
            },
            native: true,
            word_reads: false,
        };
        assert!(due.read_bytes(FLASH_BASE, &mut actual).is_err());
        // Genuine zeros are legal if both independent commands agree.
        let mut due = Monitor {
            port: Wire {
                replies: Cursor::new(vec![0; 280]),
                commands: Vec::new(),
            },
            native: true,
            word_reads: false,
        };
        due.read_bytes(FLASH_BASE, &mut actual)?;
        assert!(actual.iter().all(|&byte| byte == 0));
        Ok(())
    }
}
