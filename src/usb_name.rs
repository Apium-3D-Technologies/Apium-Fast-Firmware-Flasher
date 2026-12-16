use std::{
    fs,
    io::Write,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::{
    devices::{self, Device},
    flash::{self, Cancel, Progress, Stage},
};
mod arduino;
pub(crate) mod due;
pub(crate) mod fff;
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use arduino::DFU_IDS;
pub(crate) use arduino::{DUE_BRIDGE_HASH, due_application, due_dfu, service_due_dfu};
mod bridge;
#[cfg(windows)]
mod d2xx;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Field {
    Manufacturer,
    Product,
    Serial,
}

pub(crate) const FIELDS: [Field; 3] = [Field::Manufacturer, Field::Product, Field::Serial];

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manufacturer => "Manufacturer",
            Self::Product => "Product",
            Self::Serial => "Serial number",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize)]
pub(crate) struct Strings {
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
}

impl Strings {
    pub fn check_expected(&self, expected: &Strings) -> Result<()> {
        ensure!(
            *expected != Self::default(),
            "Specify at least one expected USB descriptor"
        );
        for field in FIELDS {
            if let Some(value) = expected.field(field) {
                ensure!(
                    self.field(field) == Some(value),
                    "{}: expected {:?}, found {:?}",
                    field.label(),
                    value,
                    self.field(field)
                );
            }
        }
        Ok(())
    }

    fn from_device(d: &Device) -> Self {
        Self {
            manufacturer: d.usb_manufacturer.clone(),
            product: d.usb_product.clone(),
            serial: d.serial.clone(),
        }
    }
    pub fn field(&self, field: Field) -> Option<&str> {
        match field {
            Field::Manufacturer => &self.manufacturer,
            Field::Product => &self.product,
            Field::Serial => &self.serial,
        }
        .as_deref()
    }
    pub fn set(&mut self, field: Field, value: Option<String>) {
        *match field {
            Field::Manufacturer => &mut self.manufacturer,
            Field::Product => &mut self.product,
            Field::Serial => &mut self.serial,
        } = value;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Backend {
    ReadOnly,
    KlipperDue,
    KlipperArm,
    ArduinoDfu,
    FffBridge,
    MuxTo,
    Ft232r,
    FtX,
    Cp210x,
    Cp2102n,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Identity {
    pub values: Strings,
    pub backend: Backend,
    pub writable: Vec<Field>,
    pub reason: String,
    #[serde(skip)]
    image: Vec<u8>,
}

#[derive(Debug, thiserror::Error, Serialize)]
#[error(
    "USB storage was written and read back. Reconnect at {location} and retry verification. Backup: {backup:?}"
)]
pub(crate) struct PendingVerification {
    pub location: String,
    pub expected: Strings,
    pub backup: PathBuf,
}

pub(crate) fn read_current(target: &Device) -> Result<Strings> {
    bridge::enumerated_values(target)
}

pub(crate) fn verify_reconnected(target: &Device, expected: &Strings) -> Result<Device> {
    let location = target.location.as_deref().context("Missing USB location")?;
    let snapshot = devices::scan()?;
    let mut candidates = snapshot.into_iter().filter(|d| {
        d.location.as_deref() == Some(location)
            && d.vid == target.vid
            && d.pid == target.pid
            && d.usb_revision == target.usb_revision
    });
    let device = candidates
        .next()
        .context("Waiting for device at the selected USB port")?;
    ensure!(candidates.next().is_none(), "Ambiguous USB connection");
    ensure!(
        read_current(&device)? == *expected,
        "USB descriptors at {location} differ from the expected values"
    );
    Ok(device)
}

impl Identity {
    pub fn inspect(target: &Device) -> Self {
        let mut identity = Self {
            values: Strings::from_device(target),
            backend: Backend::ReadOnly,
            writable: vec![],
            reason: unsupported(target).into(),
            image: vec![],
        };
        let mut target_info = target.clone();
        if target_info.usb_revision.is_some()
            && let Ok(raw) = bridge::enumerated_values(target)
        {
            target_info.usb_manufacturer.clone_from(&raw.manufacturer);
            if let Some(product) = &raw.product {
                target_info.name.clone_from(product);
            }
            identity.values = raw;
        }
        let target = &target_info;
        if crate::detection::klipper_due_native(target) {
            if let Some(error) = target.access_issue(devices::AccessTransport::Serial) {
                identity.reason.clone_from(&error.message);
            } else {
                identity.backend = Backend::KlipperDue;
                identity.writable.push(Field::Product);
                identity.reason = "Klipper application flash; a firmware update can replace the product name. Manufacturer and serial are fixed by this firmware.".into();
                identity
                    .values
                    .product
                    .get_or_insert_with(|| target.name.clone());
            }
        } else if flash::usb_descriptors::suffix(target).is_some() {
            identity.backend = Backend::KlipperArm;
            identity.writable = vec![Field::Product];
            identity.reason = "Klipper application flash. Enter ROM programming mode when prompted. Keep the MCU suffix. Firmware updates can replace this name.".into();
        } else if fff::detected(target).is_some()
            && target.location.is_some()
            && target.ports.len() == 1
        {
            identity.backend = Backend::FffBridge;
            identity.writable = FIELDS.to_vec();
            identity.reason =
                "FFF Bridge EEPROM. Up to 30 UTF-16 units per field. USB reconnects automatically."
                    .into();
        } else if let Some(backend) = arduino::backend(target) {
            identity.backend = backend;
            identity.writable = vec![Field::Manufacturer, Field::Product];
            identity.reason = format!(
                "{} Firmware is checked before writing. The serial comes from silicon.",
                arduino::instructions(target, backend)
            );
        } else if bridge::candidate(target) {
            match bridge::inspect(target, &mut identity.values) {
                Ok((backend, fields, image)) => {
                    identity.backend = backend;
                    identity.writable = fields;
                    identity.image = image;
                    identity.reason = match backend {
                        Backend::Ft232r => "FT232R EEPROM",
                        Backend::FtX => "FT-X configuration memory",
                        Backend::Cp2102n => "CP2102N configuration memory",
                        _ => "CP210x EEPROM",
                    }
                    .into();
                }
                Err(error) => identity.reason = format!("{error:#}"),
            }
        }
        identity
    }

