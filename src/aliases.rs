use std::{
    collections::BTreeMap,
    env, fs,
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::devices::Device;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "binding", rename_all = "snake_case")]
pub enum Binding {
    Hardware {
        vid: u16,
        pid: u16,
        serial: String,
        interface: Option<u8>,
    },
    UsbPort {
        location: String,
        vid: Option<u16>,
        pid: Option<u16>,
    },
    Can {
        host: Option<String>,
        interface: String,
        uuid: crate::katapult::Uuid,
    },
}

impl Binding {
    fn matches(&self, device: &Device) -> bool {
        match self {
            Self::Hardware {
                vid,
                pid,
                serial,
                interface,
            } => {
                device.vid == Some(*vid)
                    && device.pid == Some(*pid)
                    && device.serial.as_ref() == Some(serial)
                    && interface.is_none_or(|number| {
                        device.interfaces.values().any(|value| *value == number)
                    })
            }
            Self::UsbPort { location, vid, pid } => {
                device.location.as_ref() == Some(location)
                    && device.vid == *vid
                    && device.pid == *pid
            }
            Self::Can { .. } => false,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Hardware { .. } => "device",
            Self::UsbPort { .. } => "USB port label",
            Self::Can { .. } => "Klipper CAN device",
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Aliases {
    pub aliases: BTreeMap<String, Binding>,
}

const LEGACY_DIRECTORY: &str = "afk";

pub(crate) fn configuration_root() -> Result<PathBuf> {
    let path = if cfg!(windows) {
        env::var_os("APPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                env::var_os("HOME").map(|home| {
                    let home = PathBuf::from(home);
                    if cfg!(target_os = "macos") {
                        home.join("Library/Application Support")
                    } else {
                        home.join(".config")
                    }
                })
            })
    };
    path.ok_or_else(|| anyhow!("Could not find a per-user configuration directory."))
}

pub(crate) fn target_lock_directory() -> Result<PathBuf> {
    // Both versions must coordinate when accessing the same hardware.
    Ok(configuration_root()?.join(LEGACY_DIRECTORY).join("locks"))
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 48
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name.bytes().all(|byte| byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || b"-_".contains(&byte)),
        "Use 1–48 lowercase letters, digits, hyphens, or underscores. Start with a letter or digit."
    );
    Ok(())
}

pub fn load() -> Result<Aliases> {
    let root = configuration_root()?;
    if let Some(aliases) = read_aliases(&root.join(crate::NAME).join("aliases.toml"))? {
        return Ok(aliases);
    }
    Ok(read_aliases(&root.join(LEGACY_DIRECTORY).join("aliases.toml"))?.unwrap_or_default())
}

fn read_aliases(path: &Path) -> Result<Option<Aliases>> {
    match fs::read_to_string(path) {
        Ok(contents) => toml::from_str(&contents)
            .map(Some)
            .with_context(|| format!("Invalid aliases in {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Could not read {}", path.display())),
    }
}

