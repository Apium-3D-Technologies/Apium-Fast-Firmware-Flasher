use super::*;
use nusb::{
    MaybeFuture,
    transfer::{ControlIn, ControlOut, ControlType, Recipient},
};

pub(crate) const DFU_IDS: [(u16, u16); 2] = [(0x03eb, 0x2fee), (0x03eb, 0x2fef)];

fn boot_id(d: &Device, backend: Backend) -> (u16, u16) {
    match (backend, d.pid) {
        (Backend::MuxTo, _) => (0x2341, 0x5058),
        (_, Some(0x0010 | 0x0001)) => DFU_IDS[0],
        _ => DFU_IDS[1],
    }
}

pub(super) fn instructions(d: &Device, kind: Backend) -> &'static str {
    match (kind, d.pid) {
        (Backend::MuxTo, _) => {
            "After confirmation, enter MuxTO bootloader mode at the selected Nano Every USB port."
        }
        (_, Some(0x0042 | 0x0242 | 0x0043 | 0x0243)) => {
            "After confirmation, briefly connect RESET and GND on the USB bridge's six-pin header next to the USB socket (the two innermost pins). The board RESET button restarts the main MCU."
        }
        _ => {
            "After confirmation, enter DFU on the USB-to-serial chip at the selected port using the board revision's DFU procedure. The board RESET button restarts the main MCU."
        }
    }
}

pub(super) fn backend(d: &Device) -> Option<Backend> {
    if !matches!(d.vid, Some(0x2341 | 0x2a03)) || d.location.is_none() || d.boot_protocol.is_some()
    {
        return None;
    }
    match d.pid? {
        0x0243 | 0x0242 | 0x0043 | 0x0042 | 0x0010 | 0x0001 => Some(Backend::ArduinoDfu),
        0x0058 if d.vid == Some(0x2341) => Some(Backend::MuxTo),
        _ => None,
    }
}

// Ranges are allocated descriptor slots in the upstream application binaries.
// Compare every other byte, including application padding, before any write.
struct Layout {
    product_id: u16,
    size: usize,
    slots: [(usize, usize); 2],
    hash: &'static str,
    // The production Uno/Mega Rev3 image provides a zero-length product at
    // 0x120. Its descriptor callback loads the address into AVR register Z.
    relocate_product: bool,
}

pub(super) fn image_for(d: &Device, original: &[u8], edits: &Strings) -> Result<Vec<u8>> {
    let mux = backend(d) == Some(Backend::MuxTo);
    for layout in LAYOUTS
        .iter()
        .filter(|l| Some(l.product_id) == d.pid && l.size == original.len())
    {
        let mut canonical = original.to_vec();
        let product_slot = layout.slots[1].0;
        if layout.relocate_product {
            // Only our exact relocated pointer and a well-formed descriptor
            // are accepted in the formerly unused final 256 bytes.
            let previous = &original[0x4b0..0x4b4];
            let slot = &original[product_slot..];
            if previous == [0xe0, 0xe2, 0xf1, 0xe0] {
                if !slot.iter().all(|&b| b == 0xff) {
                    continue;
                }
            } else if previous == [0xe0, 0xe0, 0xff, 0xe2] {
                let len = usize::from(slot[0]);
                if super::bridge::decode(slot).is_err() || !slot[len..].iter().all(|&b| b == 0xff) {
                    continue;
                }
            } else {
                continue;
            }
            canonical[0x4b0..0x4b4].copy_from_slice(&[0xe0, 0xe2, 0xf1, 0xe0]);
        }
        for (start, size) in layout.slots {
            canonical[start..start + size].fill(0);
        }
        if crate::checksum::sha256(&canonical) != layout.hash {
            continue;
        }
        let mut updated = original.to_vec();
        for (index, field) in [Field::Manufacturer, Field::Product]
            .into_iter()
            .enumerate()
        {
            let Some(name) = edits.field(field) else {
                continue;
            };
            let (start, size) = layout.slots[index];
            let encoded = if mux {
                ensure!(name.is_ascii(), "MuxTO supports printable ASCII strings");
                let mut bytes = name.as_bytes().to_vec();
                bytes.push(0);
                bytes
            } else {
                super::bridge::encode(name)?
            };
            ensure!(
                encoded.len() <= size,
                "{} exceeds the {}-byte slot in this firmware",
                field.label(),
                size
            );
            let fill = if layout.relocate_product && field == Field::Product {
                0xff
            } else {
                0
            };
            updated[start..start + size].fill(fill);
            updated[start..start + encoded.len()].copy_from_slice(&encoded);
            if layout.relocate_product && field == Field::Product {
                updated[0x4b0..0x4b4].copy_from_slice(&[0xe0, 0xe0, 0xff, 0xe2]); // LDI Z, 0x2f00
            }
        }
        return Ok(updated);
    }
    bail!(
        "USB bridge application differs from the supported Arduino firmware images. Original firmware retained."
    )
}

