use crate::{
    devices::{self, Device},
    flash::{self, Cancel},
};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) mod plot;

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
    pub detect_baud: bool,
    pub reconnect: Reconnect,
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
            detect_baud: true,
            reconnect: Reconnect::Attachment,
            data_bits: 8,
            stop_bits: 1,
            parity: MonitorParity::None,
            line_ending: LineEnding::CrLf,
            hex: false,
            timestamps: false,
            dtr: true,
            rts: false,
            allow_klipper_takeover: false,
            log: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reconnect {
    Off,
    Attachment,
    Device,
}

pub enum Event {
    Data(String),
    Status(String),
    TestingBaud(u32, String),
    Connected(String),
    Reconnecting(String),
    Failed(String),
}
enum Command {
    Send(Vec<u8>),
    Hex(bool),
    Baud(u32),
    AutoBaud,
    Log(Option<std::fs::File>),
}

pub struct Monitor {
    pub target: Device,
    pub options: Options,
    pub events: Receiver<Event>,
    pub(crate) plot_events: Option<Receiver<plot::Chunk>>,
    commands: SyncSender<Command>,
    cancel: Cancel,
    worker: Option<thread::JoinHandle<()>>,
}

impl Monitor {
    pub fn start(target: Device, options: Options) -> Result<Self> {
        Self::start_inner(target, options, false)
    }

    pub(crate) fn start_plotting(target: Device, options: Options) -> Result<Self> {
        Self::start_inner(target, options, true)
    }

