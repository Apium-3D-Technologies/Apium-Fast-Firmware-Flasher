use super::*;
use crate::flash::{Cancel, Evidence, Progress};

const ERASE_WRITE_PAGE: u8 = 0x03;
const FLASH_BYTES: usize = (FLASH_END - FLASH_BASE) as usize;
const ENTRY_BYTES: usize = 16;

pub(crate) fn board_name(product: &str) -> &str {
    product.strip_suffix("_sam3x8e").unwrap_or(product)
}

pub(crate) fn product_name(name: &str) -> Result<String> {
    ensure!(
        !name.is_empty()
            && name.len() <= 126 - "_sam3x8e".len()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
        "Use 1–118 letters, digits, underscores, or hyphens for the Klipper board name."
    );
    Ok(format!("{name}_sam3x8e"))
}

pub(crate) fn rename(
    target: &Device,
    name: &str,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<std::path::PathBuf> {
    let product = product_name(name)?;
    target.revalidate(&devices::scan()?)?;
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    with_rom(target, &mut job, |monitor, _, job| {
        let mut flash = vec![0; FLASH_BYTES];
        for (index, chunk) in flash.chunks_mut(4 * 1024).enumerate() {
            job.check()?;
            let offset = index * 4 * 1024;
            monitor.read_bytes(FLASH_BASE + offset as u32, chunk)?;
            job.emit(
                Stage::Verifying,
                "Reading the installed firmware",
                Some((offset + chunk.len()) as f64 / FLASH_BYTES as f64),
            );
        }
        let rename = Rename::prepare(&flash, &target.name, &product)?;
        job.check()?;
        job.emit(Stage::Writing, "Updating the USB product descriptor", None);
        let backup = crate::usb_name::backup("sam3x8e", &flash)?;
        rename
            .write(monitor)
            .with_context(|| format!("Original SAM3X8E flash: {}", backup.display()))?;
        Ok(backup)
    })
}

pub(in crate::flash) fn inspect(target: &Device, job: &mut Job<'_>) -> Result<u32> {
    let chip = with_rom(target, job, |_, chip, _| Ok(chip))?;
    wait_for_application(target, &target.name)?;
    Ok(chip)
}

pub(in crate::flash) fn reset(target: &Device, job: &mut Job<'_>) -> Result<()> {
    with_rom(target, job, |_, _, _| Ok(()))?;
    wait_for_application(target, &target.name)?;
    Ok(())
}

fn wait_for_application(target: &Device, product: &str) -> Result<Device> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(device) = devices::scan()?.into_iter().find(|device| {
            device.location == target.location
                && device.vid == target.vid
                && device.pid == target.pid
                && device.serial == target.serial
                && device.name == product
                && device.boot_protocol.is_none()
                && device.ports.len() == 1
        }) {
            return Ok(device);
        }
        thread::sleep(devices::POLL_INTERVAL);
    }
    bail!("The device did not reconnect as {product}.");
}

fn with_rom<T>(
    target: &Device,
    job: &mut Job<'_>,
    action: impl FnOnce(&mut SerialMonitor, u32, &mut Job<'_>) -> Result<T>,
) -> Result<T> {
    ensure!(
        crate::detection::klipper_due_native(target),
        "Connect the running Klipper SAM3X8E through its Native USB port."
    );
    crate::access::prepare(target, false)?;
    job.check()?;
    let board = crate::boards::get("arduino-due-native")?;
    let port = target.serial_path()?;
    job.emit(
        Stage::WaitingForBootloader,
        "Restarting Klipper into SAM-BA",
        None,
    );
    // Klipper's SAM3X 1200-baud handler selects ROM boot using GPNVM1 and resets.
    // The Arduino Due Programming port implements a different, destructive reset.
    let touch_error = super::super::recovery::serial_bootloader_request(touch_1200(port))?;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let mut monitor = loop {
        if let Some(boot) = super::super::recovery::boot_candidate(
            &devices::scan()?,
            target,
            board,
            Protocol::SamBa,
        )? {
            match SerialMonitor::connect(boot.serial_path()?, true) {
                Ok(monitor) => break monitor,
                Err(error) if crate::diagnostics::linux_access_denied(&error) => {
                    return Err(error).context("The selected SAM-BA bootloader appeared");
                }
                Err(_) => {}
            }
        }
        if Instant::now() >= deadline {
            return match touch_error {
                Some(error) => Err(error).context("The selected device did not enter SAM-BA"),
                None => bail!("The selected device did not enter SAM-BA over Native USB."),
            };
        }
        thread::sleep(devices::POLL_INTERVAL);
    };
    let chip = monitor.chip_id()?;
    let mut vectors = [0; 8];
    monitor.read_bytes(FLASH_BASE, &mut vectors)?;
    board
        .controller()
        .validate_boot_vectors(&vectors, FLASH_BASE, FLASH_END)
        .context(
            "No valid installed firmware was found. The controller remains in SAM-BA for recovery",
        )?;
    let result = action(&mut monitor, chip, job);
    if result
        .as_ref()
        .is_err_and(|error| error.is::<RestoreFailed>())
    {
        return result;
    }
    job.emit(Stage::Restarting, "Restarting the installed firmware", None);
    let restart = monitor
        .select_flash_boot()
        .and_then(|()| monitor.send_word(RESET_CONTROL, 0xa500_000d));
    match (result, restart) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error).context("The controller could not restart from flash"),
        (Err(error), Err(restart)) => Err(error).context(format!(
            "The controller could not restart from flash: {restart:#}"
        )),
    }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Updating the USB descriptor failed: {write:#}. Restoring the original page also failed: {restore:#}. The controller remains in SAM-BA for recovery."
)]
struct RestoreFailed {
    write: anyhow::Error,
    restore: anyhow::Error,
}