fn boot_device(d: &Device, backend: Backend, cancel: &Cancel) -> Result<Device> {
    let (vid, pid) = boot_id(d, backend);
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        ensure!(
            !cancel.requested(),
            "Cancelled while waiting for the USB bridge"
        );
        let matches = devices::scan()?
            .into_iter()
            .filter(|c| c.location == d.location && c.vid == Some(vid) && c.pid == Some(pid))
            .collect::<Vec<_>>();
        if matches.len() == 1 {
            return Ok(matches.into_iter().next().unwrap());
        }
        thread::sleep(devices::POLL_INTERVAL);
    }
    bail!(
        "Timed out waiting for {vid:04x}:{pid:04x} at the selected USB port. {} In WSL, check that usbipd forwards the bootloader as well.",
        instructions(d, backend)
    )
}

struct Flip {
    interface: nusb::Interface,
    transaction: u16,
}

impl Flip {
    fn open(boot: &Device) -> Result<Self> {
        let handle = bridge::selected(boot)?
            .open()
            .wait()
            .context("Cannot open Arduino USB bridge DFU; check USB permissions or WinUSB")?;
        let config = handle.active_configuration()?;
        let mut interfaces = config
            .interface_alt_settings()
            .filter(|alt| alt.class() == 0xfe && alt.subclass() == 1 && alt.protocol() == 2);
        let number = interfaces
            .next()
            .context("Missing Atmel DFU interface")?
            .interface_number();
        ensure!(interfaces.next().is_none(), "Ambiguous Atmel DFU interface");
        Ok(Self {
            interface: handle.claim_interface(number).wait()?,
            transaction: 0,
        })
    }
    fn download(&mut self, data: &[u8]) -> Result<()> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: 1,
                    value: self.transaction,
                    index: u16::from(self.interface.interface_number()),
                    data,
                },
                Duration::from_secs(3),
            )
            .wait()?;
        self.transaction = self.transaction.wrapping_add(1);
        Ok(())
    }
    fn receive(&self, request: u8, value: u16, length: u16) -> Result<Vec<u8>> {
        let data = self
            .interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request,
                    value,
                    index: u16::from(self.interface.interface_number()),
                    length,
                },
                Duration::from_secs(3),
            )
            .wait()?;
        ensure!(data.len() == usize::from(length), "Incomplete DFU response");
        Ok(data)
    }
    fn read(&mut self, size: usize) -> Result<Vec<u8>> {
        let mut image = Vec::with_capacity(size);
        for start in (0..size).step_by(128) {
            let [a, b] = (start as u16).to_be_bytes();
            let [c, d] = (start as u16 + 127).to_be_bytes();
            self.download(&[3, 0, a, b, c, d])?;
            image.extend(self.receive(2, self.transaction, 128).context(
                "Cannot read bridge application; the DFU bootloader may be read protected",
            )?);
            self.transaction = self.transaction.wrapping_add(1);
        }
        Ok(image)
    }
    fn write_page(&mut self, addr: u16, page: &[u8]) -> Result<()> {
        let [a, b] = addr.to_be_bytes();
        let [c, d] = (addr + 127).to_be_bytes();
        let mut packet = vec![0; 32];
        packet[..6].copy_from_slice(&[1, 0, a, b, c, d]);
        packet.extend_from_slice(page);
        packet.extend_from_slice(&[
            0, 0, 0, 0, 16, b'D', b'F', b'U', 1, 16, 255, 255, 255, 255, 255, 255,
        ]);
        self.download(&packet)?;
        ensure!(
            self.receive(3, 0, 6)?[0] == 0,
            "Atmel DFU page programming failed at {addr:#06x}"
        );
        Ok(())
    }
}

