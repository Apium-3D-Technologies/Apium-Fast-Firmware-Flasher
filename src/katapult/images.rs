use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    boards::{self, Board, Protocol},
    firmware::{self, Firmware, Segment, Source},
};

pub const EBB: &str = "btt-ebb36-42-v1.2-katapult";
pub const OCTOPUS: &str = "btt-octopus-v1.1-f446";

pub(super) fn profile(board: Option<&str>, bridge: bool) -> Result<&'static Board> {
    let expected = if bridge { OCTOPUS } else { EBB };
    if let Some(id) = board {
        ensure!(
            id.eq_ignore_ascii_case(expected),
            "The supported {} profile for this connection is {expected}",
            if bridge { "bridge" } else { "CAN node" }
        );
    }
    boards::get(expected)
}

pub(super) fn profile_by_id(id: &str) -> Result<&'static Board> {
    let board = boards::get(id)?;
    ensure!(
        matches!(board.id.as_str(), EBB | OCTOPUS),
        "No Katapult profile for {}. Choose {EBB} or {OCTOPUS}",
        board.id
    );
    Ok(board)
}

pub(super) fn boot_board(board: &Board) -> &'static Board {
    static EBB_BOOT: LazyLock<Board> = LazyLock::new(|| boot_region(boards::get(EBB).unwrap()));
    static OCTOPUS_BOOT: LazyLock<Board> =
        LazyLock::new(|| boot_region(boards::get(OCTOPUS).unwrap()));
    if board.id == OCTOPUS {
        &OCTOPUS_BOOT
    } else {
        &EBB_BOOT
    }
}

fn boot_region(board: &Board) -> Board {
    let mut region = board.clone();
    region.flash_end = board.flash_start;
    region.flash_start = board.controller().flash_start;
    region.offset = Some(region.flash_start);
    region
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct Metadata {
    pub version: Option<String>,
    pub mcu: Option<String>,
    pub bitrate: Option<u32>,
    pub bridge: Option<bool>,
    pub can_pins: Option<String>,
}

pub(super) fn detect_metadata(data: &[u8]) -> Result<Metadata> {
    let mut result = None;
    for (index, _) in data
        .windows(2)
        .enumerate()
        .filter(|(_, header)| {
            header[0] == 0x78
                && u16::from_be_bytes([header[0], header[1]]).is_multiple_of(31)
                && header[1] & 0x20 == 0
        })
        .take(512)
    {
        let decoder = flate2::bufread::ZlibDecoder::new(&data[index..]);
        let mut decompressed = Vec::new();
        if decoder
            .take(256 * 1024 + 1)
            .read_to_end(&mut decompressed)
            .is_err()
            || decompressed.len() > 256 * 1024
        {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&decompressed) else {
            continue;
        };
        if value["app"] != "Klipper" {
            continue;
        }
        ensure!(
            result.is_none(),
            "Firmware contains multiple Klipper metadata dictionaries"
        );
        let config = &value["config"];
        result = Some(Metadata {
            version: value["version"].as_str().map(str::to_owned),
            mcu: config["MCU"].as_str().map(str::to_owned),
            bitrate: config["CANBUS_FREQUENCY"]
                .as_u64()
                .and_then(|v| v.try_into().ok()),
            bridge: config
                .as_object()
                .map(|_| config["CANBUS_BRIDGE"].as_u64() == Some(1)),
            can_pins: config["RESERVE_PINS_CAN"].as_str().map(str::to_owned),
        });
    }
    Ok(result.unwrap_or_default())
}

pub(super) fn mcu_matches(board: &Board, reported: &str) -> bool {
    match board.id.as_str() {
        EBB => matches!(reported, "stm32g0b1xx" | "stm32g0b1cb"),
        OCTOPUS => matches!(reported, "stm32f446xx" | "stm32f446"),
        _ => false,
    }
}

pub(super) struct AppImage {
    pub firmware: Firmware,
    pub metadata: Metadata,
}

impl AppImage {
    pub fn load(
        path: &Path,
        offset: Option<u32>,
        board: &Board,
        bitrate: Option<u32>,
    ) -> Result<Self> {
        let firmware = firmware::load(
            &Source::File {
                path: path.into(),
                offset,
            },
            board,
            Protocol::Stm32Dfu,
        )?;
        let segment = only_segment(&firmware, board)?;
        let metadata = detect_metadata(&segment.data)?;
        if let Some(mcu) = &metadata.mcu {
            ensure!(
                mcu_matches(board, mcu),
                "Firmware MCU {mcu} does not match {}",
                board.mcu
            );
        }
        if metadata.bridge.is_some() {
            ensure!(
                metadata.bridge == Some(true)
                    || metadata.bitrate.is_some()
                    || metadata.can_pins.is_some(),
                "This Klipper firmware was built without CAN"
            );
            ensure!(
                metadata.bridge == Some(board.id == OCTOPUS),
                "Firmware CAN mode does not match the selected board's role"
            );
        }
        if let Some(pins) = &metadata.can_pins {
            let expected = if board.id == OCTOPUS {
                "PD0,PD1"
            } else {
                "PB0,PB1"
            };
            ensure!(
                pins == expected,
                "Firmware uses CAN pins {pins}; this board requires {expected}"
            );
        }
        if let (Some(bitrate), Some(build)) = (bitrate, metadata.bitrate) {
            ensure!(
                bitrate == build,
                "Firmware CAN bitrate {build} differs from the selected bitrate {bitrate}"
            );
        }
        Ok(Self { firmware, metadata })
    }

    pub fn segment(&self) -> &Segment {
        &self.firmware.segments[0]
    }
}

fn only_segment<'a>(firmware: &'a Firmware, board: &Board) -> Result<&'a Segment> {
    let [segment] = firmware.segments.as_slice() else {
        bail!("Katapult requires one contiguous image");
    };
    ensure!(
        segment.address == board.flash_start,
        "Image must start at 0x{:08x}",
        board.flash_start
    );
    board
        .controller()
        .validate_boot_vectors(&segment.data, board.flash_start, segment.end()?)?;
    Ok(segment)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Install {
    pub firmware: PathBuf,
    pub config: Option<PathBuf>,
    pub device: Option<String>,
    pub confirmed: bool,
    pub allow_unconfirmed_build: bool,
}