    pub fn validate(&self, edits: &Strings) -> Result<Strings> {
        let mut next = self.values.clone();
        for field in FIELDS {
            let Some(text) = edits.field(field) else {
                continue;
            };
            if Some(text) == self.values.field(field) {
                continue;
            }
            ensure!(
                self.writable.contains(&field),
                "{} is read-only. {}",
                field.label(),
                self.reason
            );
            ensure!(
                !text.trim().is_empty() && !text.chars().any(char::is_control),
                "Enter a nonempty {} without control characters",
                field.label()
            );
            next.set(field, Some(text.to_owned()));
        }
        if next == self.values {
            return Ok(next);
        }
        match self.backend {
            Backend::KlipperDue => {
                let name = next.product.as_deref().context("Missing product")?;
                let short = name
                    .strip_suffix("_sam3x8e")
                    .context("Keep the Klipper product suffix _sam3x8e")?;
                flash::klipper_product_name(short)?;
            }
            Backend::KlipperArm => {
                let old = self
                    .values
                    .product
                    .as_deref()
                    .context("Missing Klipper product")?;
                let suffix = old.rsplit(['_', '-', ' ']).next().unwrap();
                let new = next.product.as_deref().context("Missing product")?;
                ensure!(
                    new.rsplit(['_', '-', ' ']).next() == Some(suffix),
                    "Keep the MCU suffix {suffix}"
                );
                bridge::encode(new)?;
            }
            Backend::ArduinoDfu | Backend::MuxTo => {
                for field in [Field::Manufacturer, Field::Product] {
                    if let Some(value) = edits.field(field) {
                        bridge::encode(value)?;
                        ensure!(
                            self.backend != Backend::MuxTo || value.is_ascii(),
                            "MuxTO supports printable ASCII strings"
                        );
                    }
                }
            }
            Backend::FffBridge => {
                fff::frame(&next)?;
            }
            Backend::ReadOnly => bail!("{}", self.reason),
            _ => {
                bridge::patch(self, &next)?;
            }
        }
        Ok(next)
    }

    pub fn review(&self, next: &Strings) -> Vec<(&'static str, String)> {
        let mut rows = vec![("Storage", self.reason.clone())];
        for field in FIELDS {
            if next.field(field) != self.values.field(field) {
                rows.push((
                    field.label(),
                    format!(
                        "{} → {}",
                        self.values.field(field).unwrap_or("(absent)"),
                        next.field(field).unwrap_or("(absent)")
                    ),
                ));
            }
        }
        if next.serial != self.values.serial {
            rows.push((
                "Serial change",
                "Device aliases, serial paths and port assignments may need updating.".into(),
            ));
        }
        rows
    }