pub(super) fn write(
    d: &Device,
    kind: Backend,
    edits: &Strings,
    cancel: &Cancel,
    report: &mut impl FnMut(Progress),
) -> Result<PathBuf> {
    let (vid, pid) = boot_id(d, kind);
    report(Progress {
        stage: Stage::WaitingForBootloader,
        message: format!("Waiting for {vid:04x}:{pid:04x}. {}", instructions(d, kind)),
        fraction: None,
    });
    let boot = boot_device(d, kind, cancel)?;
    if kind == Backend::MuxTo {
        return flash::rename_muxto(&boot, cancel, report, |image| image_for(d, image, edits));
    }
    let mut flip = Flip::open(&boot)?;
    let size = if boot.pid == Some(0x2fee) {
        4096
    } else {
        12288
    };
    let original = flip.read(size)?;
    let updated = image_for(d, &original, edits)?;
    let file = backup("arduino-usbserial", &original)?;
    ensure!(!cancel.requested(), "Cancelled before programming");
    report(Progress {
        stage: Stage::Writing,
        message: format!(
            "Updating bridge application pages. Backup: {}",
            file.display()
        ),
        fraction: None,
    });
    program(&mut flip, &original, &updated)
        .with_context(|| format!("Original Arduino bridge application: {}", file.display()))?;
    Ok(file)
}

fn program(flip: &mut Flip, original: &[u8], updated: &[u8]) -> Result<()> {
    let size = original.len();
    // Write the relocated descriptor before the page referencing it.
    for (i, (old, new)) in original
        .as_chunks::<128>()
        .0
        .iter()
        .zip(updated.as_chunks::<128>().0.iter())
        .enumerate()
        .rev()
    {
        if old != new {
            flip.write_page((128 * i) as u16, new)?
        }
    }
    ensure!(
        flip.read(size)? == updated,
        "Arduino bridge firmware readback failed"
    );
    flip.download(&[4, 3, 0])?;
    // A successful restart can disconnect before the status stage.
    let _ = flip.download(&[]);
    Ok(())
}

pub(crate) fn due_dfu(d: &Device) -> bool {
    super::fff::loader(d) || (d.vid, d.pid) == (Some(DFU_IDS[1].0), Some(DFU_IDS[1].1))
}

pub(crate) const DUE_BRIDGE_HASH: &str =
    "3bf1a8a59ab645519e581dd41b1458a1fa3ebcde62d95b384fcfa43937ba9311";

pub(crate) fn due_application(original: &[u8], product: Option<&str>) -> Result<Vec<u8>> {
    ensure!(
        original.len() == 0x3000,
        "Expected a 12288-byte bridge application"
    );
    if original == super::fff::MODELS[0].image
        || crate::checksum::sha256(original) == DUE_BRIDGE_HASH
    {
        ensure!(
            product.is_none(),
            "Use fff rename on the running FFF Bridge"
        );
        return Ok(original.to_vec());
    }
    // Stock image hashes intentionally exclude both writable descriptor slots.
    // Validate them independently before accepting a replacement application.
    for (offset, size) in [(236, 50), (288, 46)] {
        let value = super::bridge::decode(&original[offset..offset + size])?;
        ensure!(
            !value.chars().any(char::is_control),
            "Invalid stored Due USB name"
        );
    }
    if let Some(name) = product {
        ensure!(
            !name.trim().is_empty() && !name.chars().any(char::is_control),
            "Invalid USB product name"
        );
    }
    let due = Device {
        pid: Some(0x003d),
        ..Default::default()
    };
    image_for(
        &due,
        original,
        &Strings {
            product: product.map(str::to_owned),
            ..Default::default()
        },
    )
}

pub(crate) fn service_due_dfu(
    boot: &Device,
    operation: impl FnOnce(&[u8]) -> Result<Option<Vec<u8>>>,
) -> Result<()> {
    ensure!(
        due_dfu(boot),
        "Select the exact ATmega16U2 DFU endpoint shown by fff info --mc Due"
    );
    let mut flip = Flip::open(boot)?;
    let original = flip.read(0x3000)?;
    ensure!(flip.read(0x3000)? == original, "Unstable DFU readback");
    if let Some(updated) = operation(&original)? {
        ensure!(
            updated.len() == original.len(),
            "DFU can only update the application"
        );
        program(&mut flip, &original, &updated)?;
    }
    Ok(())
}