impl Install {
    pub(super) fn config_path(&self) -> Option<PathBuf> {
        self.config.clone().or_else(|| {
            let dir = self.firmware.parent()?;
            [
                Some(dir.join(".config")),
                dir.parent().map(|p| p.join(".config")),
            ]
            .into_iter()
            .flatten()
            .find(|p| p.is_file())
        })
    }
}

pub(super) struct BootImage {
    pub board: &'static Board,
    pub firmware: Firmware,
    pub has_config: bool,
    pub bitrate: Option<u32>,
}

impl BootImage {
    pub fn load(install: &Install, board: &Board, bitrate: Option<u32>) -> Result<Self> {
        let boot = boot_board(board);
        let firmware = firmware::load(
            &Source::File {
                path: install.firmware.clone(),
                offset: None,
            },
            boot,
            Protocol::Stm32Dfu,
        )?;
        let segment = only_segment(&firmware, boot)?;
        ensure!(
            detect_metadata(&segment.data)?.mcu.is_none(),
            "Katapult file contains Klipper rather than a bootloader"
        );
        let config = install.config_path();
        let boot_rate = config
            .as_deref()
            .map(|path| validate_config(path, board, bitrate))
            .transpose()?
            .flatten();
        Ok(Self {
            board: boot,
            firmware,
            has_config: config.is_some(),
            bitrate: boot_rate,
        })
    }
}

