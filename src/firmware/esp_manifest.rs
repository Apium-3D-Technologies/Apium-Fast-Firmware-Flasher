use super::{Board, Result, Segment, ensure, read};
use anyhow::{Context, bail};
use espflash::{
    flasher::{FlashFrequency, FlashSize},
    target::Chip,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Manifest {
    flash_files: BTreeMap<String, PathBuf>,
    #[serde(default)]
    flash_settings: BTreeMap<String, String>,
    #[serde(default)]
    write_flash_args: Vec<String>,
    extra_esptool_args: Connection,
    #[serde(flatten)]
    entries: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    chip: String,
    before: Option<String>,
    after: Option<String>,
    stub: Option<bool>,
}

pub(super) fn segments(bytes: &[u8], path: &Path, board: &Board) -> Result<Vec<Segment>> {
    let m: Manifest = serde_json::from_slice(bytes).context("Invalid ESP-IDF flasher manifest")?;
    let chip: Chip = board
        .mcu
        .parse()
        .context("ESP-IDF manifests require an ESP32-family profile")?;
    ensure!(
        m.extra_esptool_args.chip.parse::<Chip>().ok() == Some(chip),
        "Manifest selects {} but board {} requires {chip}",
        m.extra_esptool_args.chip,
        board.id
    );
    for (name, value, supported) in [
        (
            "before",
            m.extra_esptool_args.before.as_deref(),
            "default-reset",
        ),
        ("after", m.extra_esptool_args.after.as_deref(), "hard-reset"),
    ] {
        if let Some(value) = value {
            ensure!(
                value.replace('_', "-") == supported,
                "Unsupported ESP-IDF {name} mode {value}"
            );
        }
    }
    ensure!(
        m.extra_esptool_args.stub != Some(false),
        "This ESP backend requires a RAM stub"
    );
    for (key, entry) in m.entries {
        if let Some(value) = entry.get("encrypted") {
            ensure!(
                value == false
                    || value
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("false")),
                "Encrypted ESP-IDF entry {key} is unsupported"
            );
        }
    }
    let mut settings = m.flash_settings;
    let mut args = m.write_flash_args.iter();
    while let Some(flag) = args.next() {
        let name = flag
            .strip_prefix("--")
            .context("Expected an ESP-IDF flash option")?
            .replace('-', "_");
        ensure!(
            matches!(name.as_str(), "flash_mode" | "flash_freq" | "flash_size"),
            "Unsupported ESP-IDF option {flag}"
        );
        let value = args
            .next()
            .with_context(|| format!("Missing value for {flag}"))?;
        if let Some(previous) = settings.insert(name, value.clone()) {
            ensure!(
                previous.eq_ignore_ascii_case(value),
                "Conflicting ESP-IDF setting {flag}"
            );
        }
    }
    let base = path.parent().unwrap_or(Path::new("."));
    let mut segments = Vec::new();
    let mut total = 0;
    for (addr, file) in m.flash_files {
        let address = crate::cli::parse_address(&addr).map_err(anyhow::Error::msg)?;
        ensure!(
            super::extension(&file) == "bin",
            "ESP-IDF segment must identify a BIN file"
        );
        let data = read(&base.join(file))?;
        total += data.len() as u64;
        ensure!(
            total <= super::MAX_FILE_BYTES,
            "ESP-IDF segments exceed the supported image size"
        );
        segments.push(Segment { address, data });
    }
    let boot = segments.iter().find(|s| s.address == chip.boot_address());
    for (key, value) in settings {
        ensure!(
            matches!(key.as_str(), "flash_mode" | "flash_size" | "flash_freq"),
            "Unsupported ESP-IDF setting {key}"
        );
        if value == "keep" {
            continue;
        }
        let Some(boot) = boot else { continue };
        let header = &boot.data;
        ensure!(
            header.first() == Some(&0xe9) && header.len() >= 24,
            "Invalid ESP-IDF bootloader image"
        );
        let matches = match key.as_str() {
            "flash_mode" => ["qio", "qout", "dio", "dout"]
                .get(usize::from(header[2]))
                .is_some_and(|m| m.eq_ignore_ascii_case(&value)),
            "flash_size" => {
                let size: FlashSize = serde_json::from_value(value.to_ascii_uppercase().into())
                    .with_context(|| format!("Unsupported ESP-IDF flash size {value}"))?;
                size.encode_flash_size()? == header[3] >> 4
            }
            "flash_freq" => {
                let mhz = value.trim_end_matches(['m', 'M']);
                let freq: FlashFrequency = serde_json::from_value(format!("{mhz}MHz").into())
                    .with_context(|| format!("Unsupported ESP-IDF flash frequency {value}"))?;
                freq.encode_flash_frequency(chip)? == header[3] & 15
            }
            _ => unreachable!(),
        };
        if !matches {
            bail!(
                "The manifest requests {key}={value}, which requires rewriting the bootloader header. Build the image with that setting before flashing."
            );
        }
    }
    Ok(segments)
}
