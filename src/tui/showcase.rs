use std::io::Write;

use anyhow::ensure;
use ratatui::backend::TestBackend;
use serde::Serialize;

use super::*;
use crate::{
    firmware::{Firmware, Segment},
    flash::{Evidence, Report, Stage, Verification, extract, mcu_info},
    monitor::{Options, plot::Chunk},
};

const COLUMNS: u16 = 86;
const ROWS: u16 = 25;
const FRAME_MS: u32 = 250;
const MENU_MOVE_MS: u32 = 350;
const BOARD: &str = "btt-skr-pico-v1.0";
const FIRMWARE_BYTE: u8 = 0xa5;
const FIRMWARE: &[(&str, usize)] = &[
    ("skr-pico-stable.bin", 24 * 1024),
    ("skr-pico-update.bin", 28 * 1024),
];

#[derive(Serialize)]
struct Capture<'a> {
    columns: u16,
    rows: u16,
    duration_ms: u32,
    cells: Vec<Cell<'a>>,
}

#[derive(Serialize)]
struct Cell<'a> {
    x: u16,
    y: u16,
    symbol: &'a str,
    foreground: String,
    background: String,
    bold: bool,
    dim: bool,
    reversed: bool,
}

struct Recorder<'a> {
    app: App,
    terminal: Terminal<TestBackend>,
    output: &'a mut dyn Write,
}