struct Rename {
    descriptor_page: u32,
    descriptor: [u8; PAGE_SIZE],
    table_page: u32,
    old_table: [u8; PAGE_SIZE],
    new_table: [u8; PAGE_SIZE],
}

impl Rename {
    fn prepare(flash: &[u8], old: &str, new: &str) -> Result<Self> {
        let old = string_descriptor(old)?;
        let entry = locate_product(FLASH_BASE, flash, &old)?;
        let page = entry / PAGE_SIZE * PAGE_SIZE;
        let offset = entry - page;
        ensure!(
            offset + 8 <= PAGE_SIZE,
            "The USB descriptor reference spans two flash pages"
        );
        let old_table: [u8; PAGE_SIZE] = flash[page..page + PAGE_SIZE].try_into()?;
        let mut new_table = old_table;
        let descriptor_start = flash
            .iter()
            .rposition(|&byte| byte != 0xff)
            .context("No installed firmware was found")?
            + 1;
        let descriptor_start = descriptor_start.next_multiple_of(PAGE_SIZE);
        ensure!(
            descriptor_start + PAGE_SIZE <= flash.len(),
            "No free flash page for the new USB descriptor"
        );
        let descriptor_page = FLASH_BASE + descriptor_start as u32;
        let new = string_descriptor(new)?;
        let mut descriptor = [0xff; PAGE_SIZE];
        descriptor[..new.len()].copy_from_slice(&new);
        new_table[offset..offset + 4].copy_from_slice(&descriptor_page.to_le_bytes());
        new_table[offset + 4..offset + 8].copy_from_slice(&(new.len() as u32).to_le_bytes());
        Ok(Self {
            descriptor_page,
            descriptor,
            table_page: FLASH_BASE + page as u32,
            old_table,
            new_table,
        })
    }

    fn write(&self, monitor: &mut impl FlashPages) -> Result<()> {
        monitor.update_page(self.descriptor_page, &self.descriptor, WRITE_PAGE)?;
        if let Err(write) = monitor.update_page(self.table_page, &self.new_table, ERASE_WRITE_PAGE)
        {
            if let Err(restore) =
                monitor.update_page(self.table_page, &self.old_table, ERASE_WRITE_PAGE)
            {
                return Err(RestoreFailed { write, restore }.into());
            }
            return Err(write).context("The original USB descriptor was restored");
        }
        Ok(())
    }
}

trait FlashPages {
    fn update_page(&mut self, address: u32, data: &[u8; PAGE_SIZE], command: u8) -> Result<()>;
}

impl<T: Read + Write> FlashPages for Monitor<T> {
    fn update_page(&mut self, address: u32, data: &[u8; PAGE_SIZE], command: u8) -> Result<()> {
        let controller = EEFC[((address - FLASH_BASE) / BANK_SIZE) as usize];
        self.write_word(controller, 6 << 8)?;
        self.write_page_command(address, data, command)?;
        self.verify_page(address, data)
    }
}

fn string_descriptor(value: &str) -> Result<Vec<u8>> {
    let length = 2 + 2 * value.encode_utf16().count();
    ensure!(
        length <= 254,
        "USB product name exceeds 126 UTF-16 code units"
    );
    let mut descriptor = vec![length as u8, 3];
    descriptor.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
    Ok(descriptor)
}

pub(in crate::flash) fn locate_product(base: u32, flash: &[u8], old: &[u8]) -> Result<usize> {
    let mut matches = flash
        .windows(5 * ENTRY_BYTES)
        .step_by(4)
        .enumerate()
        .filter_map(|(index, table)| {
            let entry = product_entry(base, flash, table, old)?;
            Some(index * 4 + entry)
        });
    let entry = matches.next().context("The installed firmware has no supported Klipper USB descriptor table matching the current name")?;
    ensure!(
        matches.next().is_none(),
        "Several USB descriptor tables matched the current name"
    );
    Ok(entry)
}