const LAYOUTS: &[Layout] = &[
    // Arduino-usbserial-atmega16u2-Mega2560-Rev3.hex
    Layout {
        product_id: 0x0042,
        size: 12288,
        slots: [(236, 50), (12032, 256)],
        hash: "b1f8639f44b289bd67196819705c4db4d688619cc807c627860089bc3ed3dbf9",
        relocate_product: true,
    },
    // Arduino-usbserial-atmega16u2-Uno-Rev3.hex
    Layout {
        product_id: 0x0043,
        size: 12288,
        slots: [(236, 50), (12032, 256)],
        hash: "28551dda2a7f451d953a87e92e9a707062f1fce05d30e1d56342fa38a10bd6f0",
        relocate_product: true,
    },
    // Arduino-usbserial-mega.hex
    Layout {
        product_id: 0x0010,
        size: 4096,
        slots: [(236, 50), (288, 36)],
        hash: "97cbc4faacca8b2686f952d6ad57030764a02a28675a7d0ecf6582ebdff9c848",
        relocate_product: false,
    },
    // Arduino-usbserial-uno.hex
    Layout {
        product_id: 0x0001,
        size: 4096,
        slots: [(236, 50), (288, 24)],
        hash: "6ce25b08f352e4b2a0e5da0afcd220c41e8bd7d2bc19faa0c0070c784e5c8124",
        relocate_product: false,
    },
    // Genuino-usbserial-atmega16u2-Mega2560-R3.hex
    Layout {
        product_id: 0x0242,
        size: 12288,
        slots: [(174, 58), (136, 36)],
        hash: "f3f6e814836d02da0ca8b4e11d60567480657767a50ea281f9326ad169c55b59",
        relocate_product: false,
    },
    // Genuino-usbserial-atmega16u2-Uno-R3.hex
    Layout {
        product_id: 0x0243,
        size: 12288,
        slots: [(162, 58), (136, 24)],
        hash: "687737d350b163a1c4912614f5666b22d8895eaaff2c1597975fc4e30fd27278",
        relocate_product: false,
    },
    // Arduino-DUE-usbserial-prod-firmware-2012-11-05.hex
    Layout {
        product_id: 0x003d,
        size: 12288,
        slots: [(236, 50), (288, 46)],
        hash: "cab953f58a08d399e7824aa6274d46dad12a6b4aecf9eb5526e7cb4c83ff2358",
        relocate_product: false,
    },
    // Arduino-DUE-usbserial-prod-firmware-2013-02-05.hex
    Layout {
        product_id: 0x003d,
        size: 12288,
        slots: [(236, 50), (288, 46)],
        hash: "ae84db474da6e5abe6f0956069d3ba194933cd7f3302284e82de39c07cc9955e",
        relocate_product: false,
    },
    // MuxTO.bin
    Layout {
        product_id: 0x0058,
        size: 12288,
        slots: [(11632, 12), (11608, 19)],
        hash: "9e5234f2ad6ff83000c743821f9b1ed9e1049d988a3ee4f8c70c3907d4c92ee0",
        relocate_product: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unrecognized_bridge_images() {
        for layout in LAYOUTS {
            let device = Device {
                vid: Some(0x2341),
                pid: Some(layout.product_id),
                location: Some("usb:1:2".into()),
                ..Device::default()
            };
            assert!(image_for(&device, &vec![0xff; layout.size], &Strings::default()).is_err());
        }
    }

    // Supply application-only binary dumps (padded with 0xff to the application limit)
    // named 0.bin through 8.bin in LAYOUTS order, or dumps from the corresponding boards.
    #[test]
    #[ignore = "requires Arduino reference firmware dumps in FFF_BRIDGE_IMAGES"]
    fn repeated_edits_match_known_bridge_firmware() -> Result<()> {
        let dir = PathBuf::from(std::env::var("FFF_BRIDGE_IMAGES")?);
        for (i, layout) in LAYOUTS.iter().enumerate() {
            let original = fs::read(dir.join(format!("{i}.bin")))?;
            let device = Device {
                vid: Some(0x2341),
                pid: Some(layout.product_id),
                location: Some("usb:1:2".into()),
                ..Device::default()
            };
            let mut edits = Strings {
                manufacturer: Some("Apium".into()),
                product: Some("M220".into()),
                serial: None,
            };
            let updated = image_for(&device, &original, &edits)
                .with_context(|| format!("Reference image {i}"))?;
            edits.product = Some("M221".into());
            let renamed = image_for(&device, &updated, &edits)?;
            assert_ne!(updated, renamed);
            assert_eq!(renamed.len(), original.len());
            let mut unknown = original.clone();
            unknown[0] ^= 1;
            assert!(image_for(&device, &unknown, &edits).is_err());
        }
        Ok(())
    }
}