impl Recorder<'_> {
    fn key(&mut self, code: KeyCode, expected: Screen) -> Result<()> {
        ensure!(
            !self.app.key(KeyEvent::new(code, KeyModifiers::NONE)),
            "Showcase exited on {code:?}"
        );
        ensure!(
            self.app.screen == expected,
            "Unexpected screen after {code:?}: {}",
            self.app.status_text()
        );
        Ok(())
    }

    fn capture(&mut self, duration_ms: u32) -> Result<()> {
        let frame = self.terminal.draw(|frame| self.app.render(frame))?;
        let cells = frame
            .buffer
            .content
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.symbol() != " " || cell.bg != Color::Reset)
            .map(|(index, cell)| Cell {
                x: (index % usize::from(COLUMNS)) as u16,
                y: (index / usize::from(COLUMNS)) as u16,
                symbol: cell.symbol(),
                foreground: cell.fg.to_string(),
                background: cell.bg.to_string(),
                bold: cell.modifier.contains(Modifier::BOLD),
                dim: cell.modifier.contains(Modifier::DIM),
                reversed: cell.modifier.contains(Modifier::REVERSED),
            })
            .collect();
        serde_json::to_writer(
            &mut self.output,
            &Capture {
                columns: COLUMNS,
                rows: ROWS,
                duration_ms,
                cells,
            },
        )?;
        writeln!(self.output)?;
        Ok(())
    }

    fn open_menu_item(&mut self, item: usize, hold_ms: u32) -> Result<()> {
        ensure!(
            self.app.screen == Screen::Home,
            "Expected the operations menu"
        );
        let current = home::visible_items()
            .position(|index| index == self.app.index)
            .context("No highlighted operation")?;
        let target = home::visible_items()
            .position(|index| index == item)
            .context("The showcase operation is missing from the menu")?;
        let direction = if target > current {
            KeyCode::Down
        } else {
            KeyCode::Up
        };
        for _ in 0..current.abs_diff(target) {
            self.capture(MENU_MOVE_MS)?;
            self.key(direction, Screen::Home)?;
        }
        self.capture(hold_ms)?;
        self.key(KeyCode::Enter, Screen::Devices)
    }

    fn select_pico(&mut self, initial_ms: u32, selected_ms: u32, next: Screen) -> Result<()> {
        self.capture(initial_ms)?;
        self.key(KeyCode::Down, Screen::Devices)?;
        ensure!(
            self.app
                .visible_devices()
                .get(self.app.index)
                .is_some_and(|device| { device.board_candidates.iter().any(|id| id == BOARD) }),
            "Showcase selected an unexpected board"
        );
        self.capture(selected_ms)?;
        self.key(KeyCode::Enter, next)
    }

    fn mcu_info(&mut self) -> Result<()> {
        self.open_menu_item(home::MCU_INFO, 1000)?;
        self.select_pico(550, 1050, Screen::Upload)?;
        let operation = self
            .app
            .operation
            .context("Simulated MCU read was not started")?;
        let board = self.app.board.context("Select the demo board")?;
        let target = self.app.device.as_ref().context("Select the demo device")?;
        let mut report = mcu_info::Report::new(target, Protocol::Picoboot, Some(board));
        report.add("controller_family", "rom_usb_descriptor", &board.mcu);
        report.add("device_id", "chip_register", "0x10002927");
        report.add("revision", "chip_register", 1);
        report.add("boot_rom_version", "rom_memory", 3);
        report.add("flash_jedec_id", "external_flash", "ef4015");
        report.add(
            "flash_capacity_bytes",
            "external_flash",
            board.flash_end - board.flash_start,
        );
        self.capture(750)?;
        self.app.message(Message::Inspected(operation, Ok(report)));
        ensure!(
            self.app.screen == Screen::McuInfo,
            "Missing MCU Info result"
        );
        self.capture(2750)?;
        self.key(KeyCode::Esc, Screen::Devices)?;
        self.key(KeyCode::Esc, Screen::Home)
    }

    fn flash(&mut self) -> Result<()> {
        self.open_menu_item(home::FLASH, 800)?;
        self.select_pico(450, 800, Screen::Files)?;
        self.capture(950)?;
        self.key(KeyCode::Down, Screen::Files)?;
        self.capture(1050)?;
        self.key(KeyCode::Enter, Screen::Review)?;
        let prepared = self
            .app
            .prepared
            .as_ref()
            .context("Simulated firmware preflight")?;
        ensure!(
            prepared.board.id == BOARD && prepared.firmware.name == FIRMWARE[1].0,
            "Showcase selected an unexpected board or firmware file"
        );
        let bytes = prepared.firmware.segments[0].data.len() as u64;
        let report = Report {
            board: BOARD,
            protocol: prepared.protocol,
            device: "BTT SKR Pico".into(),
            firmware: prepared.firmware.name.clone(),
            ranges: prepared.firmware.ranges(),
            verification: Verification::Verified,
            bytes_written: bytes,
            addressed_image_sha256: prepared.firmware.sha256(),
            source_sha256: prepared.firmware.source_sha256.clone(),
            evidence: Evidence {
                chip_identity: Some("RP2040".into()),
                verification_method: Some("flash readback".into()),
                bytes_verified: bytes,
                restart_requested: true,
                application_observed: true,
                ..Evidence::default()
            },
        };
        self.capture(1900)?;
        self.key(KeyCode::Enter, Screen::Upload)?;
        let operation = self
            .app
            .operation
            .context("Simulated flash was not started")?;
        let mut elapsed_ms = 0;
        let mut start = 0.0;
        for (stage, frames, end, message) in [
            (Stage::Connecting, 2, 0.0, "Connecting to the board"),
            (
                Stage::Reading,
                2,
                0.05,
                "Reading Pico sectors to preserve existing data",
            ),
            (
                Stage::Writing,
                12,
                0.99,
                "Programming and verifying Pico flash",
            ),
            (Stage::Restarting, 2, 1.0, "Starting Pico firmware"),
        ] {
            for frame in 1..=frames {
                self.app.upload_started = Some(Instant::now() - Duration::from_millis(elapsed_ms));
                self.app.message(Message::Progress(
                    operation,
                    Progress {
                        stage,
                        message: message.into(),
                        fraction: Some(
                            start + (end - start) * f64::from(frame) / f64::from(frames),
                        ),
                    },
                ));
                self.capture(FRAME_MS)?;
                elapsed_ms += u64::from(FRAME_MS);
            }
            start = end;
        }
        self.app.upload_started = Some(Instant::now() - Duration::from_millis(elapsed_ms));
        self.app.message(Message::Finished(operation, Ok(report)));
        ensure!(self.app.screen == Screen::Result, "Missing flash result");
        self.capture(2100)?;
        self.app
            .message(Message::Snapshot(Ok(devices(true)), Vec::new()));
        self.key(KeyCode::Enter, Screen::Home)
    }

    fn reset(&mut self) -> Result<()> {
        self.open_menu_item(home::RESET, 850)?;
        self.select_pico(350, 650, Screen::Review)?;
        self.capture(1550)?;
        self.key(KeyCode::Enter, Screen::Upload)?;
        let operation = self
            .app
            .operation
            .context("Simulated reset was not started")?;
        let name = self
            .app
            .board
            .context("Select the demo board")?
            .name
            .clone();
        self.capture(650)?;
        self.app
            .message(Message::ResetFinished(operation, Ok(name)));
        ensure!(self.app.screen == Screen::Result, "Missing reset result");
        self.capture(1650)?;
        self.key(KeyCode::Enter, Screen::Home)
    }

    fn extract(&mut self) -> Result<()> {
        self.open_menu_item(home::EXTRACT, 850)?;
        self.select_pico(350, 650, Screen::Files)?;
        self.capture(1050)?;
        self.key(KeyCode::Enter, Screen::Input)?;
        self.capture(1400)?;
        self.key(KeyCode::Enter, Screen::Review)?;
        let board = self.app.board.context("Select the demo board")?;
        let output = self
            .app
            .extract_output
            .clone()
            .context("Choose a backup filename")?;
        let bytes = (board.flash_end - board.flash_start) as usize;
        let mut data = vec![0xff; bytes];
        data[..FIRMWARE[1].1].fill(FIRMWARE_BYTE);
        let report = extract::Report {
            output,
            manifest: None,
            board: BOARD,
            protocol: Protocol::Picoboot,
            address: board.flash_start,
            bytes: bytes as u64,
            sha256: crate::checksum::sha256(&data),
            evidence: Evidence::default(),
        };
        self.capture(1400)?;
        self.key(KeyCode::Enter, Screen::Upload)?;
        let operation = self
            .app
            .operation
            .context("Simulated extraction was not started")?;
        self.app
            .message(Message::Snapshot(Ok(devices(false)), Vec::new()));
        for frame in 1..=6 {
            self.app.message(Message::Progress(
                operation,
                Progress {
                    stage: Stage::Reading,
                    message: "Reading firmware".into(),
                    fraction: Some(f64::from(frame) / 6.0),
                },
            ));
            self.capture(FRAME_MS)?;
        }
        self.app
            .message(Message::ExtractFinished(operation, Ok(report)));
        ensure!(
            self.app.screen == Screen::Result,
            "Missing extraction result"
        );
        self.capture(2300)?;
        self.app
            .message(Message::Snapshot(Ok(devices(true)), Vec::new()));
        self.key(KeyCode::Enter, Screen::Home)
    }

    fn monitor(&mut self) -> Result<()> {
        self.open_menu_item(home::MONITOR, 850)?;
        self.select_pico(350, 650, Screen::Monitor)?;
        self.app.monitor_buffer.push("SKR Pico: firmware ready\n");

        for index in 0..27 {
            match index {
                11 => self.key(KeyCode::Tab, Screen::Plotter)?,
                19 => self.key(KeyCode::Down, Screen::Plotter)?,
                24 => self.key(KeyCode::Up, Screen::Plotter)?,
                _ => {}
            }
            let t = f64::from(index);
            let bed = 58.8 - 10.8 * (-t / 8.0).exp() + 0.22 * (t / 1.7).sin();
            let sample = format!("bed={bed:.2} C  target=60.00 C\n");
            self.app.monitor_buffer.push(&sample);
            self.app.plotter.data.push(Chunk::contiguous(&sample));
            self.capture(FRAME_MS)?;
        }
        ensure!(
            self.app.plotter.data.history.series.len() == 2,
            "Expected two plotted telemetry channels"
        );
        self.key(KeyCode::Char(' '), Screen::Plotter)?;
        self.capture(1400)
    }
}

