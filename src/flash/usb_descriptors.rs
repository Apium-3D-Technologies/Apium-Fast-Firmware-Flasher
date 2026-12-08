use super::*;
use crate::{boards, firmware::Segment, usb_name};
use std::time::{Duration, Instant};

// Klipper's ARM CDC descriptor table has the same layout on RP and STM32 as
// on SAM3X. ROM transport and sector geometry are specific to the controller.
fn profiles<'a>(suffix: &'a str) -> impl Iterator<Item = &'static Board> + 'a {
    boards::all().iter().filter(move |b| {
        let mcu = suffix.strip_suffix("xx").unwrap_or(suffix);
        let matches = b.mcu == suffix
            || (mcu.starts_with("stm32") && mcu.len() >= 9 && b.mcu.starts_with(mcu));
        matches && (b.supports(Protocol::Picoboot) || b.supports(Protocol::Stm32Dfu))
    })
}

pub(crate) fn suffix(d: &Device) -> Option<&str> {
    if (d.vid, d.pid) != (Some(0x1d50), Some(0x614e))
        || d.location.is_none()
        || d.boot_protocol.is_some()
        || d.usb_manufacturer.as_deref() != Some("Klipper")
    {
        return None;
    }
    let suffix = d.name.rsplit(['_', '-', ' ']).next()?;
    profiles(suffix).next().map(|_| suffix)
}

fn patch(board: &Board, original: &[u8], old: &str, new: &str) -> Result<Vec<Segment>> {
    let descriptor = |s: &str| -> Result<Vec<u8>> {
        let mut data = vec![0, 3];
        data.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        data[0] = data
            .len()
            .try_into()
            .context("USB descriptor exceeds 126 UTF-16 units")?;
        Ok(data)
    };
    let old = descriptor(old)?;
    let new = descriptor(new)?;
    let base = board.flash_start;
    let entry = sam::klipper::locate_product(base, original, &old)?;
    let pointer = u32::from_le_bytes(original[entry..entry + 4].try_into()?);
    let mut address = pointer;
    if new.len() > old.len() {
        let end = original
            .iter()
            .rposition(|b| *b != 0xff)
            .context("Empty firmware")?
            + 1;
        let offset = end.next_multiple_of(4);
        address = base
            .checked_add(offset.try_into()?)
            .context("Invalid flash address")?;
        // Use padding only in the final occupied application sector. Preserve
        // all later sectors, which can be reserved for settings or other images.
        let last_byte = base + (end - 1) as u32;
        let sector = board
            .controller()
            .sectors()
            .into_iter()
            .find(|r| r.start <= last_byte && last_byte < r.end)
            .context("Unknown application sector")?;
        ensure!(
            address + new.len() as u32 <= sector.end && offset + new.len() <= original.len(),
            "No space for the longer product in the last occupied application sector"
        );
    }
    let table = Segment {
        address: base + entry as u32,
        data: [address.to_le_bytes(), (new.len() as u32).to_le_bytes()].concat(),
    };
    let descriptor = Segment { address, data: new };
    let mut segments = vec![table, descriptor];
    segments.sort_by_key(|s| s.address);
    ensure!(
        segments[0].address + segments[0].data.len() as u32 <= segments[1].address,
        "Overlapping descriptor table"
    );
    Ok(segments)
}

pub(crate) fn write(
    target: &Device,
    new: &str,
    cancel: &Cancel,
    report: &mut impl FnMut(Progress),
) -> Result<std::path::PathBuf> {
    let suffix = suffix(target).context("Unrecognized Klipper ARM connection")?;
    let pico = matches!(suffix, "rp2040" | "rp2350");
    let protocol = if pico {
        Protocol::Picoboot
    } else {
        Protocol::Stm32Dfu
    };
    let mut candidates = profiles(suffix)
        .filter(|b| b.supports(protocol))
        .collect::<Vec<_>>();
    let mut job = Job {
        cancel,
        progress: report,
        changed: false,
        stage: None,
        evidence: Default::default(),
        prepared: Default::default(),
    };
    let timeout = Duration::from_secs(60);
    let boot = if pico {
        let board = candidates.first().context("No matching Pico ROM profile")?;
        self::pico::enter_bootsel(target, board, false, timeout, &mut job)?
    } else {
        job.emit(
            Stage::WaitingForBootloader,
            "Enter STM32 ROM USB DFU at the selected USB port. Release BOOT0 after entry so the application can restart.",
            None,
        );
        let deadline = Instant::now() + timeout;
        loop {
            job.wait()?;
            if let Some(boot) = devices::scan()?
                .into_iter()
                .find(|device| device.location == target.location && device.boot_ready(protocol))
            {
                break boot;
            }
            ensure!(
                Instant::now() < deadline,
                "Timed out waiting for the selected controller in ROM programming mode"
            );
        }
    };
    if !pico {
        let (base, sizes) = dfu::inspect(&boot)?;
        candidates.retain(|b| {
            b.controller().flash_start == base
                && b.controller()
                    .sectors()
                    .iter()
                    .map(|s| s.end - s.start)
                    .eq(sizes.iter().copied())
        });
    }
    // Prefer the largest protected boot region that matches valid installed
    // application vectors. Geometry has to agree again inside the writer.
    candidates.sort_by_key(|b| (std::cmp::Reverse(b.flash_start), b.flash_end));
    candidates.dedup_by_key(|b| (b.flash_start, b.flash_end));
    for board in candidates {
        let boot = boot.revalidate(&devices::scan()?)?;
        let original = if pico {
            self::pico::extract(board, &boot, &mut job)?
        } else {
            dfu::extract(board, &boot, &mut job)?
        };
        if !pico
            && board
                .controller()
                .validate_boot_vectors(&original[..8], board.flash_start, board.flash_end)
                .is_err()
        {
            continue;
        }
        let segments = patch(board, &original, &target.name, new)?;
        let backup = usb_name::backup(&board.mcu, &original)?;
        let plan = Prepared {
            board,
            protocol,
            device: Some(boot.clone()),
            settings: Settings::default(),
            erase_only: None,
            firmware: Firmware {
                segments,
                uf2: None,
                name: "Klipper USB descriptors".into(),
                source_sha256: None,
            },
        };
        boot.revalidate(&devices::scan()?)?;
        let result = if pico {
            self::pico::run(&plan, &boot, &mut job)
        } else {
            dfu::run(&plan, &boot, &mut job)
        };
        result.with_context(|| {
            format!(
                "Original application at {:#010x}: {}",
                board.flash_start,
                backup.display()
            )
        })?;
        return Ok(backup);
    }
    bail!("ROM geometry and installed application do not match a supported {suffix} profile")
}