fn product_entry(base: u32, flash: &[u8], table: &[u8], old: &[u8]) -> Option<usize> {
    // Klipper CDC's ARM table has four 32-bit fields per entry.
    let keys = [
        (0x0100, 0),
        (0x0200, 0),
        (0x0300, 0),
        (0x0301, 0x0409),
        (0x0302, 0x0409),
    ];
    let mut entries =
        table
            .as_chunks::<ENTRY_BYTES>()
            .0
            .iter()
            .zip(keys)
            .map(|(entry, (value, index))| {
                let word = |offset| {
                    Some(u32::from_le_bytes(
                        entry.get(offset..offset + 4)?.try_into().ok()?,
                    ))
                };
                if (word(0)?, word(4)?) != (value, index) {
                    return None;
                }
                let start = word(8)?.checked_sub(base)? as usize;
                let size = word(12)? as usize;
                flash.get(start..start.checked_add(size)?)
            });
    let device = entries.next()??;
    let config = entries.next()??;
    let language = entries.next()??;
    let manufacturer = entries.next()??;
    let product = entries.next()??;
    if device.len() != 18
        || device[..2] != [18, 1]
        || device[8..12] != [0x50, 0x1d, 0x4e, 0x61]
        || device[14..16] != [1, 2]
        || config.len() < 9
        || config[..2] != [9, 2]
        || usize::from(u16::from_le_bytes(config[2..4].try_into().ok()?)) != config.len()
        || language != [4, 3, 9, 4]
        || manufacturer != string_descriptor("Klipper").ok()?
        || product != old
    {
        return None;
    }
    Some(4 * ENTRY_BYTES + 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "P400_Printhead_Motherboard_sam3x8e";

    fn image() -> Vec<u8> {
        let mut flash = vec![0xff; 4 * PAGE_SIZE];
        let manufacturer = string_descriptor("Klipper").unwrap();
        let product = string_descriptor(OLD).unwrap();
        let descriptors: [(u32, u32, &[u8]); 5] = [
            (
                0x0100,
                0,
                &[
                    18, 1, 0, 2, 2, 0, 0, 64, 0x50, 0x1d, 0x4e, 0x61, 0, 1, 1, 2, 3, 1,
                ],
            ),
            (0x0200, 0, &[9, 2, 9, 0, 2, 1, 0, 0xc0, 50]),
            (0x0300, 0, &[4, 3, 9, 4]),
            (0x0301, 0x0409, &manufacturer),
            (0x0302, 0x0409, &product),
        ];
        let mut descriptor_offset = PAGE_SIZE;
        for (entry, (value, index, descriptor)) in descriptors.into_iter().enumerate() {
            let words = [
                value,
                index,
                FLASH_BASE + descriptor_offset as u32,
                descriptor.len() as u32,
            ];
            for (field, word) in words.into_iter().enumerate() {
                let offset = 16 + entry * ENTRY_BYTES + field * 4;
                flash[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
            }
            flash[descriptor_offset..descriptor_offset + descriptor.len()]
                .copy_from_slice(descriptor);
            descriptor_offset += descriptor.len();
        }
        flash
    }

    #[test]
    fn relocates_the_product_and_preserves_other_descriptors() -> Result<()> {
        let mut flash = image();
        let new = product_name(&"A".repeat(118))?;
        assert!(product_name(&"A".repeat(119)).is_err());
        let patch = Rename::prepare(&flash, OLD, &new)?;
        let entry = 16 + 4 * ENTRY_BYTES + 8;
        assert_eq!(patch.new_table[..entry], patch.old_table[..entry]);
        assert_eq!(patch.new_table[entry + 8..], patch.old_table[entry + 8..]);
        flash[..PAGE_SIZE].copy_from_slice(&patch.new_table);
        let start = (patch.descriptor_page - FLASH_BASE) as usize;
        flash[start..start + PAGE_SIZE].copy_from_slice(&patch.descriptor);
        assert!(Rename::prepare(&flash, OLD, "Other_sam3x8e").is_err());
        assert!(Rename::prepare(&flash, &new, "Other_sam3x8e").is_ok());
        let original_table = patch.old_table[16..16 + 5 * ENTRY_BYTES].to_vec();
        flash[16..16 + 5 * ENTRY_BYTES].copy_from_slice(&original_table);
        flash[3 * PAGE_SIZE..3 * PAGE_SIZE + original_table.len()].copy_from_slice(&original_table);
        assert!(
            Rename::prepare(&flash, OLD, &new)
                .err()
                .unwrap()
                .to_string()
                .contains("Several")
        );
        Ok(())
    }

    #[test]
    fn restores_the_original_table_if_the_update_fails() -> Result<()> {
        #[derive(Default)]
        struct Pages(Vec<(u32, u8, [u8; PAGE_SIZE])>);

        impl FlashPages for Pages {
            fn update_page(
                &mut self,
                address: u32,
                data: &[u8; PAGE_SIZE],
                command: u8,
            ) -> Result<()> {
                self.0.push((address, command, *data));
                ensure!(self.0.len() != 2, "Simulated readback failure");
                Ok(())
            }
        }

        let patch = Rename::prepare(&image(), OLD, "New_sam3x8e")?;
        let mut pages = Pages::default();
        assert!(
            patch
                .write(&mut pages)
                .unwrap_err()
                .to_string()
                .contains("restored")
        );
        assert_eq!(
            pages.0,
            [
                (patch.descriptor_page, WRITE_PAGE, patch.descriptor),
                (patch.table_page, ERASE_WRITE_PAGE, patch.new_table),
                (patch.table_page, ERASE_WRITE_PAGE, patch.old_table),
            ]
        );
        Ok(())
    }
}
