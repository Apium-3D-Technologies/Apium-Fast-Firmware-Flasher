//! Bundled ATmega16U2 images. USB metadata only selects a candidate.
//! Read the installed application before permitting a board-specific write.
use super::*;
use std::io::Read;

pub(crate) const LOADER: &[u8; 4096] = include_bytes!("../../resources/bridge/loader.bin");
pub(crate) const LICENSE: &str = include_str!("../../resources/bridge/LICENSE-LUFA");
pub(crate) struct Model {
    pub id: u8,
    pub board: &'static str,
    pub name: &'static str,
    pub image: &'static [u8; 12288],
    pub stock: &'static [u16],
}

pub(crate) static MODELS: [Model; 3] = [
    Model {
        id: 1,
        board: "arduino-due-programming",
        name: "Due",
        image: include_bytes!("../../resources/bridge/due.bin"),
        stock: &[0x003d],
    },
    Model {
        id: 2,
        board: "arduino-uno-r3",
        name: "Uno R3",
        image: include_bytes!("../../resources/bridge/uno.bin"),
        stock: &[0x0043, 0x0243],
    },
    Model {
        id: 3,
        board: "arduino-mega-2560",
        name: "Mega 2560 R3",
        image: include_bytes!("../../resources/bridge/mega.bin"),
        stock: &[0x0042, 0x0242],
    },
];

pub(crate) fn model(vid: u16, pid: u16, revision: u16) -> Option<&'static Model> {
    if (vid, pid) != (0x1209, 1) {
        return None;
    }
    MODELS.iter().find(|m| revision == 0x1600 + u16::from(m.id))
}

pub(crate) fn detected(d: &Device) -> Option<&'static Model> {
    model(d.vid?, d.pid?, d.usb_revision?)
}

pub(crate) fn loader(d: &Device) -> bool {
    (d.vid, d.pid, d.usb_revision, d.usb_product.as_deref())
        == (Some(0x1209), Some(1), Some(0x1600), Some("FFF 16U2 Loader"))
}

pub(crate) fn wired(d: &Device) -> bool {
    (d.vid, d.pid) == (Some(0x03eb), Some(0x6124))
        && d.boot_ready(crate::boards::Protocol::SamBa)
        && d.ports.len() == 1
}

pub(crate) fn recognized(app: &[u8]) -> Option<&'static Model> {
    MODELS.iter().find(|m| {
        app == m.image
            || m.stock.iter().any(|&pid| {
                if pid == 0x003d {
                    return due_application(app, None).is_ok();
                }
                arduino::image_for(
                    &Device {
                        pid: Some(pid),
                        ..Default::default()
                    },
                    app,
                    &Strings::default(),
                )
                .is_ok()
            })
    })
}

pub(crate) fn maintenance(d: &Device, rate: u32) -> Result<Box<dyn serialport::SerialPort>> {
    let mut port = serialport::new(
        d.serial_path()?.to_str().context("Unsupported port name")?,
        57600,
    )
    .data_bits(serialport::DataBits::Seven)
    .parity(serialport::Parity::Odd)
    .stop_bits(serialport::StopBits::Two)
    .dtr_on_open(false)
    .timeout(Duration::from_secs(3))
    .open()?;
    port.clear(serialport::ClearBuffer::Input)?;
    for baud in [57600, 38400, rate] {
        port.set_baud_rate(baud)?;
        thread::sleep(Duration::from_millis(40));
    }
    Ok(port)
}

fn crc(data: &[u8]) -> u16 {
    let mut sum = 0xffffu16;
    for byte in data {
        sum ^= u16::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 {
                (sum >> 1) ^ 0x8408
            } else {
                sum >> 1
            };
        }
    }
    sum
}

pub(super) fn frame(next: &Strings) -> Result<Vec<u8>> {
    let mut data = vec![0; 186];
    for (field, slot) in FIELDS.into_iter().zip(data.chunks_mut(62)) {
        let text = next
            .field(field)
            .context("All three USB fields are required")?;
        ensure!(
            !text.trim().is_empty() && !text.chars().any(char::is_control),
            "Invalid {}",
            field.label()
        );
        if field == Field::Serial {
            ensure!(
                text.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                "Use letters, digits, - or _ for the serial"
            );
        }
        let encoded = bridge::encode(text)?;
        ensure!(
            encoded.len() <= slot.len(),
            "{} exceeds 30 UTF-16 code units",
            field.label()
        );
        slot[..encoded.len()].copy_from_slice(&encoded);
    }
    data.extend_from_slice(&crc(&data).to_le_bytes());
    Ok(data)
}

pub(super) fn configure(
    d: &Device,
    before: &Strings,
    next: &Strings,
    cancel: &Cancel,
) -> Result<PathBuf> {
    let model = detected(d).context("Expected FFF Bridge")?;
    let data = frame(next)?;
    let mut port = maintenance(d, 9600)?;
    let mut header = [0; 8];
    port.read_exact(&mut header)
        .context("Missing FFF Bridge handshake. No data sent")?;
    ensure!(
        header == format!("FFF16/{}\n", model.id).as_bytes(),
        "Bridge model mismatch"
    );
    let file = backup("fff-bridge-eeprom", &frame(before)?)?;
    ensure!(!cancel.requested(), "Cancelled before EEPROM write");
    let wire: String = data.iter().map(|b| format!("{b:02x}")).collect();
    port.write_all(wire.as_bytes())?;
    port.flush()?;
    let mut ack = [0; 3];
    port.read_exact(&mut ack)
        .with_context(|| format!("Missing EEPROM acknowledgement. Backup {}", file.display()))?;
    ensure!(
        &ack == b"OK\n",
        "EEPROM verification failed. Backup {}",
        file.display()
    );
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn images_have_distinct_verified_targets() {
        for m in &MODELS {
            assert_eq!(recognized(m.image).unwrap().board, m.board);
            assert!(crate::boards::get(m.board).is_ok());
            let mut corrupted = *m.image;
            corrupted[40] ^= 1;
            assert!(recognized(&corrupted).is_none());
        }
        assert!(model(0x1209, 1, 0x0102).is_none());
        assert!(model(0x1209, 1, 0x1600).is_none());
    }
    #[test]
    fn configuration_has_fixed_slots_and_ccitt_checksum() -> Result<()> {
        assert_eq!(crc(b"123456789"), 0x6f91);
        let mut settings = Strings {
            manufacturer: Some("FFF".into()),
            product: Some("Düse".into()),
            serial: Some("LAB_1".into()),
        };
        let packet = frame(&settings)?;
        assert_eq!(packet.len(), 188);
        assert_eq!(bridge::decode(&packet[62..124])?, "Düse");
        assert_eq!(bridge::decode(&packet[124..186])?, "LAB_1");
        settings.product = Some("x".repeat(31));
        assert!(frame(&settings).is_err());
        Ok(())
    }
}