    pub fn apply(
        &self,
        target: &Device,
        edits: &Strings,
        cancel: &Cancel,
        reconnect_timeout: Option<Duration>,
        mut report: impl FnMut(Progress),
    ) -> Result<Device> {
        let next = self.validate(edits)?;
        let current = target.revalidate(&devices::scan()?)?;
        ensure!(!cancel.requested(), "Cancelled before writing");
        if next == self.values {
            return Ok(current);
        }
        let _lock = flash::lock_connection(&current, None)?;
        crate::access::release_port(&current)?;
        let snapshot = devices::scan()?;
        let mut current = target.revalidate(&snapshot)?;
        let live = read_current(&current)?;
        ensure!(
            live == self.values,
            "USB descriptors changed since review; inspect the device again"
        );
        current.usb_manufacturer.clone_from(&live.manufacturer);
        if matches!(self.backend, Backend::KlipperDue | Backend::KlipperArm)
            && let Some(product) = &live.product
        {
            current.name.clone_from(product);
        }
        let location = target
            .location
            .clone()
            .context("A physical USB location is required to verify reconnection")?;
        let send = |report: &mut dyn FnMut(Progress), stage, message: String| {
            report(Progress {
                stage,
                message,
                fraction: None,
            })
        };
        send(
            &mut report,
            Stage::Writing,
            "Preparing USB descriptor update".into(),
        );
        let backup = if self.backend == Backend::KlipperDue {
            ensure!(
                crate::detection::klipper_due_native(&current),
                "The selected firmware changed"
            );
            flash::rename_klipper(
                &current,
                flash::klipper_board_name(next.product.as_deref().unwrap()),
                cancel,
                &mut report,
            )?
        } else {
            if next.serial != self.values.serial {
                ensure!(
                    !snapshot.iter().any(|d| d.id != current.id
                        && d.vid == current.vid
                        && d.pid == current.pid
                        && d.serial == next.serial),
                    "Another attached device already uses this serial number"
                );
            }
            if self.backend == Backend::FffBridge {
                fff::configure(&current, &self.values, &next, cancel)?
            } else if self.backend == Backend::KlipperArm {
                flash::usb_descriptors::write(
                    &current,
                    next.product.as_deref().context("Missing product")?,
                    cancel,
                    &mut report,
                )?
            } else if matches!(self.backend, Backend::ArduinoDfu | Backend::MuxTo) {
                let mut changed = Strings::default();
                for field in FIELDS {
                    if self.values.field(field) != next.field(field) {
                        changed.set(field, next.field(field).map(str::to_owned));
                    }
                }
                arduino::write(&current, self.backend, &changed, cancel, &mut report)?
            } else {
                bridge::write(&current, self, &next, cancel)?
            }
        };
        send(
            &mut report,
            Stage::WaitingForReconnect,
            if self.backend == Backend::FffBridge {
                "Waiting for the renamed FFF Bridge".into()
            } else {
                format!(
                    "Unplug the controller and reconnect it to the same USB port ({location}). FFF will verify the USB descriptors automatically."
                )
            },
        );
        let pending = PendingVerification {
            location,
            expected: next,
            backup,
        };
        pending.wait(cancel, reconnect_timeout, |expected| {
            verify_reconnected(&current, expected)
        })
    }
}

impl PendingVerification {
    fn wait(
        self,
        cancel: &Cancel,
        timeout: Option<Duration>,
        mut verify: impl FnMut(&Strings) -> Result<Device>,
    ) -> Result<Device> {
        let start = Instant::now();
        while !cancel.requested() {
            if let Ok(verified) = verify(&self.expected) {
                return Ok(verified);
            }
            if timeout.is_some_and(|limit| start.elapsed() >= limit) {
                break;
            }
            thread::sleep(devices::POLL_INTERVAL);
        }
        Err(self.into())
    }
}

fn unsupported(d: &Device) -> &'static str {
    if d.programmer().is_some() || d.id.starts_with("probe:") {
        "USB identity belongs to the external programmer or debug probe."
    } else if d.boot_protocol.is_some() {
        "This USB identity belongs to the bootloader. Reconnect the application to inspect its USB identity."
    } else if matches!(d.vid, Some(0x1a86 | 0x0403 | 0x10c4)) {
        "No verified rewritable descriptor layout for this USB bridge variant."
    } else if d.vid.is_none() {
        "This connection exposes no USB device descriptors."
    } else {
        "The active USB interface has no identified writable descriptor layout."
    }
}

pub(crate) fn candidate(d: &Device) -> bool {
    fff::detected(d).is_some()
        || bridge::candidate(d)
        || arduino::backend(d).is_some()
        || flash::usb_descriptors::suffix(d).is_some()
}

pub(crate) fn backup(chip: &str, data: &[u8]) -> Result<PathBuf> {
    let dir = crate::aliases::configuration_root()?
        .join(crate::NAME)
        .join("rename-backups");
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(&format!("{chip}-"))
        .suffix(".bin")
        .tempfile_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    Ok(file.keep()?.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written() -> PendingVerification {
        PendingVerification {
            location: "usb:001:2".into(),
            expected: Strings {
                product: Some("A3D_Test".into()),
                ..Strings::default()
            },
            backup: PathBuf::from("ft232r.bin"),
        }
    }

    #[test]
    fn reconnect_retries_until_the_updated_descriptors_appear() -> Result<()> {
        let mut probes = 0;
        let device = written().wait(&Cancel::default(), None, |expected| {
            probes += 1;
            match probes {
                1 => bail!("Old descriptors"),
                2 => bail!("Device disconnected"),
                _ => Ok(Device {
                    usb_product: expected.product.clone(),
                    ..Device::default()
                }),
            }
        })?;
        assert_eq!(device.usb_product.as_deref(), Some("A3D_Test"));
        assert_eq!(probes, 3);
        Ok(())
    }

    #[test]
    fn deferred_and_timed_out_verification_preserve_the_written_state() {
        for timeout in [None, Some(Duration::ZERO)] {
            let cancel = Cancel::default();
            let error = written()
                .wait(&cancel, timeout, |_| {
                    if timeout.is_none() {
                        cancel.request();
                    }
                    bail!("Waiting for device")
                })
                .unwrap_err();
            let pending = error.downcast_ref::<PendingVerification>().unwrap();
            assert_eq!(pending.expected, written().expected);
            assert_eq!(pending.backup, written().backup);
        }
    }
}