pub fn record_showcase(output: &mut dyn Write) -> Result<()> {
    let (sender, _receiver) = mpsc::channel();
    let mut app = App::with_context(sender, aliases::Aliases::default(), String::new(), None);
    app.showcase = true;
    app.message(Message::Snapshot(Ok(devices(false)), Vec::new()));
    let mut recorder = Recorder {
        app,
        terminal: Terminal::new(TestBackend::new(COLUMNS, ROWS))?,
        output,
    };
    recorder.capture(MENU_MOVE_MS)?;
    recorder.mcu_info()?;
    recorder.flash()?;
    recorder.reset()?;
    recorder.extract()?;
    recorder.monitor()?;
    recorder.output.flush()?;
    Ok(())
}

fn devices(running: bool) -> Vec<Device> {
    let uno = Device {
        id: "usb:demo:1".into(),
        name: "Arduino Uno R3".into(),
        vid: Some(0x2341),
        pid: Some(0x0043),
        ports: vec!["COM5".into()],
        board_candidates: vec!["arduino-uno-r3".into()],
        ..Device::default()
    };
    let pico = Device {
        id: "usb:demo:2".into(),
        name: if running {
            "FFF SKR Pico Blink"
        } else {
            "RP2 Boot"
        }
        .into(),
        vid: Some(if running { 0x1209 } else { 0x2e8a }),
        pid: Some(if running { 0x0001 } else { 0x0003 }),
        serial: Some("E6616408438F4127".into()),
        ports: if running {
            vec!["COM7".into()]
        } else {
            Vec::new()
        },
        board_candidates: vec![BOARD.into()],
        boot_protocol: (!running).then_some(Protocol::Uf2),
        pico_reset_interface: running.then_some(2),
        location: Some("usb:demo:2".into()),
        ..Device::default()
    };
    vec![uno, pico]
}

