use super::*;
use crate::access::Owner;
use std::{collections::BTreeMap, fmt};

pub(super) use crate::checksum::hex;

#[derive(Debug)]
pub(crate) struct PortBusy {
    pub(crate) owners: Vec<Owner>,
}

impl fmt::Display for PortBusy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The selected serial interface is in use. Close its monitor or host software before reading the MCU.")?;
        for owner in &self.owners {
            write!(f, "\nOwner Process: {owner}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PortBusy {}

pub(crate) fn check_port_owners(target: &Device) -> Result<(), PortBusy> {
    let owners = crate::access::owners(target);
    if owners.is_empty() {
        Ok(())
    } else {
        Err(PortBusy { owners })
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Reading {
    Read {
        value: serde_json::Value,
        source: &'static str,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    device: String,
    endpoint: String,
    serial_port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usb_bridge_serial_number: Option<String>,
    protocol: Protocol,
    selected_profile: Option<String>,
    mode: &'static str,
    readings: BTreeMap<&'static str, Reading>,
    notes: Vec<String>,
}

impl Report {
    pub(crate) fn new(target: &Device, protocol: Protocol, board: Option<&Board>) -> Self {
        let serial_port = target
            .serial_path()
            .ok()
            .map(|path| path.display().to_string());
        let usb_bridge_serial_number = if serial_port.is_some()
            && matches!(
                protocol,
                Protocol::Stk500v1 | Protocol::Stk500v2 | Protocol::Jtag2Updi
            ) {
            target.serial.clone()
        } else {
            None
        };
        Self {
            device: target.id.clone(),
            endpoint: target.id.clone(),
            serial_port,
            usb_bridge_serial_number,
            protocol,
            selected_profile: board.map(|board| board.id.clone()),
            mode: match protocol {
                Protocol::Swd | Protocol::Jtag => "Debug connection",
                Protocol::AvrProgrammer | Protocol::Jtag2Updi => "AVR programming session",
                Protocol::Stk500v1 | Protocol::Stk500v2 => "Serial AVR bootloader session",
                Protocol::Avr109 => "Caterina bootloader session",
                Protocol::Esp => "ESP ROM download mode",
                Protocol::Stm32Dfu => "STM32 USB DFU mode",
                Protocol::ArduinoDfu => "Arduino USB DFU mode",
                Protocol::Stm32Uart => "STM32 UART ROM mode",
                Protocol::Bossac => "SAMD USB bootloader",
                Protocol::SamBa => "SAM-BA ROM mode",
                Protocol::Picoboot | Protocol::Uf2 => "BOOTSEL mode",
            },
            readings: BTreeMap::new(),
            notes: Vec::new(),
        }
    }

    pub(crate) fn add(&mut self, key: &'static str, source: &'static str, value: impl Serialize) {
        self.readings.insert(
            key,
            Reading::Read {
                value: serde_json::json!(value),
                source,
            },
        );
    }

    pub(super) fn missing(&mut self, key: &'static str, reason: impl Into<String>) {
        self.readings.insert(
            key,
            Reading::Unavailable {
                reason: reason.into(),
            },
        );
    }

    pub(super) fn read<T: Serialize>(
        &mut self,
        key: &'static str,
        source: &'static str,
        value: Result<T>,
    ) {
        match value {
            Ok(value) => self.add(key, source, value),
            Err(error) => self.missing(key, format!("{error:#}")),
        }
    }

    pub(super) fn note(&mut self, note: impl Into<String>) {
        self.notes.push(note.into());
    }

    pub(super) fn set_endpoint(&mut self, target: &Device) {
        self.endpoint.clone_from(&target.id);
        self.serial_port = target
            .serial_path()
            .ok()
            .map(|path| path.display().to_string());
    }

    pub(super) fn set_mode(&mut self, mode: &'static str) {
        self.mode = mode;
    }

    pub(super) fn check_controller(&mut self, detected: &str) {
        if let Some(profile) = &self.selected_profile
            && let Ok(board) = crate::boards::get(profile)
            && !board.mcu.eq_ignore_ascii_case(detected)
        {
            self.note(format!(
                "Selected profile expects {}. The device reported {detected}.",
                board.mcu
            ));
        }
    }

    pub(crate) fn observed_controller(&self) -> Option<&str> {
        if let Some(Reading::Read {
            value,
            source: "chip_register" | "rom_response" | "avr_programmer_read",
        }) = self.readings.get("controller")
        {
            return value.as_str();
        }
        if let Some(Reading::Read {
            value,
            source: "chip_register" | "rom_response",
        }) = self.readings.get("device_id")
        {
            match value.as_str()? {
                "0x0421" => Some("stm32f446"),
                "0x0423" => Some("stm32f401"),
                "0x0431" => Some("stm32f411"),
                "0x0410" => Some("stm32f103"),
                "0x0419" => Some("stm32f429"),
                "0x0467" => Some("stm32g0b1"),
                "0x0483" => Some("stm32h723"),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(crate) fn connection_fields(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            Some(("Device", self.device.as_str())),
            Some(("Transport", self.protocol.name())),
            Some(("Mode", self.mode)),
            (self.endpoint != self.device).then_some(("Endpoint", self.endpoint.as_str())),
            self.serial_port.as_deref().map(|s| ("Serial port", s)),
            self.usb_bridge_serial_number
                .as_deref()
                .map(|s| ("USB-Bridge s/n", s)),
            self.selected_profile
                .as_deref()
                .map(|s| ("Selected profile", s)),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn readings(&self) -> impl Iterator<Item = (&'static str, &Reading)> {
        const CHIP_SUMMARY_FIELDS: &[&str] = &[
            "controller",
            "controller_family",
            "device_id",
            "signature",
            "revision",
            "unique_id",
            "flash_capacity_bytes",
        ];
        let mut readings: Vec<_> = self
            .readings
            .iter()
            .map(|(&key, reading)| (key, reading))
            .collect();
        readings.sort_by_key(|(key, _)| {
            CHIP_SUMMARY_FIELDS
                .iter()
                .position(|field| field == key)
                .unwrap_or(CHIP_SUMMARY_FIELDS.len())
        });
        readings.into_iter()
    }

    pub(crate) fn notices(&self) -> impl Iterator<Item = &str> {
        self.notes
            .iter()
            .map(String::as_str)
            .filter(|note| Some(*note) != self.restart_hint())
    }

    pub(crate) fn restart_hint(&self) -> Option<&'static str> {
        Some(match self.protocol {
            Protocol::Stm32Uart => {
                "Restore the normal boot pin settings and reset the board to start its application."
            }
            Protocol::Stm32Dfu => {
                "Restore the normal boot pin settings and reset the board to leave DFU."
            }
            Protocol::Picoboot => {
                "Reconnect without holding BOOTSEL, or use Reset to start the application."
            }
            Protocol::SamBa => {
                "Use the Due reset workflow to start installed firmware when appropriate."
            }
            Protocol::Esp => {
                "Release the boot button, if held, and reset to start the application."
            }
            Protocol::Avr109 | Protocol::Stk500v1 | Protocol::Stk500v2 => {
                "This serial bootloader can start its application after its own timeout."
            }
            _ => return None,
        })
    }

    pub(crate) fn text(&self) -> String {
        use std::fmt::Write;

        let mut output = String::new();
        for (label, value) in self.connection_fields() {
            let _ = writeln!(output, "{label}: {value}");
        }
        output.push('\n');
        for (key, reading) in &self.readings {
            let key = key.replace('_', " ");
            match reading {
                Reading::Read { value, source } => {
                    let value = display_value(value);
                    let _ = writeln!(output, "{key}: {value} [{}]", source.replace('_', " "));
                }
                Reading::Unavailable { reason } => {
                    let _ = writeln!(output, "{key}: unavailable ({reason})");
                }
            }
        }
        for note in &self.notes {
            let _ = writeln!(output, "\n{note}");
        }
        output
    }
}

pub(crate) fn field_label(key: &str) -> String {
    let (key, unit) = key
        .strip_suffix("_bytes")
        .map_or((key, ""), |key| (key, " (bytes)"));
    let label = key
        .split('_')
        .enumerate()
        .map(|(index, word)| match word {
            "adc" | "cpu" | "dfu" | "id" | "jedec" | "mac" | "otp" | "ram" | "rom" | "usb" => {
                word.to_ascii_uppercase()
            }
            _ if word.ends_with("mhz") => format!("{} MHz", word.trim_end_matches("mhz")),
            _ if index == 0 => {
                let mut word = word.to_owned();
                if let Some(first) = word.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                word
            }
            _ => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{label}{unit}")
}

pub(crate) fn display_value(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::String(value) => value.clone(),
        Value::Bool(value) => if *value { "Yes" } else { "No" }.into(),
        Value::Array(values) => values
            .iter()
            .map(display_value)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| format!("{}: {}", field_label(key), display_value(value)))
            .collect::<Vec<_>>()
            .join(" · "),
        _ => value.to_string(),
    }
}

pub(crate) fn transport(target: &Device, board: Option<&Board>) -> Option<Protocol> {
    if target.id.starts_with("probe:") {
        Some(Protocol::Swd)
    } else if target.boot_ready(Protocol::Picoboot) {
        Some(Protocol::Picoboot)
    } else {
        board
            .or_else(|| crate::detection::board(target))
            .and_then(|b| {
                planner::OperationPlan::resolve(
                    planner::Action::Info,
                    b,
                    Some(target),
                    None,
                    EraseMode::Application,
                )
                .ok()
            })
            .map(|plan| plan.protocol)
            .or(target.boot_protocol)
    }
}

pub(crate) fn supports_no_reset(target: &Device, protocol: Protocol) -> bool {
    matches!(
        protocol,
        Protocol::Picoboot | Protocol::Stm32Dfu | Protocol::ArduinoDfu | Protocol::Bossac
    ) && target.boot_ready(protocol)
}

pub(crate) fn inspect(
    target: Device,
    board: Option<&Board>,
    requested: Option<Protocol>,
    programmer: Option<&str>,
    allow_reset: bool,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<Report> {
    let detected_programmer = target.programmer().map(str::to_owned);
    let programmer = programmer.or(detected_programmer.as_deref());
    let board = board.or_else(|| crate::detection::board(&target));
    let protocol = requested
        .or_else(|| programmer.map(|_| Protocol::AvrProgrammer))
        .or_else(|| transport(&target, board))
        .context("Choose a board profile or ROM transport for the selected connection")?;
    ensure!(
        protocol != Protocol::Uf2,
        "Select a PICOBOOT ROM endpoint to read the MCU"
    );
    ensure!(
        allow_reset || supports_no_reset(&target, protocol),
        "This connection can interrupt the device. Remove --no-reset to allow the read"
    );
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    job.check()?;
    let lock = lock_target(&target, protocol);
    let mut target = if target.id.starts_with("explicit:")
        || (target.programmer().is_some() && target.vid.is_none())
    {
        target
    } else {
        target.revalidate(&devices::scan()?)?
    };
    job.check()?;
    check_port_owners(&target)?;
    let _lock = lock?;
    if let Some(board) = board {
        ensure!(
            target.compatible_protocol(board, protocol),
            "The selected connection is incompatible with this profile and transport"
        );
    }
    target = crate::setup::prepare_active(&target)?;
    let mut report = Report::new(&target, protocol, board);
    if protocol == Protocol::Picoboot && !target.boot_ready(protocol) {
        let board = board
            .filter(|board| target.can_restart_into_uf2(board))
            .context("Reconnect the selected Pico while holding BOOTSEL, then select it again")?;
        target = enter_bootsel(&target, board, &mut job)?;
        report.set_endpoint(&target);
    }
    if protocol == Protocol::SamBa && crate::detection::due_read_transition(&target) {
        let profile = board.context("Select the FFF Due Native USB profile")?;
        target = sam::read_endpoint(profile, &target, &mut job)?;
        report.set_endpoint(&target);
    }
    job.emit(
        Stage::Connecting,
        format!("Reading MCU information over {}", protocol.name()),
        None,
    );

    match protocol {
        Protocol::Stm32Uart => {
            let baud = board
                .and_then(|board| board.baud.first().copied())
                .unwrap_or(115200);
            uart::mcu_info(&target, baud, &job, &mut report)?;
        }
        Protocol::Swd | Protocol::Jtag => {
            probe::mcu_info(board, &target, protocol, &job, &mut report)?
        }
        Protocol::Stm32Dfu => {
            ensure!(
                target.boot_ready(protocol),
                "Enter STM32 ROM DFU manually, then select the DFU device"
            );
            dfu::mcu_info(&target, &job, &mut report)?;
        }
        Protocol::ArduinoDfu => {
            let (_, transfer) = dfu::arduino_transfer(&target, false)?;
            report.add("usb_dfu_transfer_bytes", "usb_dfu_descriptor", transfer);
            report.missing(
                "device_id",
                "Arduino DFU exposes a board USB identity, not a silicon ID",
            );
        }
        Protocol::Picoboot => {
            pico::mcu_info(&target, allow_reset, &job, &mut report)?;
        }
        Protocol::Uf2 => unreachable!("UF2 reads are rejected before taking the lock"),
        Protocol::Bossac => {
            let board = board.context("Select the SAMD USB board profile")?;
            let connection = bossac::connect(board, &target, &mut job)?;
            report.set_endpoint(&connection.endpoint);
            report.add("device_id", "bossac", connection.chip);
            report.add("application_address", "bossac", board.flash_start);
            report.add(
                "application_bytes",
                "bossac",
                board.flash_end - board.flash_start,
            );
        }
        Protocol::SamBa => {
            let native = target.boot_ready(protocol);
            ensure!(
                native
                    || board
                        .is_some_and(|board| board.reset == crate::boards::Reset::DueProgramming),
                "Select an already active SAM-BA endpoint or use the Due Programming port while SAM-BA is active. The Programming-port bootloader transition can erase firmware; MCU Info will not trigger it."
            );
            sam::mcu_info(&target, native, &job, &mut report)?;
        }
        Protocol::Esp => {
            esp::mcu_info(&target, &job, &mut report)?;
        }
        Protocol::Avr109
        | Protocol::Jtag2Updi
        | Protocol::Stk500v1
        | Protocol::Stk500v2
        | Protocol::AvrProgrammer => {
            let board = if let Some(board) = board {
                board
            } else if protocol == Protocol::AvrProgrammer {
                let signature = avr::external_signature(
                    &target,
                    programmer.context("Select an AVR programmer")?,
                    &mut job,
                )?;
                crate::boards::get(
                    avr::controller_for_signature(signature)
                        .context("Unknown AVR signature; select the profile explicitly")?,
                )?
            } else {
                bail!("Choose the AVR board profile for this connection")
            };
            avr::mcu_info(board, &target, protocol, programmer, &mut job, &mut report)?;
        }
    }
    job.check()?;
    if let Some(hint) = report.restart_hint() {
        report.note(hint);
    }
    ensure!(
        report
            .readings
            .values()
            .any(|field| matches!(field, Reading::Read { .. })),
        "No MCU information could be read from the selected connection.\n{}",
        report.text()
    );
    Ok(report)
}

pub(super) fn enter_bootsel(target: &Device, board: &Board, job: &mut Job<'_>) -> Result<Device> {
    job.check()?;
    if target.can_pico_reset(board) {
        pico::request_bootsel(target)?;
    } else {
        touch_1200(target.serial_path()?)?;
    }
    job.emit(
        Stage::WaitingForBootloader,
        "Waiting for the selected Pico in BOOTSEL",
        None,
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        job.wait()?;
        if let Some(endpoint) =
            recovery::boot_candidate(&devices::scan()?, target, board, Protocol::Picoboot)?
        {
            return Ok(endpoint);
        }
    }
    bail!("BOOTSEL did not appear. {}", board.instructions)
}

pub(super) const STM32_DBG_ID: u32 = 0xe004_2000;

pub(super) fn stm32_debug_address(identity: u16) -> u32 {
    match identity {
        0x467 => 0x4001_5800,
        0x483 => 0x5c00_1000,
        _ => STM32_DBG_ID,
    }
}

pub(super) fn stm32_factory_addresses(identity: u16) -> Option<(u32, u32)> {
    match identity {
        0x410 => Some((0x1fff_f7e0, 0x1fff_f7e8)),
        0x413 | 0x419 | 0x421 | 0x423 | 0x431 => Some((0x1fff_7a22, 0x1fff_7a10)),
        0x467 => Some((0x1fff_75e0, 0x1fff_7590)),
        0x483 => Some((0x1ff1_e880, 0x1ff1_e800)),
        _ => None,
    }
}

pub(super) fn stm32_identity(report: &mut Report, identity: u16, source: &'static str) {
    report.add("device_id", source, format!("0x{identity:04x}"));
    if let Some(profile) = &report.selected_profile
        && let Ok(board) = crate::boards::get(profile)
        && board.controller().chip_id != Some(identity)
    {
        report.note(format!(
            "Device ID 0x{identity:04x} differs from the selected profile {profile}."
        ));
    }
}

pub(super) fn stm32_registers(
    report: &mut Report,
    identity: u16,
    job: &Job<'_>,
    mut read: impl FnMut(u32, &mut [u8]) -> Result<()>,
) -> Result<()> {
    const SOURCE: &str = "chip_register";
    let Some((size, uid)) = stm32_factory_addresses(identity) else {
        for key in ["flash_capacity_bytes", "unique_id", "readout_protection"] {
            report.missing(key, "No documented register map for this device ID in FFF");
        }
        return Ok(());
    };
    job.check()?;
    let mut bytes = [0; 2];
    let capacity = read(size, &mut bytes).and_then(|()| {
        let size = u16::from_le_bytes(bytes);
        ensure!(
            size != 0 && size != u16::MAX,
            "Invalid flash-size register value"
        );
        Ok(u32::from(size) * 1024)
    });
    if let Ok(capacity) = capacity
        && let Some(profile) = &report.selected_profile
        && let Ok(board) = crate::boards::get(profile)
        && board.controller().flash_size != capacity
    {
        report.note(format!(
            "Read flash capacity ({capacity} bytes) differs from the selected profile {profile}."
        ));
    }
    report.read("flash_capacity_bytes", SOURCE, capacity);
    job.check()?;
    let mut bytes = [0; 12];
    report.read(
        "unique_id",
        SOURCE,
        read(uid, &mut bytes).map(|()| hex(&bytes)),
    );
    job.check()?;
    let protection = match identity {
        0x410 => 0x4002_201c,
        0x413 | 0x419 | 0x421 | 0x423 | 0x431 => 0x4002_3c14,
        _ => {
            report.missing(
                "readout_protection",
                "FFF has no supported RDP register map for this MCU",
            );
            return Ok(());
        }
    };
    let mut bytes = [0; 4];
    report.read(
        "readout_protection",
        SOURCE,
        read(protection, &mut bytes).map(|()| {
            if identity == 0x410 {
                u8::from(bytes[0] & 2 != 0)
            } else {
                match bytes[1] {
                    0xaa => 0,
                    0xcc => 2,
                    _ => 1,
                }
            }
        }),
    );
    Ok(())
}

pub(super) fn stm32_revision(word: u32) -> String {
    format!("0x{:04x}", word >> 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avr_usb_bridge_serial_is_connection_metadata() -> Result<()> {
        let mut target = Device {
            serial: Some("bridge123".into()),
            ports: vec!["COM40".into()],
            ..Device::default()
        };
        let mut report = Report::new(&target, Protocol::Stk500v2, None);
        report.missing("serial_number", "Unavailable from the bootloader");
        let json = serde_json::to_value(&report)?;
        assert_eq!(json["usb_bridge_serial_number"], "bridge123");
        assert_eq!(json["readings"]["serial_number"]["status"], "unavailable");
        assert!(report.text().contains("USB-Bridge s/n: bridge123"));
        let terminal = crate::cli::reports::info(&report);
        let (connection, readings) = terminal.split_once("Chip readings").unwrap();
        assert!(connection.contains("USB-Bridge s/n") && connection.contains("bridge123"));
        assert!(!readings.contains("bridge123"));

        let native = Report::new(&target, Protocol::Avr109, None);
        assert!(!native.text().contains("USB-Bridge s/n"));
        target.serial = None;
        let no_serial = Report::new(&target, Protocol::Stk500v2, None);
        assert!(!no_serial.text().contains("USB-Bridge s/n"));
        Ok(())
    }

    #[test]
    fn mixed_report_keeps_profiles_separate_and_preserves_read_sources() -> Result<()> {
        let target = Device {
            id: "adapter".into(),
            ..Device::default()
        };
        let board = crate::boards::get("stm32f411ce")?;
        let mut report = Report::new(&target, Protocol::Stm32Uart, Some(board));
        stm32_identity(&mut report, 0x421, "rom_response");
        report.missing("unique_id", "Readout is restricted");
        report.set_endpoint(&Device {
            id: "rom-adapter".into(),
            ..Device::default()
        });
        let json = serde_json::to_value(&report)?;
        assert_eq!(json["selected_profile"], "stm32f411ce");
        assert_eq!(json["device"], "adapter");
        assert_eq!(json["endpoint"], "rom-adapter");
        assert_eq!(
            json["readings"]["device_id"],
            serde_json::json!({"status": "read", "source": "rom_response", "value": "0x0421"})
        );
        assert_eq!(
            json["readings"]["unique_id"],
            serde_json::json!({"status": "unavailable", "reason": "Readout is restricted"})
        );
        assert!(report.text().contains("differs from the selected profile"));
        let terminal = crate::cli::reports::info(&report);
        assert!(terminal.starts_with('╭'));
        let rendered = clap::builder::StyledStr::from(terminal).to_string();
        assert!(rendered.contains("Connection") && rendered.contains("Chip readings"));
        assert!(rendered.contains("0x0421  [rom response]"));
        assert!(rendered.contains("Unavailable  Readout is restricted"));
        assert!(rendered.contains("differs from the selected profile"));
        assert!(rendered.contains(report.restart_hint().unwrap()));
        assert_eq!(report.observed_controller(), Some("stm32f446"));
        Ok(())
    }

    #[test]
    fn no_reset_refuses_serial_reads_before_opening_or_waiting() {
        let target = Device::explicit_port(Path::new("unopened"));
        let cancel = Cancel::default();
        let error = inspect(
            target.clone(),
            None,
            Some(Protocol::Esp),
            None,
            false,
            &cancel,
            |_| panic!("unexpected I/O"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("--no-reset"));
        cancel.request();
        let error = inspect(
            target,
            None,
            Some(Protocol::Esp),
            None,
            true,
            &cancel,
            |_| panic!("unexpected I/O"),
        )
        .unwrap_err();
        assert!(error.is::<Cancelled>());
    }
}
