use super::*;
use nusb::{
    MaybeFuture,
    transfer::{ControlIn, ControlOut, ControlType, Recipient},
};

pub(super) fn candidate(d: &Device) -> bool {
    d.location.is_some()
        && d.boot_protocol.is_none()
        && matches!(
            (d.vid, d.pid, d.usb_revision),
            (Some(0x0403), Some(0x6001), Some(0x0600))
                | (Some(0x0403), Some(0x6015), Some(0x1000))
                | (Some(0x10c4), Some(0xea60), _)
        )
}

pub(super) fn selected(d: &Device) -> Result<nusb::DeviceInfo> {
    nusb::list_devices()
        .wait()?
        .find(|i| {
            d.attachment == format!("{:?}", i.id())
                && d.vid == Some(i.vendor_id())
                && d.pid == Some(i.product_id())
                && d.usb_revision == Some(i.device_version())
        })
        .context("The selected USB attachment changed")
}

pub(super) fn enumerated_values(d: &Device) -> Result<Strings> {
    let info = selected(d)?;
    Ok(Strings {
        product: info.get_product_string().wait()?,
        manufacturer: info.get_manufacturer_string().wait()?,
        serial: info.get_serial_number_string().wait()?,
    })
}

enum Usb {
    Direct {
        device: nusb::Device,
        #[cfg(windows)]
        interface: nusb::Interface,
    },
    #[cfg(windows)]
    D2xx(super::d2xx::Ftdi),
}
impl Usb {
    fn open(d: &Device) -> Result<Self> {
        let direct = || -> Result<Self> {
            let device = selected(d)?.open().wait().context(
                "Cannot access USB configuration; check device permissions or USB driver",
            )?;
            #[cfg(windows)]
            let interface=device.claim_interface(0).wait().context("This interface requires WinUSB for raw USB configuration. WSL USB passthrough also supports the native serial driver.")?;
            Ok(Self::Direct {
                device,
                #[cfg(windows)]
                interface,
            })
        };
        #[cfg(windows)]
        if d.vid == Some(0x0403) {
            return direct().or_else(|raw| {
                super::d2xx::Ftdi::open(d).map(Self::D2xx).with_context(|| {
                    format!("WinUSB unavailable ({raw:#}); FTDI D2XX access also failed")
                })
            });
        }
        direct()
    }
    fn cycle(&self) {
        match self {
            Self::Direct { device, .. } => {
                let _ = device.reset().wait();
            }
            #[cfg(windows)]
            Self::D2xx(driver) => driver.cycle(),
        }
    }
    fn read(&self, request: u8, value: u16, index: u16, length: u16) -> Result<Vec<u8>> {
        let endpoint = match self {
            #[cfg(windows)]
            Self::D2xx(d) => {
                return match request {
                    0x90 => d.read_word(index),
                    10 => d.latency(),
                    _ => bail!("Invalid D2XX read"),
                };
            }
            #[cfg(windows)]
            Self::Direct { interface, .. } => interface,
            #[cfg(not(windows))]
            Self::Direct { device } => device,
        };
        let data = endpoint
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    length,
                },
                Duration::from_secs(2),
            )
            .wait()?;
        ensure!(
            data.len() == usize::from(length),
            "Incomplete USB configuration read"
        );
        Ok(data)
    }
    fn send(&self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<()> {
        let endpoint = match self {
            #[cfg(windows)]
            Self::D2xx(d) => {
                return match request {
                    0x91 => d.write_word(index, value),
                    9 => d.set_latency(value.try_into()?),
                    _ => bail!("Invalid D2XX write"),
                };
            }
            #[cfg(windows)]
            Self::Direct { interface, .. } => interface,
            #[cfg(not(windows))]
            Self::Direct { device } => device,
        };
        Ok(endpoint
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request,
                    value,
                    index,
                    data,
                },
                Duration::from_secs(2),
            )
            .wait()?)
    }

    fn image(&self, d: &Device) -> Result<(Backend, Vec<u8>)> {
        ensure!(candidate(d), "Unknown USB bridge");
        if d.vid == Some(0x0403) {
            let (chip, size, header) = if d.pid == Some(0x6015) {
                (Backend::FtX, 256, [3, 4, 0x15, 0x60, 0, 0x10])
            } else {
                (Backend::Ft232r, 128, [3, 4, 1, 0x60, 0, 6])
            };
            let mut image = Vec::with_capacity(size);
            for address in 0..size / 2 {
                image.extend(self.read(0x90, 0, address as u16, 2)?);
            }
            ensure!(image[2..8] == header, "Unrecognized FTDI EEPROM header");
            ensure!(
                ft_checksum(&image) == image[size - 2..],
                "FTDI EEPROM checksum mismatch. Check the original configuration in fff/rename-backups before recovery."
            );
            return Ok((chip, image));
        }
        let part = self.read(0xff, 0x370b, 0, 1)?[0];
        match part {
            1..=3 => {
                let image = self.read(0xff, 0x3709, 0, 1024)?;
                ensure!(
                    image[0x1ff] == part && image[0x390..0x394] == [0xc4, 0x10, 0x60, 0xea],
                    "Unknown CP210x EEPROM layout"
                );
                ensure!(
                    image[1023] == 0xff && self.read(0xff, 0x370a, 0, 1)? == [0xff],
                    "CP210x EEPROM is locked"
                );
                Ok((Backend::Cp210x, image))
            }
            0x20..=0x22 => {
                let image = self.read(0xff, 0x000e, 0, 678)?;
                ensure!(
                    image[..3] == [0xa6, 2, 1]
                        && image[13..17] == [0xc4, 0x10, 0x60, 0xea]
                        && cp_checksum(&image) == image[676..],
                    "Unrecognized CP2102N configuration version or checksum"
                );
                ensure!(image[4] == 0xff, "CP2102N configuration updates are locked");
                Ok((Backend::Cp2102n, image))
            }
            _ => bail!("CP210x part 0x{part:02x} has no supported rewritable configuration"),
        }
    }
}