pub(super) fn list_firmware(app: &mut App) {
    if app.purpose == Purpose::Extract {
        let directory = PathBuf::from("C:/Demo/Backups");
        app.files = vec![Entry {
            path: directory.clone(),
            directory: true,
            size: None,
        }];
        app.directory = Some(directory);
        return;
    }
    let directory = PathBuf::from("C:/Demo/Firmware");
    app.files = FIRMWARE
        .iter()
        .map(|&(name, size)| Entry {
            path: directory.join(name),
            directory: false,
            size: Some(size as u64),
        })
        .collect();
    app.directory = Some(directory);
}

pub(super) fn prepare_firmware(
    board: &'static Board,
    device: Option<Device>,
    settings: Settings,
    source: &Source,
) -> Result<Prepared> {
    let Source::File { path, .. } = source else {
        return Err(anyhow!("Select a simulated firmware file"));
    };
    let &(name, size) = FIRMWARE
        .iter()
        .find(|(name, _)| path.file_name().is_some_and(|file| file == *name))
        .context("Unknown simulated firmware file")?;
    let data = vec![FIRMWARE_BYTE; size];
    Ok(Prepared {
        board,
        protocol: Protocol::Picoboot,
        device,
        settings,
        firmware: Firmware {
            name: name.into(),
            source_sha256: Some(crate::checksum::sha256(&data)),
            segments: vec![Segment {
                address: board.flash_start,
                data,
            }],
            uf2: None,
        },
        erase_only: None,
    })
}

pub(super) fn start_monitor(app: &mut App, target: &Device, options: &Options) {
    app.plotter = plotter::Plotter::default();
    app.set_screen(Screen::Monitor);
    app.status = format!(
        "Connected to {} · {} baud",
        target.ports[0].display(),
        options.baud
    );
}