fn validate_config(path: &Path, board: &Board, bitrate: Option<u32>) -> Result<Option<u32>> {
    let mut data = String::new();
    File::open(path)?.take(65_537).read_to_string(&mut data)?;
    ensure!(
        data.len() <= 65_536,
        "Katapult build configuration is too large"
    );
    let fields = data
        .lines()
        .filter_map(|line| line.strip_prefix("CONFIG_")?.split_once('='))
        .collect::<BTreeMap<_, _>>();
    let option = |key| fields.get(key).copied();
    let enabled = |key| option(key) == Some("y");
    let bridge = board.id == OCTOPUS;
    ensure!(
        enabled(if bridge {
            "MACH_STM32F446"
        } else {
            "MACH_STM32G0B1"
        }),
        "Katapult .config MCU differs from the board profile"
    );
    ensure!(
        enabled("STM32_FLASH_START_0000"),
        "Use a Katapult ROM DFU image with its deployment application disabled"
    );
    let start = option("LAUNCH_APP_ADDRESS")
        .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
    ensure!(
        start == Some(board.flash_start),
        "Katapult .config application start must be 0x{:08x}",
        board.flash_start
    );
    if bridge {
        ensure!(
            enabled("STM32_CLOCK_REF_12M")
                && enabled("STM32_USB_PA11_PA12")
                && enabled("USB_SERIAL_NUMBER_CHIPID")
                && option("USB_VENDOR_ID") == Some("0x1d50")
                && option("USB_DEVICE_ID") == Some("0x6177"),
            "Octopus Katapult requires a 12 MHz crystal and standard Katapult USB on PA11/PA12 with a chip-ID serial"
        );
        return Ok(None);
    }
    ensure!(
        enabled("STM32_CLOCK_REF_8M") && enabled("STM32_CANBUS_PB0_PB1") && enabled("CANSERIAL"),
        "EBB Katapult requires an 8 MHz crystal and CAN on PB0/PB1"
    );
    let rate = option("CANBUS_FREQUENCY")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|rate| (10_000..=1_000_000).contains(rate))
        .context("Katapult .config does not specify a valid CAN bitrate")?;
    ensure!(
        bitrate.is_none_or(|value| value == rate),
        "Katapult CAN bitrate {rate} differs from the Klipper firmware or selected bus"
    );
    Ok(Some(rate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn accepts_the_klipper_bridge_dictionary_without_a_nominal_bitrate() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("klipper.bin");
        let mut data = 0x2001_0000u32.to_le_bytes().to_vec();
        data.extend_from_slice(&0x0800_8021u32.to_le_bytes());
        data.resize(64, 0xff);
        let mut dictionary =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        dictionary.write_all(br#"{"app":"Klipper","config":{"MCU":"stm32f446xx","CANBUS_BRIDGE":1,"RESERVE_PINS_CAN":"PD0,PD1"}}"#)?;
        data.extend(dictionary.finish()?);
        std::fs::write(&path, data)?;
        let firmware = AppImage::load(&path, None, boards::get(OCTOPUS)?, None)?;
        assert_eq!(firmware.metadata.bridge, Some(true));
        assert_eq!(firmware.metadata.bitrate, None);
        assert!(AppImage::load(&path, None, boards::get(EBB)?, None).is_err());
        Ok(())
    }

    #[test]
    fn rejects_a_deployer_or_wrong_app_offset_from_katapult_config() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(".config");
        let config = concat!(
            "CONFIG_MACH_STM32G0B1=y\n",
            "CONFIG_STM32_CLOCK_REF_8M=y\n",
            "CONFIG_STM32_CANBUS_PB0_PB1=y\n",
            "CONFIG_CANSERIAL=y\n",
            "CONFIG_CANBUS_FREQUENCY=1000000\n",
            "CONFIG_LAUNCH_APP_ADDRESS=0x8002000\n",
            "CONFIG_STM32_FLASH_START_0000=y\n"
        );
        std::fs::write(&path, config)?;
        let board = boards::get(EBB)?;
        assert_eq!(
            validate_config(&path, board, Some(1_000_000))?,
            Some(1_000_000)
        );
        assert!(validate_config(&path, board, Some(500_000)).is_err());
        std::fs::write(&path, config.replace("0x8002000", "0x8001000"))?;
        assert!(validate_config(&path, board, None).is_err());
        std::fs::write(&path, config.replace("START_0000", "START_2000"))?;
        assert!(validate_config(&path, board, None).is_err());
        Ok(())
    }
}