    fn start_inner(target: Device, options: Options, plotting: bool) -> Result<Self> {
        let target = crate::setup::prepare_active(&target)?;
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
        let (plot_stream, plot_events) = if plotting {
            let (sender, receiver) = mpsc::sync_channel(128);
            (Some(PlotStream::new(sender)), Some(receiver))
        } else {
            (None, None)
        };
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
                plot_stream,
            ) {
                let _ = events_tx.try_send(Event::Failed(format!("Monitor stopped: {error:#}")));
            }
        });
        Ok(Self {
            target,
            options,
            events,
            plot_events,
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
        self.options.detect_baud = false;
        Ok(())
    }
    pub fn set_auto_baud(&mut self) -> Result<()> {
        self.commands
            .try_send(Command::AutoBaud)
            .context("Monitor command queue is full or closed")?;
        self.options.detect_baud = true;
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

struct PlotStream {
    sender: SyncSender<plot::Chunk>,
    boundary: plot::Boundary,
}

impl PlotStream {
    fn new(sender: SyncSender<plot::Chunk>) -> Self {
        Self {
            sender,
            boundary: plot::Boundary::Restart {
                at_line_start: true,
            },
        }
    }

    fn send(&mut self, text: String, ends_at_line_start: bool) {
        if text.is_empty() {
            return;
        }
        let chunk = plot::Chunk {
            text,
            boundary: self.boundary,
        };
        self.boundary = if self.sender.try_send(chunk).is_ok() {
            plot::Boundary::Continuous
        } else if matches!(self.boundary, plot::Boundary::Restart { .. }) {
            plot::Boundary::Restart {
                at_line_start: ends_at_line_start,
            }
        } else {
            plot::Boundary::Loss {
                at_line_start: ends_at_line_start,
            }
        };
    }
}

fn receive(
    target: Device,
    mut options: Options,
    cancel: Cancel,
    events: &SyncSender<Event>,
    commands: Receiver<Command>,
    mut log: Option<std::fs::File>,
    mut plot_stream: Option<PlotStream>,
) -> Result<()> {
    let data_bits = match options.data_bits {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        8 => DataBits::Eight,
        _ => bail!("Data bits must be 5 to 8"),
    };
    let mut connection: Option<Connection> = None;
    let mut opened = false;
    let mut retry = Instant::now();
    let mut dropped = 0u64;
    let mut bytes = [0; 4096];
    let mut decoder = Decoder::default();
    while !cancel.requested() {
        while let Ok(command) = commands.try_recv() {
            let sending = matches!(command, Command::Send(_));
            if matches!(command, Command::Baud(_) | Command::AutoBaud)
                && let Some(stream) = plot_stream.as_mut()
            {
                decoder = Decoder::default();
                stream.boundary = plot::Boundary::Restart {
                    at_line_start: false,
                };
            }
            if let Err(error) =
                apply_command(command, &mut options, connection.as_mut(), &mut log, events)
            {
                if !sending {
                    return Err(error);
                }
                connection = None;
                disconnected(&target, options.reconnect, events, &error)?;
            }
        }
        if connection.is_none() {
            if Instant::now() < retry {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            retry = Instant::now() + Duration::from_millis(500);
            match find_target(&target, options.reconnect, opened).and_then(|current| {
                let current = current.context("Waiting for the selected serial device")?;
                Connection::open(&target, &current, &options, data_bits)
            }) {
                Ok(connected) => {
                    opened = true;
                    decoder = Decoder::default();
                    if let Some(stream) = plot_stream.as_mut() {
                        stream.boundary = plot::Boundary::Restart {
                            at_line_start: true,
                        };
                    }
                    if connected.probe.is_some() {
                        connected.announce_test(events, options.baud);
                    } else {
                        connected.announce(events, options.baud);
                    }
                    connection = Some(connected);
                }
                Err(error) => {
                    let _ = events.try_send(Event::Reconnecting(format!("{error:#}")));
                    continue;
                }
            }
        }
        let connected = connection.as_mut().unwrap();
        match connected.read(&mut bytes, events) {
            Ok(count) => {
                let sample = if let Some(probe) = connected.probe.as_mut() {
                    if !probe.observe(&bytes[..count]) {
                        continue;
                    }
                    options.baud = probe.rate();
                    connected.announce(events, options.baud);
                    connected.probe.take()
                } else {
                    None
                };
                let received = sample
                    .as_ref()
                    .map_or(&bytes[..count], |probe| probe.sample.as_slice());
                let text = if options.hex {
                    received.iter().map(|b| format!("{b:02X} ")).collect()
                } else {
                    decoder.decode(received)
                };
                if let Some(stream) = plot_stream.as_mut() {
                    let decoded = if options.hex {
                        decoder.decode(received)
                    } else {
                        text.clone()
                    };
                    stream.send(
                        decoded,
                        received.ends_with(b"\n") || received.ends_with(b"\r"),
                    );
                }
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
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                connection = None;
                disconnected(&target, options.reconnect, events, &error)?;
            }
        }
    }
    if let Some(log) = log.as_mut() {
        log.flush()?;
    }
    Ok(())
}

struct Connection {
    port: Box<dyn SerialPort>,
    path: PathBuf,
    probe: Option<BaudProbe>,
    dtr: bool,
    rts: bool,
    _lock: Option<File>,
}

impl Connection {
    fn open(
        target: &Device,
        current: &Device,
        options: &Options,
        data_bits: DataBits,
    ) -> Result<Self> {
        let path = current.serial_path()?;
        let same_lock = match (&target.location, &current.location) {
            (None, None) => target.matches_port(path),
            (original, current) => original == current,
        };
        let lock = if same_lock {
            None
        } else {
            Some(flash::lock_target(
                current,
                crate::boards::Protocol::Stk500v1,
            )?)
        };
        let mut port = serialport::new(
            path.to_str().context("Unsupported port path")?,
            options.baud,
        )
        .timeout(Duration::from_millis(100))
        .data_bits(data_bits)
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
        .dtr_on_open(false)
        .open()
        .with_context(|| format!("Waiting for port {}", path.display()))?;
        port.write_request_to_send(options.rts)
            .with_context(|| format!("Could not set RTS on {}", path.display()))?;
        // Discard programming replies before asserting reset. Never purge after
        // DTR: the first application messages are part of the monitor output.
        if options.dtr {
            // USB bridges can deliver packets sampled at the programming baud
            // after SetLineCoding/clear has returned. Drain only before the
            // requested reset edge; all subsequent boot output is retained.
            port.set_timeout(Duration::from_millis(20))?;
            let deadline = Instant::now() + Duration::from_millis(120);
            let mut stale = [0; 1024];
            while Instant::now() < deadline {
                match port.read(&mut stale) {
                    Ok(_) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            port.set_timeout(Duration::from_millis(100))?;
            port.clear(ClearBuffer::Input)?;
            port.write_data_terminal_ready(true)
                .with_context(|| format!("Could not set DTR on {}", path.display()))?;
        }
        Ok(Self {
            port,
            path: path.to_owned(),
            probe: options.detect_baud.then(|| BaudProbe::new(options.baud)),
            dtr: options.dtr,
            rts: options.rts,
            _lock: lock,
        })
    }

    fn read(&mut self, bytes: &mut [u8], events: &SyncSender<Event>) -> io::Result<usize> {
        let testing_rate = if let Some(probe) = self.probe.as_mut()
            && probe.advance(Instant::now(), |baud| {
                set_baud(self.port.as_mut(), baud, self.dtr, self.rts).is_ok()
            }) {
            Some(probe.rate())
        } else {
            None
        };
        if let Some(rate) = testing_rate {
            self.port.clear(ClearBuffer::Input)?;
            self.announce_test(events, rate);
        }
        match self.port.read(bytes)? {
            0 => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Serial port closed",
            )),
            count => Ok(count),
        }
    }

    fn announce(&self, events: &SyncSender<Event>, baud: u32) {
        let _ = events.try_send(Event::Connected(format!(
            "Connected · {} · {baud} baud",
            self.path.display()
        )));
    }

    fn announce_test(&self, events: &SyncSender<Event>, baud: u32) {
        let _ = events.try_send(Event::TestingBaud(
            baud,
            format!("Testing baud on {} [{baud} baud]", self.path.display()),
        ));
    }
}

fn set_baud(port: &mut dyn SerialPort, baud: u32, dtr: bool, rts: bool) -> serialport::Result<()> {
    port.set_baud_rate(baud)?;
    // Windows SetCommState can replace control-line states previously set with
    // EscapeCommFunction. Restore them after changing the serial configuration.
    if cfg!(windows) {
        port.write_data_terminal_ready(dtr)?;
        port.write_request_to_send(rts)?;
    }
    Ok(())
}

fn disconnected(
    target: &Device,
    reconnect: Reconnect,
    events: &SyncSender<Event>,
    error: &dyn std::fmt::Display,
) -> Result<()> {
    match reconnect {
        Reconnect::Off => bail!("Port disconnected: {error}"),
        Reconnect::Attachment if target.id.starts_with("explicit:") => {
            bail!("Port disconnected: {error}. Select the device again.")
        }
        _ => {}
    }
    let _ = events.try_send(Event::Reconnecting(format!(
        "Disconnected: {error}. Waiting for the same device"
    )));
    Ok(())
}

fn find_target(target: &Device, reconnect: Reconnect, opened: bool) -> Result<Option<Device>> {
    if target.id.starts_with("explicit:") {
        return Ok(Some(target.clone()));
    }
    let snapshot = devices::scan()?;
    if !opened && let Ok(current) = target.revalidate(&snapshot) {
        return Ok(Some(current));
    }
    Ok(match reconnect {
        Reconnect::Off => None,
        Reconnect::Attachment => unique(snapshot.into_iter().filter(|d| reconnects(target, d))),
        Reconnect::Device => restore_target(target, &snapshot),
    })
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub(crate) fn restore_target(target: &Device, snapshot: &[Device]) -> Option<Device> {
    let path = target.serial_path().ok()?;
    unique(snapshot.iter().filter_map(|device| {
        if device.boot_protocol.is_some() || target.vid != device.vid || target.pid != device.pid {
            return None;
        }
        let same_device = match (&target.serial, &target.location) {
            (Some(serial), _) => device.serial.as_ref() == Some(serial),
            (None, Some(location)) => {
                device.serial.is_none()
                    && device.location.as_ref() == Some(location)
                    && device.usb_revision == target.usb_revision
            }
            (None, None) => device.id == target.id && device.matches_port(path),
        };
        if !same_device {
            return None;
        }
        let port = if let Some(interface) = target.interfaces.get(path) {
            unique(
                device
                    .ports
                    .iter()
                    .filter(|port| device.interfaces.get(*port) == Some(interface)),
            )?
        } else if let [port] = device.ports.as_slice() {
            port
        } else {
            device.ports.iter().find(|port| *port == path)?
        };
        let mut current = device.clone();
        current.ports = vec![port.clone()];
        Some(current)
    }))
}

fn apply_command(
    command: Command,
    options: &mut Options,
    connection: Option<&mut Connection>,
    log: &mut Option<std::fs::File>,
    events: &SyncSender<Event>,
) -> Result<()> {
    match command {
        Command::Send(bytes) => {
            if let Some(connection) = connection.filter(|connection| connection.probe.is_none()) {
                connection.port.write_all(&bytes)?;
            } else {
                let _ = events.try_send(Event::Status(
                    "Serial port is not ready; input discarded".into(),
                ));
            }
        }
        Command::Hex(hex) => options.hex = hex,
        Command::Baud(baud) => {
            if let Some(connection) = connection {
                set_baud(
                    connection.port.as_mut(),
                    baud,
                    connection.dtr,
                    connection.rts,
                )?;
                if connection.probe.take().is_some() {
                    connection.announce(events, baud);
                }
            }
            options.baud = baud;
            options.detect_baud = false;
        }
        Command::AutoBaud => {
            if let Some(connection) = connection {
                set_baud(
                    connection.port.as_mut(),
                    options.baud,
                    connection.dtr,
                    connection.rts,
                )?;
                connection.port.clear(ClearBuffer::Input)?;
                connection.probe = Some(BaudProbe::new(options.baud));
                connection.announce_test(events, options.baud);
            }
            options.detect_baud = true;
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

// Try common firmware rates first. Do not probe 1200 baud: some native USB boards
// use that line coding to enter a bootloader.
pub(crate) const BAUD_RATES: &[u32] = &[
    115200, 9600, 57600, 38400, 19200, 230400, 250000, 74880, 460800, 921600, 500000, 1000000,
    2000000, 4800, 2400,
];
const BAUD_SAMPLE_WINDOW: Duration = Duration::from_millis(1200);
const MAX_BAUD_SAMPLE: usize = 4096;

struct BaudProbe {
    rates: Vec<u32>,
    index: usize,
    deadline: Instant,
    sample: Vec<u8>,
}

impl BaudProbe {
    fn new(preferred: u32) -> Self {
        Self {
            rates: std::iter::once(preferred)
                .chain(BAUD_RATES.iter().copied().filter(|rate| *rate != preferred))
                .collect(),
            index: 0,
            deadline: Instant::now() + BAUD_SAMPLE_WINDOW,
            sample: Vec::new(),
        }
    }

    fn rate(&self) -> u32 {
        self.rates[self.index]
    }

    fn advance(&mut self, now: Instant, mut set_rate: impl FnMut(u32) -> bool) -> bool {
        if now < self.deadline {
            return false;
        }
        self.sample.clear();
        self.deadline = now + BAUD_SAMPLE_WINDOW;
        for offset in 1..self.rates.len() {
            let next = (self.index + offset) % self.rates.len();
            if set_rate(self.rates[next]) {
                self.index = next;
                return true;
            }
        }
        false
    }

    fn observe(&mut self, bytes: &[u8]) -> bool {
        if self.sample.len() + bytes.len() > MAX_BAUD_SAMPLE {
            self.sample.clear();
        }
        self.sample.extend_from_slice(bytes);
        let text = loop {
            match std::str::from_utf8(&self.sample) {
                Ok(text) => break text,
                Err(error) if error.error_len().is_none() => {
                    // A code point split across reads does not invalidate the preceding text.
                    break std::str::from_utf8(&self.sample[..error.valid_up_to()]).unwrap();
                }
                Err(error) => {
                    // Switching baud can start in the middle of a UART frame. Discard
                    // the corrupt prefix so later text at this rate can still identify it.
                    let end = error.valid_up_to() + error.error_len().unwrap();
                    self.sample.drain(..end);
                    if self.sample.is_empty() {
                        return false;
                    }
                }
            }
        };
        let mut alphanumeric = text.chars().filter(|character| character.is_alphanumeric());
        let Some(first) = alphanumeric.next() else {
            return false;
        };
        alphanumeric.clone().count() >= 3
            && alphanumeric.any(|character| character != first)
            && text.chars().count() >= 8
            && text.chars().all(|character| {
                !character.is_control() || matches!(character, '\r' | '\n' | '\t' | '\x1b')
            })
            && text
                .trim_end_matches('\x1b')
                .split('\x1b')
                .skip(1)
                .all(|part| part.starts_with('['))
    }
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
    fn plot_queue_preserves_boundaries_when_chunks_are_dropped() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut stream = PlotStream::new(sender);
        stream.send("temp=1\n".into(), true);
        stream.send("temp=2".into(), false);
        assert!(matches!(
            receiver.try_recv().unwrap().boundary,
            plot::Boundary::Restart {
                at_line_start: true
            },
        ));

        stream.send("3\ntemp=4\n".into(), true);
        let chunk = receiver.try_recv().unwrap();
        assert_eq!(chunk.text, "3\ntemp=4\n");
        assert!(matches!(
            chunk.boundary,
            plot::Boundary::Loss {
                at_line_start: false
            }
        ));
    }

    #[test]
    fn auto_baud_can_be_reenabled_after_a_fixed_rate() {
        let (events, _) = mpsc::sync_channel(1);
        let mut options = Options {
            baud: 38400,
            detect_baud: false,
            ..Options::default()
        };
        apply_command(Command::AutoBaud, &mut options, None, &mut None, &events).unwrap();
        assert!(options.detect_baud);
        assert_eq!(options.baud, 38400);
    }

    #[test]
    fn baud_probe_tries_last_successful_rate_then_common_rates() {
        let probe = BaudProbe::new(74880);
        assert_eq!(probe.rate(), 74880);
        assert_eq!(&probe.rates[1..=7], &BAUD_RATES[..7]);
        assert_eq!(probe.rates.iter().filter(|&&rate| rate == 74880).count(), 1);

        let probe = BaudProbe::new(9600);
        assert_eq!(probe.rate(), 9600);
        assert_eq!(&probe.rates[1..3], &[115200, 57600]);
        assert_eq!(probe.rates.iter().filter(|&&rate| rate == 9600).count(), 1);
    }

    #[test]
    fn baud_probe_skips_unsupported_rates_and_discards_samples_when_switching() {
        let mut probe = BaudProbe::new(115200);
        assert!(!probe.observe(b"old"));
        let deadline = probe.deadline;
        assert!(!probe.advance(deadline - Duration::from_millis(1), |_| unreachable!()));
        let mut attempted = Vec::new();
        assert!(probe.advance(deadline, |baud| {
            attempted.push(baud);
            baud == 57600
        }));
        assert_eq!(attempted, [9600, 57600]);
        assert_eq!(probe.rate(), 57600);
        assert!(probe.sample.is_empty());
        assert!(probe.observe(b"Boot completed"));
    }

    #[test]
    fn baud_probe_requires_text_and_keeps_the_bytes_that_identified_the_rate() {
        let mut probe = BaudProbe::new(57600);
        assert_eq!(probe.rate(), 57600);
        assert_eq!(probe.rates.iter().filter(|&&rate| rate == 57600).count(), 1);
        assert!(!probe.rates.contains(&1200));
        assert!(!probe.observe(&[0x00, 0xff, 0x80, b'\n']));

        let mut probe = BaudProbe::new(9600);
        assert!(!probe.observe(b"xxxxxxxxxxxx"));

        let mut probe = BaudProbe::new(9600);
        assert!(!probe.observe(b"Temp"));
        assert!(probe.observe(b"eratur 22 \xc2"));
        assert_eq!(probe.sample, b"Temperatur 22 \xc2");

        let mut probe = BaudProbe::new(115200);
        assert!(probe.observe(b"\x1b[32mBoot complete\x1b[0m\r\n"));

        let mut probe = BaudProbe::new(38400);
        assert!(!probe.observe(&[0xff]));
        assert!(probe.observe(b"LED ON\r\n"));
        assert_eq!(probe.sample, b"LED ON\r\n");
    }

    #[test]
    fn restore_follows_the_selected_usb_interface_across_port_changes() {
        let target = Device {
            serial: Some("A".into()),
            vid: Some(0x0403),
            pid: Some(0x6010),
            location: Some("usb:1:2".into()),
            ports: vec!["old".into()],
            interfaces: [("old".into(), 1)].into(),
            ..Device::default()
        };
        let mut device = Device {
            location: Some("usb:1:3".into()),
            ports: vec!["other".into(), "new".into()],
            interfaces: [("other".into(), 0), ("new".into(), 1)].into(),
            ..target.clone()
        };
        let selected = restore_target(&target, std::slice::from_ref(&device)).unwrap();
        assert_eq!(selected.ports, vec![PathBuf::from("new")]);
        assert!(restore_target(&target, &[device.clone(), device.clone()]).is_none());
        device.boot_protocol = Some(crate::boards::Protocol::Avr109);
        assert!(restore_target(&target, std::slice::from_ref(&device)).is_none());
        device.boot_protocol = None;
        device.serial = Some("B".into());
        assert!(restore_target(&target, &[device]).is_none());
    }

    #[test]
    fn restore_uses_the_usb_socket_when_the_device_has_no_serial_number() {
        let target = Device {
            vid: Some(0x1a86),
            pid: Some(0x7523),
            location: Some("usb:1:2".into()),
            attachment: "old-attachment".into(),
            ports: vec!["old".into()],
            ..Device::default()
        };
        let mut current = Device {
            attachment: "new-attachment".into(),
            ports: vec!["new".into()],
            ..target.clone()
        };
        assert!(restore_target(&target, std::slice::from_ref(&current)).is_some());
        current.location = Some("usb:1:3".into());
        assert!(restore_target(&target, &[current]).is_none());
    }

    #[test]
    fn restore_follows_a_windows_serial_number_without_a_usb_location() {
        let target = Device {
            id: "serial:COM30".into(),
            vid: Some(0x2341),
            pid: Some(0x0042),
            serial: Some("MEGA-1".into()),
            ports: vec!["COM30".into()],
            ..Device::default()
        };
        let current = Device {
            id: "serial:COM31".into(),
            ports: vec!["COM31".into()],
            ..target.clone()
        };
        assert!(!reconnects(&target, &current));
        assert_eq!(
            restore_target(&target, &[current]).unwrap().ports,
            vec![PathBuf::from("COM31")]
        );
    }

    #[test]
    fn disconnected_input_is_discarded_and_display_changes_do_not_open_ports() {
        let (events, receiver) = mpsc::sync_channel(8);
        let mut options = Options::default();
        let mut log = None;
        apply_command(
            Command::Send(b"reboot\n".to_vec()),
            &mut options,
            None,
            &mut log,
            &events,
        )
        .unwrap();
        assert!(
            matches!(receiver.try_recv().unwrap(),Event::Status(text) if text.contains("discarded"))
        );
        apply_command(Command::Hex(true), &mut options, None, &mut log, &events).unwrap();
        apply_command(Command::Baud(921600), &mut options, None, &mut log, &events).unwrap();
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
