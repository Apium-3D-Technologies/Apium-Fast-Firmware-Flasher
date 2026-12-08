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
#[cfg(any(windows, target_os = "linux"))]
pub(crate) use arduino::DFU_IDS;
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
            Backend::ReadOnly => bail!("{}", self.reason),
            _ => {
                bridge::patch(self, &next)?;
            }
        }
        Ok(next)
    }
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