fn update(edit: impl FnOnce(&mut Aliases) -> Result<()>) -> Result<()> {
    let dir = configuration_root()?.join(crate::NAME);
    fs::create_dir_all(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("aliases.lock"))?;
    File::lock(&lock)?;
    let mut aliases = load()?;
    edit(&mut aliases)?;
    let mut temporary = tempfile::NamedTempFile::new_in(&dir)?;
    temporary.write_all(toml::to_string_pretty(&aliases)?.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(dir.join("aliases.toml"))?;
    Ok(())
}

pub fn set(name: &str, device: &Device, devices: &[Device]) -> Result<()> {
    validate_name(name)?;
    let current = crate::devices::by_id(devices, &device.id)?;
    ensure!(
        device.same_attachment(current),
        "The selected connection changed. Identify the target again."
    );
    let binding =
        if let (Some(vid), Some(pid), Some(serial)) = (device.vid, device.pid, &device.serial) {
            let interface = match device.ports.as_slice() {
                [path] => device.interfaces.get(path).copied(),
                _ => None,
            };
            let binding = Binding::Hardware {
                vid,
                pid,
                serial: serial.clone(),
                interface,
            };
            (devices
                .iter()
                .filter(|candidate| binding.matches(candidate))
                .count()
                == 1)
                .then_some(binding)
        } else {
            None
        };
    let binding = binding
        .or_else(|| {
            device.location.as_ref().map(|location| Binding::UsbPort {
                location: location.clone(),
                vid: device.vid,
                pid: device.pid,
            })
        })
        .ok_or_else(|| {
            anyhow!("This device exposes no usable USB identity for a persistent label.")
        })?;

    update(|aliases| {
        if let Some(existing) = aliases.aliases.get(name) {
            ensure!(
                existing.matches(device),
                "Alias `{name}` already belongs to another device."
            );
        }
        aliases.aliases.insert(name.to_owned(), binding);
        Ok(())
    })
}

pub fn rename(old: &str, new: &str) -> Result<()> {
    validate_name(new)?;
    update(|aliases| {
        ensure!(
            !aliases.aliases.contains_key(new),
            "Alias `{new}` already exists."
        );
        let binding = aliases
            .aliases
            .remove(old)
            .ok_or_else(|| anyhow!("Unknown alias `{old}`."))?;
        aliases.aliases.insert(new.to_owned(), binding);
        Ok(())
    })
}

pub fn set_can(name: &str, host: Option<String>, target: &crate::katapult::Target) -> Result<()> {
    validate_name(name)?;
    let binding = Binding::Can {
        host,
        interface: target.interface.clone(),
        uuid: target.uuid,
    };
    update(|aliases| {
        if let Some(existing) = aliases.aliases.get(name) {
            ensure!(
                matches!((existing, &binding),
                (Binding::Can { host: a, interface: b, uuid: c }, Binding::Can { host: x, interface: y, uuid: z })
                if (a, b, c) == (x, y, z)),
                "Alias `{name}` already belongs to another device"
            );
        }
        aliases.aliases.insert(name.into(), binding);
        Ok(())
    })
}

pub fn remove(name: &str) -> Result<()> {
    update(|aliases| {
        ensure!(
            aliases.aliases.remove(name).is_some(),
            "Unknown alias `{name}`."
        );
        Ok(())
    })
}

impl Aliases {
    pub fn labels<'a>(&'a self, device: &Device) -> impl Iterator<Item = (&'a str, &'a str)> {
        let device = device.clone();
        self.aliases
            .iter()
            .filter(move |(_, binding)| binding.matches(&device))
            .map(|(name, binding)| (name.as_str(), binding.kind()))
    }

    pub fn resolve<'a>(&self, name: &str, devices: &'a [Device]) -> Result<&'a Device> {
        let binding = self
            .aliases
            .get(name)
            .ok_or_else(|| anyhow!("Unknown alias `{name}`."))?;
        if matches!(binding, Binding::UsbPort { .. }) {
            bail!(
                "`{name}` labels a USB port. Identify the board again or pass an explicit --device or --port."
            );
        }
        let mut matches = devices.iter().filter(|device| binding.matches(device));
        let device = matches
            .next()
            .ok_or_else(|| anyhow!("Device for alias `{name}` is unavailable."))?;
        ensure!(
            matches.next().is_none(),
            "Alias `{name}` matches several devices. Select the target explicitly."
        );
        Ok(device)
    }

    pub(crate) fn resolve_endpoint(&self, name: &str, devices: &[Device]) -> Result<Device> {
        let mut device = self.resolve(name, devices)?.clone();
        if let Some(Binding::Hardware {
            interface: Some(number),
            ..
        }) = self.aliases.get(name)
        {
            device
                .ports
                .retain(|port| device.interfaces.get(port) == Some(number));
            device
                .serial_path()
                .context("The saved serial interface is unavailable or ambiguous")?;
        }
        Ok(device)
    }

    pub fn udev_rule(&self, name: &str, devices: &[Device]) -> Result<String> {
        ensure!(
            cfg!(target_os = "linux"),
            "udev export is available on Linux."
        );
        validate_name(name)?;
        let device = self.resolve_endpoint(name, devices)?;
        let path = device.serial_path()?;
        let Some(Binding::Hardware {
            vid,
            pid,
            serial,
            interface,
        }) = self.aliases.get(name)
        else {
            bail!("A unique USB serial number is required to export a udev rule.");
        };
        ensure!(
            serial
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)),
            "This USB serial number cannot be represented safely in a udev rule."
        );
        let interface = interface.or_else(|| device.interfaces.get(path).copied());
        let interface_match = interface.map_or_else(String::new, |number| {
            format!(", ENV{{ID_USB_INTERFACE_NUM}}==\"{number:02x}\"")
        });
        Ok(format!(
            "# Save as /etc/udev/rules.d/99-fff-{name}.rules, reload udev rules, and reconnect the device.\n\
             SUBSYSTEM==\"tty\", ATTRS{{idVendor}}==\"{vid:04x}\", ATTRS{{idProduct}}==\"{pid:04x}\", ATTRS{{serial}}==\"{serial}\"{interface_match}, SYMLINK+=\"serial/by-fff/{name}\"\n"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_hardware_names_and_port_labels_cannot_select_a_flash_target() {
        let mut aliases = Aliases::default();
        aliases.aliases.insert(
            "chip".into(),
            Binding::Hardware {
                vid: 1,
                pid: 2,
                serial: "duplicate".into(),
                interface: None,
            },
        );
        aliases.aliases.insert(
            "desk".into(),
            Binding::UsbPort {
                location: "port1".into(),
                vid: Some(1),
                pid: Some(2),
            },
        );
        let first = Device {
            id: "port1".into(),
            vid: Some(1),
            pid: Some(2),
            serial: Some("duplicate".into()),
            ..Device::default()
        };
        let second = Device {
            id: "port2".into(),
            ..first.clone()
        };
        assert!(
            aliases
                .resolve("chip", std::slice::from_ref(&first))
                .is_ok()
        );
        assert!(aliases.resolve("chip", &[first.clone(), second]).is_err());
        assert!(aliases.resolve("desk", &[first]).is_err());
    }
}