fn ft_checksum(image: &[u8]) -> [u8; 2] {
    image[..image.len() - 2]
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .filter(|(i, _)| image.len() != 256 || !(0x12..0x40).contains(i))
        .fold(0xaaaau16, |sum, (_, w)| {
            (sum ^ u16::from_le_bytes(*w)).rotate_left(1)
        })
        .to_le_bytes()
}

fn cp_checksum(image: &[u8]) -> [u8; 2] {
    let (mut a, mut b) = (0u32, 0u32);
    for &byte in &image[..676] {
        a = (a + u32::from(byte)) % 255;
        b = (a + b) % 255;
    }
    [
        if b == 0 { 255 } else { b as u8 },
        if a == 0 { 255 } else { a as u8 },
    ]
}

pub(super) fn decode(data: &[u8]) -> Result<String> {
    let size = usize::from(*data.first().context("Missing USB string descriptor")?);
    ensure!(
        size >= 2 && size.is_multiple_of(2) && size <= data.len() && data[1] == 3,
        "Invalid stored USB string descriptor"
    );
    Ok(String::from_utf16(
        &data[2..size]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|w| u16::from_le_bytes(*w))
            .collect::<Vec<_>>(),
    )?)
}

pub(super) fn encode(text: &str) -> Result<Vec<u8>> {
    let mut bytes = vec![0, 3];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes[0] = bytes
        .len()
        .try_into()
        .context("USB string exceeds 126 UTF-16 code units")?;
    Ok(bytes)
}

// These are byte offsets and slot capacities in the Silicon Labs configuration
// arrays. CP2102N's version-1 layout is documented in AN978, table 1.1.
fn slots(backend: Backend) -> [(usize, usize); 3] {
    match backend {
        Backend::Cp2102n => [(60, 130), (191, 254), (450, 130)],
        Backend::Cp210x => [(0x3c3, 60), (0x208, 254), (0x307, 128)],
        _ => unreachable!(),
    }
}

fn ft_start(image: &[u8]) -> usize {
    if image.len() == 256 { 0xa0 } else { 0x18 }
}

fn ft_ranges(image: &[u8]) -> Result<[std::ops::Range<usize>; 3]> {
    let mut start = ft_start(image);
    let mut ranges = [0..0, 0..0, 0..0];
    for (i, range) in ranges.iter_mut().enumerate() {
        let offset = image[14 + i * 2];
        let size = usize::from(image[15 + i * 2]);
        ensure!(
            offset == (start as u8 | 0x80)
                && size >= 2
                && start + size <= image.len() - 2
                && usize::from(image[start]) == size,
            "Unsupported FT232R string allocation"
        );
        *range = start..start + size;
        start += size;
    }
    Ok(ranges)
}

