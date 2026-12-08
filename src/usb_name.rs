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
