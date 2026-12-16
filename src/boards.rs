use std::sync::LazyLock;

use anyhow::{Result, bail};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    Avr109,
    AvrProgrammer,
    Swd,
    Jtag,
    Stk500v1,
    Stk500v2,
    #[serde(rename = "jtag2updi")]
    #[value(name = "jtag2updi")]
    Jtag2Updi,
    Stm32Dfu,
    ArduinoDfu,
    Stm32Uart,
    SamBa,
    Bossac,
    Esp,
    Uf2,
    Picoboot,
}

impl Protocol {
    pub(crate) fn accepts_baud(self) -> bool {
        matches!(
            self,
            Self::Avr109
                | Self::AvrProgrammer
                | Self::Stk500v1
                | Self::Stk500v2
                | Self::Jtag2Updi
                | Self::Esp
                | Self::Stm32Uart
        )
    }

    pub(crate) fn verifies_upload(self) -> bool {
        !matches!(self, Self::Uf2 | Self::ArduinoDfu)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Avr109 => "avr109",
            Self::AvrProgrammer => "avr-programmer",
            Self::Swd => "swd",
            Self::Jtag => "jtag",
            Self::Stk500v1 => "stk500v1",
            Self::Stk500v2 => "stk500v2",
            Self::Jtag2Updi => "jtag2updi",
            Self::Stm32Dfu => "stm32-dfu",
            Self::ArduinoDfu => "arduino-dfu",
            Self::Stm32Uart => "stm32-uart",
            Self::Bossac => "bossac",
            Self::SamBa => "sam-ba",
            Self::Esp => "esp",
            Self::Uf2 => "uf2",
            Self::Picoboot => "picoboot",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Reset {
    Avr,
    Esp,
    DueProgramming,
    DueNative,
    Touch1200,
    Manual,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UsbId {
    pub vid: u16,
    pub pid: u16,
    pub product: Option<String>,
}

impl UsbId {
    pub fn matches(&self, vid: u16, pid: u16, product: Option<&str>) -> bool {
        self.vid == vid
            && self.pid == pid
            && self.product.as_deref().is_none_or(|expected| {
                product.is_some_and(|actual| expected.eq_ignore_ascii_case(actual))
            })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub mcu: String,
    pub protocol: Protocol,
    #[serde(default)]
    pub protocols: Vec<Protocol>,
    /// Conservative upload layout after a matching controller read on this transport.
    #[serde(default)]
    pub auto_flash: Option<Protocol>,
    pub reset: Reset,
    pub instructions: String,
    #[serde(default)]
    pub usb: Vec<UsbId>,
    #[serde(default)]
    pub boot_usb: Vec<UsbId>,
    #[serde(default)]
    pub baud: Vec<u32>,
    pub offset: Option<u32>,
    pub flash_start: u32,
    pub flash_end: u32,
    pub family: Option<u32>,
    pub uf2_board_id: Option<String>,
    pub chip_id: Option<u16>,
    pub elf_machine: Option<u16>,
    #[serde(default)]
    pub chip_erase: bool,
    /// Explicitly reviewed application bounds for standalone erase.
    #[serde(default)]
    pub erase_application: bool,
    /// Full erase is opt-in per reviewed board with an independent programming path.
    #[serde(default)]
    pub erase_default: crate::flash::EraseMode,
    pub reference: String,
}

impl Board {
    pub(crate) fn search_fields(&self) -> Vec<String> {
        let mut fields = vec![self.id.clone(), self.name.clone(), self.mcu.clone()];
        fields.extend(
            self.available_protocols()
                .into_iter()
                .map(|p| p.name().to_owned()),
        );
        fields
    }

    pub fn controller(&self) -> &'static crate::controllers::Controller {
        crate::controllers::get(&self.mcu).expect("board controller exists")
    }

    pub(crate) fn available_protocols(&self) -> Vec<Protocol> {
        let mut protocols = vec![self.protocol];
        for p in self.protocols.iter().copied().chain([
            Protocol::Swd,
            Protocol::Jtag,
            Protocol::AvrProgrammer,
        ]) {
            if self.supports(p) && !protocols.contains(&p) {
                protocols.push(p);
            }
        }
        protocols
    }

    pub fn supports(&self, protocol: Protocol) -> bool {
        protocol == self.protocol
            || self.protocols.contains(&protocol)
            || (protocol == Protocol::AvrProgrammer && self.controller().architecture == "avr")
            || ((protocol == Protocol::Swd
                || (protocol == Protocol::Jtag && self.mcu.starts_with("stm32")))
                && self.controller().probe_target.is_some())
    }
}

#[derive(Deserialize)]
struct Database {
    board: Vec<Board>,
}

static DATABASE: LazyLock<Database> = LazyLock::new(|| {
    let mut database: Database = toml::from_str(include_str!("../resources/boards.toml"))
        .expect("valid embedded board profiles");
    let template = database
        .board
        .iter()
        .find(|board| board.id == "atmega328p")
        .expect("generic ISP profile")
        .clone();
    for controller in crate::controllers::all()
        .iter()
        .filter(|c| c.avr_signature.is_some())
    {
        if database.board.iter().any(|b| b.id == controller.id) {
            continue;
        }
        let mut board = template.clone();
        board.id = controller.id.clone();
        board.name = format!(
            "{} (external programmer, full flash)",
            controller.id.to_uppercase()
        );
        board.mcu = controller.id.clone();
        board.flash_end = controller.end();
        board.erase_default = crate::flash::EraseMode::Full;
        database.board.push(board);
    }
    for (index, board) in database.board.iter().enumerate() {
        assert!(
            board.flash_start >= board.controller().flash_start
                && board.flash_end <= board.controller().end(),
            "board exceeds controller flash"
        );
        assert!(
            board.flash_start < board.flash_end,
            "invalid board flash range"
        );
        assert!(
            !database.board[..index]
                .iter()
                .any(|other| other.id == board.id),
            "duplicate board ID"
        );
        assert!(
            board
                .offset
                .is_none_or(|offset| (board.flash_start..board.flash_end).contains(&offset)),
            "board offset outside writable flash"
        );
        if let Some(protocol) = board.auto_flash {
            assert!(board.supports(protocol));
            for other in database
                .board
                .iter()
                .filter(|b| b.mcu == board.mcu && b.supports(protocol) && b.id != board.id)
            {
                assert_ne!(
                    other.auto_flash,
                    Some(protocol),
                    "ambiguous automatic profile"
                );
                assert!(
                    board.flash_start >= other.flash_start && board.flash_end <= other.flash_end,
                    "automatic profile exceeds a protected layout"
                );
            }
        }
        if board.erase_default == crate::flash::EraseMode::Full {
            assert!(
                board.flash_start == board.controller().flash_start
                    && board.flash_end == board.controller().end(),
                "full erase default must not bypass protected profile regions"
            );
            assert!(
                crate::flash::erase_supported(board, board.protocol, board.erase_default).is_ok(),
                "default erase mode is unsupported by the board's programming transport"
            );
        }
    }
    database
});

pub fn all() -> &'static [Board] {
    &DATABASE.board
}

pub fn get(id: &str) -> Result<&'static Board> {
    match all().iter().find(|board| board.id.eq_ignore_ascii_case(id)) {
        Some(board) => Ok(board),
        None => bail!("Unknown board profile `{id}`. Run `fff boards` to list profiles."),
    }
}

pub fn matching(vid: u16, pid: u16, product: Option<&str>) -> Vec<&'static Board> {
    all()
        .iter()
        .filter(|board| board.usb.iter().any(|id| id.matches(vid, pid, product)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_printer_profiles_preserve_the_documented_bootloader_ranges() -> Result<()> {
        for (profile, offset, erase_size) in [
            ("btt-skr-mini-e3-v3.0", 0x0800_2000, 2048),
            ("btt-ebb36-42-v1.2-rom", 0x0800_0000, 2048),
            ("btt-ebb36-42-v1.2-katapult", 0x0800_2000, 2048),
            ("btt-octopus-pro-f429", 0x0800_8000, 16_384),
            ("btt-octopus-pro-h723", 0x0802_0000, 131_072),
            ("btt-manta-m8p-v2.0", 0x0802_0000, 131_072),
        ] {
            let board = get(profile)?;
            assert_eq!(board.offset, Some(offset));
            let sector = board
                .controller()
                .sectors()
                .into_iter()
                .find(|range| range.start == board.flash_start)
                .expect("application begins on an erase boundary");
            assert_eq!(sector.end - sector.start, erase_size);
            assert!(!board.chip_erase);
        }
        Ok(())
    }

    #[test]
    fn pico_blink_profiles_use_product_names_on_the_shared_private_test_pid() {
        for prefix in ["FFF", "AFK"] {
            for (product, id) in [
                ("Pico Blink", "pico"),
                ("Pico W Blink", "pico-w"),
                ("Pico 2 Blink", "pico-2"),
                ("Pico 2 W Blink", "pico-2-w"),
                ("Nano RP2040 Blink", "arduino-nano-rp2040-connect"),
                ("SKR Pico Blink", "btt-skr-pico-v1.0"),
            ] {
                let product = format!("{prefix} {product}");
                let matches = matching(0x1209, 0x0001, Some(&product));
                assert_eq!(matches.len(), 1);
                assert_eq!(matches[0].id, id);
                assert!(matches[0].supports(Protocol::Picoboot));
            }
        }
        assert!(matching(0x1209, 0x0001, Some("Unknown firmware")).is_empty());
    }

    #[test]
    fn due_detection_distinguishes_usb_ports_and_shared_klipper_ids() {
        let ids = |vid, pid, product| {
            matching(vid, pid, product)
                .into_iter()
                .map(|board| board.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0x2341, 0x003d, None), ["arduino-due-programming"]);
        assert_eq!(ids(0x2341, 0x003e, None), ["arduino-due-native"]);
        assert_eq!(ids(0x1d50, 0x614e, Some("sam3x8e")), ["arduino-due-native"]);
        assert!(ids(0x1d50, 0x614e, Some("stm32f446xx")).is_empty());
        for product in ["FFF Arduino Due Blink", "AFK Arduino Due Blink"] {
            assert_eq!(ids(0x1209, 0x0001, Some(product)), ["arduino-due-native"]);
        }
        assert!(ids(0x1209, 0x0001, None).is_empty());
        assert!(ids(0x1209, 0x0001, Some("Other test device")).is_empty());
    }

    #[test]
    fn nano_usb_detection_distinguishes_nano_every_and_rp2040_connect() {
        let every = matching(0x2341, 0x0058, None);
        let [every] = every.as_slice() else {
            panic!("expected only Nano Every")
        };
        assert_eq!(every.id, "arduino-nano-every");
        assert_eq!(every.protocol, Protocol::Jtag2Updi);
        for pid in [0x005e, 0x805e, 0x015e, 0x025e] {
            let connect = matching(0x2341, pid, None);
            let [connect] = connect.as_slice() else {
                panic!("expected only Nano RP2040 Connect")
            };
            assert_eq!(connect.id, "arduino-nano-rp2040-connect");
        }
        assert!(matching(0x0403, 0x6001, None).is_empty());
        assert!(matching(0x1a86, 0x7523, None).is_empty());
    }
}