pub(super) fn inspect(d: &Device, values: &mut Strings) -> Result<(Backend, Vec<Field>, Vec<u8>)> {
    let usb = Usb::open(d)?;
    let (backend, image) = usb.image(d)?;
    let live = enumerated_values(d)?;
    let ranges = if matches!(backend, Backend::Ft232r | Backend::FtX) {
        ft_ranges(&image)?
    } else {
        slots(backend).map(|(start, size)| start..start + size)
    };
    let mut writable = Vec::new();
    for (field, range) in FIELDS.into_iter().zip(ranges) {
        let stored = decode(&image[range])?;
        // CP2102N can generate its serial from silicon. Setting a custom
        // serial selects the user serial descriptor in the same transaction.
        let internal = backend == Backend::Cp2102n && field == Field::Serial && image[449] != 0;
        if live.field(field) == Some(stored.as_str()) || internal {
            writable.push(field);
        }
    }
    ensure!(
        !writable.is_empty(),
        "Stored descriptors differ from the active USB configuration"
    );
    *values = live;
    Ok((backend, writable, image))
}

pub(super) fn patch(identity: &Identity, next: &Strings) -> Result<Vec<u8>> {
    let mut image = identity.image.clone();
    if matches!(identity.backend, Backend::Ft232r | Backend::FtX) {
        let start = ft_start(&image);
        let limit = image.len() - 2;
        let ranges = ft_ranges(&image)?;
        let old_end = ranges[2].end;
        let mut bytes = Vec::new();
        for (i, (field, range)) in FIELDS.into_iter().zip(ranges).enumerate() {
            let desc = if identity.values.field(field) == next.field(field) {
                image[range].to_vec()
            } else {
                encode(next.field(field).context("Missing FTDI field")?)?
            };
            image[14 + 2 * i] = (start + bytes.len()) as u8 | 0x80;
            image[15 + 2 * i] = desc.len() as u8;
            bytes.extend(desc);
        }
        let end = start + bytes.len();
        // Preserve the FTDI PnP trailer and user area. Refuse growth into
        // occupied EEPROM space. Keep the trailer adjacent to the strings.
        let trailer = if image[old_end..limit].starts_with(&[2, 3, 0]) {
            3
        } else {
            0
        };
        ensure!(
            end + trailer <= limit,
            "Combined strings exceed FTDI EEPROM capacity"
        );
        if end != old_end {
            let user = &image[old_end + trailer..limit];
            ensure!(
                user.iter().all(|b| *b == 0) || user.iter().all(|b| *b == 0xff),
                "Changing the combined string length would move the start of the populated FTDI user area"
            );
        }
        bytes.extend_from_slice(&image[old_end..old_end + trailer]);
        let padding = image
            .get(old_end + trailer)
            .copied()
            .filter(|v| *v == 0xff)
            .unwrap_or(0);
        image[start..old_end + trailer].fill(padding);
        image[start..end + trailer].copy_from_slice(&bytes);
        let checksum = ft_checksum(&image);
        image[limit..].copy_from_slice(&checksum);
    } else {
        for (field, (start, capacity)) in FIELDS.into_iter().zip(slots(identity.backend)) {
            if next.field(field) == identity.values.field(field) {
                continue;
            }
            let desc = encode(next.field(field).context("Missing USB string")?)?;
            ensure!(
                desc.len() <= capacity,
                "{} exceeds the storage capacity of {} UTF-16 units",
                field.label(),
                capacity / 2 - 1
            );
            image[start..start + desc.len()].copy_from_slice(&desc);
            if identity.backend == Backend::Cp2102n && field == Field::Serial {
                image[449] = 0;
            }
        }
        if identity.backend == Backend::Cp2102n {
            let checksum = cp_checksum(&image);
            image[676..].copy_from_slice(&checksum);
        }
    }
    Ok(image)
}

