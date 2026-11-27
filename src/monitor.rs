use crate::{
    devices::{self, Device},
    flash::{self, Cancel},
};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serialport::{DataBits, FlowControl, Parity, StopBits};
use std::{
    collections::VecDeque,
    fs::OpenOptions,
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum LineEnding {
    None,
    Lf,
    #[default]
    CrLf,
}
#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum MonitorParity {
    #[default]
    None,
    Even,
    Odd,
}
#[derive(Clone, Debug)]
pub struct Options {
    pub baud: u32,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: MonitorParity,
    pub line_ending: LineEnding,
    pub hex: bool,
    pub timestamps: bool,
    pub dtr: bool,
    pub rts: bool,
    pub allow_klipper_takeover: bool,
    pub log: Option<PathBuf>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            baud: 115200,
            data_bits: 8,
            stop_bits: 1,
            parity: MonitorParity::None,
            line_ending: LineEnding::CrLf,
            hex: false,
            timestamps: false,
            dtr: false,
            rts: false,
            allow_klipper_takeover: false,
            log: None,
        }
    }
}

pub enum Event {
    Data(String),
    Status(String),
}
enum Command {
    Send(Vec<u8>),
    Hex(bool),
    Baud(u32),
    Log(Option<std::fs::File>),
}

pub struct Monitor {
    pub target: Device,
    pub options: Options,
    pub events: Receiver<Event>,
    commands: SyncSender<Command>,
    cancel: Cancel,
    worker: Option<thread::JoinHandle<()>>,
}

