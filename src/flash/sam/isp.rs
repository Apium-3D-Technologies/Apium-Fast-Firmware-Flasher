//! Run a temporary ISP programmer from the Native USB ROM. Only the explicit
//! wired path drives pins. Neither path touches SAM flash or its boot bits.
use super::*;

const IMAGE: &[u8] = include_bytes!("../../../resources/due/isp.bin");
const BASE: u32 = 0x20001000;
const MAIL: u32 = 0x20001c00;
const DATA: u32 = 0x20001d00;
const FLASH: usize = 16384;
const PAGE: usize = 128;

fn load(port: &mut SerialMonitor, address: u32, image: &[u8]) -> Result<()> {
    for (i, chunk) in image.as_chunks::<4>().0.iter().enumerate() {
        port.write_word(address + i as u32 * 4, u32::from_le_bytes(*chunk))?;
    }
    let mut check = vec![0; image.len()];
    port.read_words(address, &mut check)?;
    ensure!(image == check, "SRAM readback mismatch");
    Ok(())
}

fn execute(port: &mut SerialMonitor, cmd: u32, arg: u32) -> Result<()> {
    port.write_word(MAIL + 4, arg)?;
    port.write_word(MAIL, cmd)?;
    ensure!(
        port.read_word(MAIL)? == cmd && port.read_word(MAIL + 4)? == arg,
        "SRAM command readback failed"
    );
    port.port.write_all(b"G20001000#")?;
    port.port.flush()?;
    let completed = port.read_word(MAIL)? == 0x46464631;
    ensure!(
        completed || cmd != 1,
        "Could not identify the ATmega16U2 over ISP. No flash was erased. Check the level shifter, SPI wiring, D10 to RESET and common ground."
    );
    ensure!(
        completed,
        "Due ISP command {cmd} failed. Check level shifting, ICSP wiring and ATmega16U2 signature"
    );
    Ok(())
}

fn read(port: &mut SerialMonitor) -> Result<Vec<u8>> {
    let mut data = vec![0; FLASH];
    for (i, page) in data.as_chunks_mut::<PAGE>().0.iter_mut().enumerate() {
        execute(port, 2, (i * PAGE) as u32)?;
        port.read_bytes(DATA, page)?;
    }
    Ok(data)
}

fn check_config(flags: u32) -> Result<()> {
    ensure!(
        flags & 0x3f == 0x3f,
        "16U2 lock bits set. Refusing chip erase"
    );
    ensure!(
        flags & 0x700 == 0x100,
        "16U2 must boot the application and have a 4 KiB boot section. FFF will not change fuses"
    );
    Ok(())
}

pub(crate) fn service(
    target: &Device,
    wired: bool,
    operation: impl FnOnce(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    ensure!(
        target.boot_ready(Protocol::SamBa)
            && (target.vid, target.pid) == (Some(0x03eb), Some(0x6124)),
        "Select the active Native USB SAM-BA ROM port. Run fff info --mc Due"
    );
    let mut port = SerialMonitor::connect(target.serial_path()?, true)?;
    port.check_chip()?;
    load(&mut port, BASE, IMAGE)?;
    execute(&mut port, 0, 0)?;
    if !wired {
        return Ok(());
    }

    port.port.set_timeout(Duration::from_secs(3))?;
    let result = (|| {
        execute(&mut port, 1, 0)?;
        let flags = port.read_word(MAIL + 4)?;
        ensure!(flags & 3 == 3, "ATmega16U2 flash is locked");
        let original = read(&mut port)?;
        ensure!(read(&mut port)? == original, "Unstable ISP readback");
        let Some(next) = operation(&original)? else {
            return Ok(());
        };
        check_config(flags)?;
        ensure!(next.len() == FLASH, "Expected a full ATmega16U2 image");
        if flags & 0x800 != 0 {
            execute(&mut port, 6, 0)
                .context("EEPROM is not empty and EESAVE is off. Refusing chip erase")?;
        }
        execute(&mut port, 3, 0xac800000)?;
        // Restore the bootloader before writing the application reset vector.
        for (i, page) in next.as_chunks::<PAGE>().0.iter().enumerate().rev() {
            if page.iter().all(|&b| b == 0xff) {
                continue;
            }
            load(&mut port, DATA, page)?;
            execute(&mut port, 4, (i * PAGE) as u32)?;
        }
        ensure!(read(&mut port)? == next, "16U2 flash readback failed");
        Ok(())
    })();
    let release = execute(&mut port, 5, 0);
    result.and(release)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn applet_is_aligned_and_config_protects_locked_chips() {
        assert_eq!(&IMAGE[..4], &0x20010000u32.to_le_bytes());
        assert_eq!(&IMAGE[4..8], &(BASE + 9).to_le_bytes());
        assert!(IMAGE.len().is_multiple_of(4) && IMAGE.len() <= (MAIL - BASE) as usize);
        assert!(check_config(0xd9ff).is_ok());
        assert!(check_config(0xd9cf).is_err());
        assert!(check_config(0xdfff).is_err());
    }
}