fn write_ftdi_words(
    chip: Backend,
    from: &[u8],
    to: &[u8],
    mut write_word: impl FnMut(u16, u16) -> Result<()>,
) -> Result<()> {
    // The FT232R latches the even word and commits both words on the odd
    // request. An isolated checksum write can corrupt its left neighbour.
    let group_bytes = if chip == Backend::Ft232r { 4 } else { 2 };
    ensure!(
        from.len() == to.len() && to.len().is_multiple_of(group_bytes),
        "Invalid FTDI image size"
    );
    for (group, (old, new)) in from
        .chunks_exact(group_bytes)
        .zip(to.chunks_exact(group_bytes))
        .enumerate()
    {
        if old != new {
            for (word, &value) in new.as_chunks::<2>().0.iter().enumerate() {
                let address = group * (group_bytes / 2) + word;
                write_word(address.try_into()?, u16::from_le_bytes(value))?;
            }
        }
    }
    Ok(())
}

pub(super) fn write(
    d: &Device,
    identity: &Identity,
    next: &Strings,
    cancel: &Cancel,
) -> Result<PathBuf> {
    let expected = patch(identity, next)?;
    let usb = Usb::open(d)?;
    let (chip, original) = usb.image(d)?;
    ensure!(
        chip == identity.backend && original == identity.image,
        "USB EEPROM changed since review; inspect the device again"
    );
    let file = backup(
        match chip {
            Backend::Ft232r => "ft232r",
            Backend::FtX => "ft-x",
            Backend::Cp2102n => "cp2102n",
            _ => "cp210x",
        },
        &original,
    )?;
    ensure!(!cancel.requested(), "Cancelled before writing EEPROM");
    let program = |from: &[u8], to: &[u8]| -> Result<()> {
        match chip {
            Backend::Ft232r | Backend::FtX => {
                write_ftdi_words(chip, from, to, |address, value| {
                    usb.send(0x91, value, address, &[])
                })?;
            }
            Backend::Cp210x => usb.send(0xff, 0x3709, 0, to)?,
            Backend::Cp2102n => usb.send(0xff, 0x370f, 0, to)?,
            _ => unreachable!(),
        }
        ensure!(
            usb.image(d)?.1 == to,
            "USB EEPROM readback differs from requested data"
        );
        Ok(())
    };
    let latency = if chip == Backend::Ft232r {
        let old = usb.read(10, 0, 1, 1)?[0];
        usb.send(9, 0x77, 1, &[])?;
        Some(old)
    } else {
        None
    };
    let result = update_with_restore(&original, &expected, program)
        .with_context(|| format!("Original USB configuration: {}", file.display()));
    let restore_latency = latency
        .map(|value| usb.send(9, value.into(), 1, &[]))
        .transpose();
    result?;
    restore_latency.with_context(||format!("Configuration written and verified, but restoring the FTDI latency timer failed. Backup: {}",file.display()))?;
    usb.cycle(); // Some hosts require physical reconnection.
    Ok(file)
}