impl Monitor {
    pub fn start(target: Device, options: Options) -> Result<Self> {
        target.serial_path()?;
        let lock = flash::lock_target(&target, crate::boards::Protocol::Stk500v1)?;
        let target = if target.id.starts_with("explicit:") {
            target
        } else {
            target.revalidate(&crate::devices::scan()?)?
        };
        let target = crate::access::prepare(&target, options.allow_klipper_takeover)?;
        let log = options
            .log
            .as_ref()
            .map(|path| OpenOptions::new().create(true).append(true).open(path))
            .transpose()
            .context("Could not open monitor log")?;
        let cancel = Cancel::default();
        let worker_cancel = cancel.clone();
        let (events_tx, events) = mpsc::sync_channel(128);
        let (commands, commands_rx) = mpsc::sync_channel(32);
        let worker_target = target.clone();
        let worker_options = options.clone();
        let worker = thread::spawn(move || {
            let _lock = lock;
            if let Err(error) = receive(
                worker_target,
                worker_options,
                worker_cancel,
                &events_tx,
                commands_rx,
                log,
            ) {
                let _ = events_tx.try_send(Event::Status(format!("Monitor stopped: {error:#}")));
            }
        });
        Ok(Self {
            target,
            options,
            events,
            commands,
            cancel,
            worker: Some(worker),
        })
    }
    pub fn send(&self, text: &str) -> Result<()> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.extend_from_slice(match self.options.line_ending {
            LineEnding::None => b"",
            LineEnding::Lf => b"\n",
            LineEnding::CrLf => b"\r\n",
        });
        self.commands
            .try_send(Command::Send(bytes))
            .context("Monitor send queue is full or closed")
    }
    pub fn set_hex(&mut self, hex: bool) -> Result<()> {
        self.commands
            .try_send(Command::Hex(hex))
            .context("Monitor command queue is full or closed")?;
        self.options.hex = hex;
        Ok(())
    }
    pub fn set_baud(&mut self, baud: u32) -> Result<()> {
        anyhow::ensure!(baud > 0, "Baud must be positive");
        self.commands
            .try_send(Command::Baud(baud))
            .context("Monitor command queue is full or closed")?;
        self.options.baud = baud;
        Ok(())
    }
    pub fn set_log(&mut self, path: Option<PathBuf>) -> Result<()> {
        let file = path
            .as_ref()
            .map(|p| OpenOptions::new().create(true).append(true).open(p))
            .transpose()?;
        self.commands
            .try_send(Command::Log(file))
            .context("Monitor command queue is full or closed")?;
        self.options.log = path;
        Ok(())
    }
    pub fn stop(&mut self) {
        self.cancel.request();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn receive(
    target: Device,
    mut options: Options,
    cancel: Cancel,
    events: &SyncSender<Event>,
    commands: Receiver<Command>,
    mut log: Option<std::fs::File>,
) -> Result<()> {
    let mut current = target.clone();
    let mut port: Option<Box<dyn serialport::SerialPort>> = None;
    let mut retry = Instant::now();
    let mut dropped = 0u64;
    let mut bytes = [0; 4096];
    let mut decoder = Decoder::default();
    while !cancel.requested() {
        while let Ok(command) = commands.try_recv() {
            apply_command(command, &mut options, &mut port, &mut log, events)?;
        }
        if port.is_none() {
            if Instant::now() < retry {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            retry = Instant::now() + Duration::from_millis(500);
            if !target.id.starts_with("explicit:") {
                let snapshot = devices::scan()?;
                let candidates: Vec<_> = snapshot
                    .into_iter()
                    .filter(|d| reconnects(&target, d))
                    .collect();
                let [device] = candidates.as_slice() else {
                    continue;
                };
                current = device.clone();
            }
            let path = current
                .serial_path()?
                .to_str()
                .context("Unsupported port path")?;
            match serialport::new(path, options.baud)
                .timeout(Duration::from_millis(100))
                .data_bits(match options.data_bits {
                    5 => DataBits::Five,
                    6 => DataBits::Six,
                    7 => DataBits::Seven,
                    8 => DataBits::Eight,
                    _ => bail!("Data bits must be 5 to 8"),
                })
                .stop_bits(if options.stop_bits == 2 {
                    StopBits::Two
                } else {
                    StopBits::One
                })
                .parity(match options.parity {
                    MonitorParity::None => Parity::None,
                    MonitorParity::Even => Parity::Even,
                    MonitorParity::Odd => Parity::Odd,
                })
                .flow_control(FlowControl::None)
                .dtr_on_open(options.dtr)
                .open()
            {
                Ok(mut connected) => {
                    connected.write_request_to_send(options.rts)?;
                    port = Some(connected);
                    decoder = Decoder::default();
                    let _ = events.try_send(Event::Status(format!(
                        "Connected · {path} · {} baud",
                        options.baud
                    )));
                }
                Err(error) => {
                    let _ = events.try_send(Event::Status(format!("Waiting for port: {error}")));
                    continue;
                }
            }
        }
        let connected = port.as_mut().unwrap();
        match connected.read(&mut bytes) {
            Ok(0) => {}
            Ok(count) => {
                let text = if options.hex {
                    bytes[..count].iter().map(|b| format!("{b:02X} ")).collect()
                } else {
                    decoder.decode(&bytes[..count])
                };
                let text = if options.timestamps {
                    format!(
                        "[{}] {text}",
                        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis()
                    )
                } else {
                    text
                };
                if let Some(log) = log.as_mut() {
                    log.write_all(text.as_bytes())?;
                }
                if dropped > 0
                    && events
                        .try_send(Event::Status(format!(
                            "Display queue dropped {dropped} chunks; logging remains complete"
                        )))
                        .is_ok()
                {
                    dropped = 0;
                }
                if events.try_send(Event::Data(text)).is_err() {
                    dropped += 1;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                port = None;
                if target.id.starts_with("explicit:") {
                    bail!(
                        "Port disconnected: {error}. Select the device again; this path has no USB identity for safe reconnect"
                    );
                }
                let _ = events.try_send(Event::Status(format!(
                    "Disconnected: {error}. Waiting for the same device"
                )));
            }
        }
    }
    if let Some(log) = log.as_mut() {
        log.flush()?;
    }
    Ok(())
}

fn apply_command(
    command: Command,
    options: &mut Options,
    port: &mut Option<Box<dyn serialport::SerialPort>>,
    log: &mut Option<std::fs::File>,
    events: &SyncSender<Event>,
) -> Result<()> {
    match command {
        Command::Send(bytes) => {
            if let Some(port) = port.as_mut() {
                port.write_all(&bytes)?;
            } else {
                let _ = events.try_send(Event::Status(
                    "Not connected; input discarded instead of replaying after reconnect".into(),
                ));
            }
        }
        Command::Hex(hex) => options.hex = hex,
        Command::Baud(baud) => {
            if let Some(port) = port.as_mut() {
                port.set_baud_rate(baud)?;
            }
            options.baud = baud;
        }
        Command::Log(file) => {
            if let Some(log) = log.as_mut() {
                log.flush()?;
            }
            *log = file;
        }
    }
    Ok(())
}

pub fn reconnects(original: &Device, candidate: &Device) -> bool {
    candidate.ports.len() == 1
        && candidate.boot_protocol.is_none()
        && original.location.is_some()
        && original.location == candidate.location
        && original.vid == candidate.vid
        && original.pid == candidate.pid
        && original.serial == candidate.serial
        && (original.serial.is_some() || original.same_attachment(candidate))
}

#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
}
impl Decoder {
    fn decode(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut text = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    text.push_str(valid);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    text.push_str(std::str::from_utf8(&self.pending[..valid]).unwrap());
                    self.pending.drain(..valid);
                    if let Some(length) = error.error_len() {
                        text.push('\u{fffd}');
                        self.pending.drain(..length);
                    } else {
                        break;
                    }
                }
            }
        }
        text.chars()
            .flat_map(|c| {
                if c.is_control() && !matches!(c, '\n' | '\t' | '\r') {
                    c.escape_default().collect::<Vec<_>>()
                } else {
                    vec![c]
                }
            })
            .collect()
    }
}