fn update_with_restore(
    original: &[u8],
    expected: &[u8],
    mut program: impl FnMut(&[u8], &[u8]) -> Result<()>,
) -> Result<()> {
    if let Err(update) = program(original, expected) {
        return match program(expected, original) {
            Ok(()) => Err(update).context("Update failed. Original EEPROM restored and verified"),
            Err(restore) => Err(update).context(format!(
                "Update failed. Restoration also failed: {restore:#}"
            )),
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ft232r_commits_both_halves_including_checksum_neighbour_and_rollback() -> Result<()> {
        let before = [0; 128];
        let mut after = before;
        after[32] = 5; // changed even word
        after[46] = 7; // changed odd word
        after[126] = 9; // final checksum
        let mut memory = before;
        let mut latch = 0xbad0u16;
        for (from, to) in [(&before, &after), (&after, &before)] {
            let mut addresses = Vec::new();
            write_ftdi_words(Backend::Ft232r, from, to, |address, value| {
                addresses.push(address);
                if address % 2 == 0 {
                    latch = value;
                } else {
                    let offset = usize::from(address) * 2;
                    memory[offset - 2..offset].copy_from_slice(&latch.to_le_bytes());
                    memory[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
                }
                Ok(())
            })?;
            assert_eq!(addresses, [16, 17, 22, 23, 62, 63]);
            assert_eq!(&memory, to);
        }
        Ok(())
    }

    fn identity(backend: Backend, image: Vec<u8>) -> Identity {
        Identity {
            backend,
            image,
            writable: FIELDS.to_vec(),
            reason: String::new(),
            values: Strings {
                manufacturer: Some("Apium".into()),
                product: Some("Fan".into()),
                serial: Some("A1".into()),
            },
        }
    }

    fn ftdi(backend: Backend) -> Identity {
        let size = if backend == Backend::Ft232r { 128 } else { 256 };
        let mut id = identity(backend, vec![0xff; size]);
        let mut start = ft_start(&id.image);
        for (i, field) in FIELDS.into_iter().enumerate() {
            let bytes = encode(id.values.field(field).unwrap()).unwrap();
            id.image[14 + 2 * i] = start as u8 | 0x80;
            id.image[15 + 2 * i] = bytes.len() as u8;
            id.image[start..start + bytes.len()].copy_from_slice(&bytes);
            start += bytes.len();
        }
        id.image[start..start + 3].copy_from_slice(&[2, 3, 0]);
        let checksum = ft_checksum(&id.image);
        id.image[size - 2..].copy_from_slice(&checksum);
        id
    }

    #[test]
    fn ftdi_repack_preserves_trailer_reserved_words_and_unedited_strings() -> Result<()> {
        for chip in [Backend::Ft232r, Backend::FtX] {
            let mut id = ftdi(chip);
            for name in ["Mühlentür", "F", "Fan Control"] {
                let edit = Strings {
                    product: Some(name.into()),
                    ..Default::default()
                };
                let next = id.validate(&edit)?;
                let updated = patch(&id, &next)?;
                let [manufacturer, product, serial] = ft_ranges(&updated)?;
                assert_eq!(decode(&updated[manufacturer])?, "Apium");
                assert_eq!(decode(&updated[product])?, name);
                assert_eq!(decode(&updated[serial.clone()])?, "A1");
                assert_eq!(&updated[serial.end..serial.end + 3], &[2, 3, 0]);
                assert_eq!(&updated[..14], &id.image[..14]);
                assert_eq!(
                    &updated[20..ft_start(&updated)],
                    &id.image[20..ft_start(&updated)]
                );
                assert_eq!(&updated[updated.len() - 2..], ft_checksum(&updated));
                id.image = updated;
                id.values = next;
            }
        }
        Ok(())
    }

    #[test]
    fn ftdi_rejects_malformed_pointers_and_growth_into_user_data() -> Result<()> {
        let mut id = ftdi(Backend::Ft232r);
        id.image[120] = 0x42;
        let mut next = id.values.clone();
        next.product = Some("New".into());
        assert_eq!(patch(&id, &next)?[120], 0x42);
        next.product = Some("A longer label".into());
        assert!(patch(&id, &next).is_err());
        id.image[16] = 0;
        assert!(ft_ranges(&id.image).is_err());
        assert!(encode(&"😀".repeat(64)).is_err());
        assert!(decode(&[4, 3, 0, 0xd8]).is_err());
        Ok(())
    }

    #[test]
    fn silicon_labs_changes_only_selected_slot_and_checksum() -> Result<()> {
        for (chip, size) in [(Backend::Cp210x, 1024), (Backend::Cp2102n, 678)] {
            let mut id = identity(chip, vec![0x5a; size]);
            let (start, capacity) = slots(chip)[2];
            if chip == Backend::Cp2102n {
                id.image[449] = 1;
            }
            let mut next = id.values.clone();
            next.serial = Some("B023".into());
            let mut expected = id.image.clone();
            let encoded = encode("B023")?;
            expected[start..start + encoded.len()].copy_from_slice(&encoded);
            if chip == Backend::Cp2102n {
                expected[449] = 0;
                let checksum = cp_checksum(&expected);
                expected[676..].copy_from_slice(&checksum);
            }
            assert_eq!(patch(&id, &next)?, expected);
            next.serial = Some("X".repeat(capacity / 2));
            assert!(patch(&id, &next).is_err());
        }
        Ok(())
    }

    #[test]
    fn failed_write_restores_original_through_same_transport() {
        let mut calls = 0;
        let error = update_with_restore(&[1, 2], &[3, 4], |from, to| {
            calls += 1;
            if calls == 1 {
                assert_eq!(from, &[1, 2]);
                bail!("readback mismatch")
            }
            assert_eq!(to, &[1, 2]);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(calls, 2);
        assert!(error.to_string().contains("restored and verified"));
    }
}