pub struct Buffer {
    pub lines: VecDeque<String>,
    max_lines: usize,
}
impl Default for Buffer {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            max_lines: 2000,
        }
    }
}
impl Buffer {
    pub fn push(&mut self, text: &str) {
        if self.lines.is_empty() {
            self.lines.push_back(String::new());
        }
        for part in text.split_inclusive('\n') {
            let last = self.lines.back_mut().unwrap();
            let available = 8192usize.saturating_sub(last.len());
            let mut boundary = part.len().min(available);
            while !part.is_char_boundary(boundary) {
                boundary -= 1;
            }
            last.push_str(&part[..boundary]);
            if part.ends_with('\n') || last.len() >= 8192 {
                self.lines.push_back(String::new());
            }
            while self.lines.len() > self.max_lines {
                self.lines.pop_front();
            }
        }
    }
    pub fn text(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disconnected_input_is_discarded_and_display_changes_do_not_open_ports() {
        let (events, receiver) = mpsc::sync_channel(8);
        let mut options = Options::default();
        let mut port = None;
        let mut log = None;
        apply_command(
            Command::Send(b"reboot\n".to_vec()),
            &mut options,
            &mut port,
            &mut log,
            &events,
        )
        .unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(),Event::Status(text) if text.contains("discarded"))
        );
        apply_command(
            Command::Hex(true),
            &mut options,
            &mut port,
            &mut log,
            &events,
        )
        .unwrap();
        apply_command(
            Command::Baud(921600),
            &mut options,
            &mut port,
            &mut log,
            &events,
        )
        .unwrap();
        assert!(port.is_none());
        assert!(options.hex);
        assert_eq!(options.baud, 921600);
    }
    #[test]
    fn decoder_handles_split_utf8_and_escapes_terminal_commands() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.decode(&[0xc3]), "");
        assert_eq!(
            decoder.decode(&[0xa4, 0x1b, b'[', b'2', b'J']),
            "ä\\u{1b}[2J"
        );
    }
    #[test]
    fn storage_is_bounded_even_without_newlines() {
        let mut buffer = Buffer::default();
        for _ in 0..10000 {
            buffer.push("data\n");
        }
        assert!(buffer.lines.len() <= 2000);
        for _ in 0..10000 {
            buffer.push(&"x".repeat(5000));
        }
        assert!(buffer.lines.len() <= 2000);
        assert!(buffer.lines.iter().all(|line| line.len() <= 8192));
    }
    #[test]
    fn replacement_devices_and_bootloaders_are_not_opened_as_monitors() {
        let original = Device {
            location: Some("usb:1:2".into()),
            serial: Some("A".into()),
            ports: vec!["old".into()],
            ..Device::default()
        };
        let mut candidate = original.clone();
        candidate.ports = vec!["new".into()];
        assert!(reconnects(&original, &candidate));
        candidate.serial = Some("B".into());
        assert!(!reconnects(&original, &candidate));
        let original = Device {
            serial: None,
            attachment: "old-attachment".into(),
            ..original
        };
        candidate.serial = None;
        candidate.attachment = "new-attachment".into();
        assert!(!reconnects(&original, &candidate));
    }
}
