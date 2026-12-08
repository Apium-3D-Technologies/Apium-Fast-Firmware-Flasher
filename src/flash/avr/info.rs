use super::*;
use crate::flash::mcu_info::{Report, hex};
use serialport::SerialPort;
use std::io::Write;

pub(in crate::flash) fn mcu_info(
    board: &crate::boards::Board,
    target: &Device,
    protocol: Protocol,
    programmer: Option<&str>,
    job: &mut Job<'_>,
    report: &mut Report,
) -> Result<()> {
    match protocol {
        Protocol::Avr109 => {
            let endpoint = crate::flash::recovery::caterina(board, None, target, job)?;
            report.set_endpoint(&endpoint);
            let mut port = open_serial(&endpoint, board.baud[0])?;
            caterina_info(port.as_mut(), job, report)?;
        }
        Protocol::Stk500v1 | Protocol::Stk500v2 => {
            let mut result = Err(anyhow::anyhow!("No bootloader baud rate configured"));
            for &baud in &board.baud {
                job.check()?;
                result = (|| {
                    let mut port = open_serial(target, baud)?;
                    pulse_reset(port.as_mut(), protocol)?;
                    job.check()?;
                    match protocol {
                        Protocol::Stk500v1 => stk500v1_info(port.as_mut(), job, report),
                        _ => stk500v2_info(port.as_mut(), job, report),
                    }
                })();
                if result.is_ok() {
                    break;
                }
            }
            result.with_context(|| board.instructions.clone())?;
        }
        Protocol::AvrProgrammer | Protocol::Jtag2Updi => {
            let programmer = if protocol == Protocol::Jtag2Updi {
                "nanoevery"
            } else {
                programmer.context("Select an AVR programmer")?
            };
            ensure!(
                !programmer.eq_ignore_ascii_case("dryrun")
                    && !programmer.is_empty()
                    && programmer
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')),
                "Select a hardware AVRDUDE programmer ID"
            );
            let path = target.serial_path()?;
            let port = path
                .to_str()
                .context("Unsupported AVR programmer port name")?;
            validate_programmer_port(programmer, port)?;
            let helper = Helper::open()?;
            if protocol == Protocol::Jtag2Updi {
                crate::flash::touch_1200_cancellable(path, job)?;
            }
            programmer_info(board, path, programmer, &helper, job, report)?;
        }
        _ => bail!("This transport does not provide AVR information"),
    }
    Ok(())
}

pub(super) fn validate_programmer_port(programmer: &str, port: &str) -> Result<()> {
    let instruction =
        "Select an exact USB programmer, e.g. usb:<serial> or usb:<bus>:<device> where supported";
    ensure!(!port.eq_ignore_ascii_case("usb"), "{instruction}");
    let Some((kind, selector)) = port.split_once(':') else {
        return Ok(());
    };
    if !kind.eq_ignore_ascii_case("usb") {
        return Ok(());
    }
    let programmer = programmer.to_ascii_lowercase();
    ensure!(
        !selector.is_empty() && !selector.contains(['?', '*']),
        "{instruction}"
    );
    if let Some((bus, address)) = selector.split_once(':') {
        ensure!(
            (programmer.starts_with("usbasp") || programmer == "usbtiny")
                && bus.parse::<u32>().is_ok()
                && address.parse::<u8>().is_ok(),
            "{instruction}"
        );
    } else {
        ensure!(
            programmer != "usbtiny",
            "USBtiny needs an exact usb:<bus>:<device> selector"
        );
        use nusb::MaybeFuture;
        let matches = nusb::list_devices()
            .wait()?
            .filter(|device| {
                device
                    .serial_number()
                    .is_some_and(|serial| serial.ends_with(selector))
            })
            .take(2)
            .count();
        ensure!(
            matches == 1,
            "USB programmer serial selector does not name exactly one connected device"
        );
    }
    Ok(())
}

fn open_serial(target: &Device, baud: u32) -> Result<Box<dyn SerialPort>> {
    let path = target
        .serial_path()?
        .to_str()
        .context("Unsupported AVR serial port name")?;
    serialport::new(path, baud)
        .dtr_on_open(false)
        .timeout(Duration::from_millis(350))
        .open()
        .context("Could not open the selected AVR serial interface")
}

fn pulse_reset(port: &mut dyn SerialPort, protocol: Protocol) -> Result<()> {
    let mut lines = |asserted| -> Result<()> {
        let dtr = port.write_data_terminal_ready(asserted);
        let rts = port.write_request_to_send(asserted);
        dtr.or(rts)
            .context("Could not drive AVR bootloader reset lines")
    };
    lines(false)?;
    thread::sleep(Duration::from_millis(if protocol == Protocol::Stk500v1 {
        250
    } else {
        50
    }));
    lines(true)?;
    thread::sleep(Duration::from_micros(100));
    lines(false)?;
    thread::sleep(Duration::from_millis(100));
    port.clear(serialport::ClearBuffer::Input)?;
    Ok(())
}

const BOOT: &str = "bootloader_response";

fn signature(
    report: &mut Report,
    bytes: [u8; 3],
    source: &'static str,
) -> Result<Option<&'static str>> {
    ensure!(
        bytes != [0; 3] && bytes != [0xff; 3],
        "Invalid AVR signature"
    );
    report.add("signature", source, hex(&bytes));
    let controller = controller_for_signature(bytes);
    if let Some(controller) = controller {
        report.check_controller(controller);
        report.add("controller", source, controller);
    }
    Ok(controller)
}

fn caterina_read<const N: usize>(
    port: &mut (impl Read + Write + ?Sized),
    command: u8,
) -> Result<[u8; N]> {
    port.write_all(&[command])?;
    let mut response = [0; N];
    port.read_exact(&mut response)?;
    Ok(response)
}

fn caterina_info(
    port: &mut (impl Read + Write + ?Sized),
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    let [third, second, first] = caterina_read(port, b's')?;
    signature(report, [first, second, third], "bootloader_signature")?;
    job.check()?;
    report.read(
        "bootloader_version",
        BOOT,
        caterina_read(port, b'V').and_then(|[major, minor]| {
            ensure!(
                major.is_ascii_digit() && minor.is_ascii_digit(),
                "Invalid AVR109 version reply"
            );
            Ok(format!("{}.{}", char::from(major), char::from(minor)))
        }),
    );
    for (key, code) in [
        ("low_fuse", b'F'),
        ("high_fuse", b'N'),
        ("extended_fuse", b'Q'),
        ("lock_bits", b'r'),
    ] {
        job.check()?;
        report.read(
            key,
            BOOT,
            caterina_read(port, code).and_then(|[value]| {
                ensure!(
                    value != b'?',
                    "AVR109 bootloader did not support the read command"
                );
                Ok(hex(&[value]))
            }),
        );
    }
    report.missing(
        "factory_calibration",
        "AVR109 does not expose factory calibration on this bootloader",
    );
    report.missing(
        "serial_number",
        "AVR109 does not expose a factory serial number",
    );
    Ok(())
}

fn stk500v1_read<const N: usize>(
    port: &mut (impl Read + Write + ?Sized),
    command: &[u8],
) -> Result<[u8; N]> {
    port.write_all(command)?;
    port.write_all(&[0x20])?;
    let mut status = [0];
    port.read_exact(&mut status)?;
    ensure!(
        status[0] == 0x14,
        "STK500v1 did not acknowledge the command"
    );
    let mut response = [0; N];
    port.read_exact(&mut response)?;
    port.read_exact(&mut status)?;
    ensure!(status[0] == 0x10, "STK500v1 did not complete the command");
    Ok(response)
}

fn stk500v1_info(
    port: &mut (impl Read + Write + ?Sized),
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    stk500v1_read::<0>(port, &[0x30])?; // GET_SYNC
    job.check()?;
    signature(
        report,
        stk500v1_read(port, &[0x75])?,
        "bootloader_signature",
    )?;
    job.check()?;
    let version = (|| {
        let [major] = stk500v1_read(port, &[0x41, 0x81])?;
        let [minor] = stk500v1_read(port, &[0x41, 0x82])?;
        Ok(format!("{major}.{minor}"))
    })();
    report.read("bootloader_version", BOOT, version);
    for key in [
        "low_fuse",
        "high_fuse",
        "extended_fuse",
        "lock_bits",
        "factory_calibration",
        "serial_number",
    ] {
        report.missing(key, "Serial STK500v1 bootloaders can emulate this query. Use a hardware programmer for a verified reading");
    }
    Ok(())
}

fn stk500v2_read(
    port: &mut (impl Read + Write + ?Sized),
    sequence: &mut u8,
    command: &[u8],
) -> Result<Vec<u8>> {
    let [high, low] = (command.len() as u16).to_be_bytes();
    let mut frame = vec![0x1b, *sequence, high, low, 0x0e];
    frame.extend_from_slice(command);
    frame.push(frame.iter().fold(0, |checksum, &byte| checksum ^ byte));
    port.write_all(&frame)?;
    let mut header = [0; 5];
    port.read_exact(&mut header)?;
    let size = usize::from(u16::from_be_bytes([header[2], header[3]]));
    ensure!(
        header[0] == 0x1b
            && header[1] == *sequence
            && header[4] == 0x0e
            && (2..=64).contains(&size),
        "Invalid STK500v2 reply header"
    );
    *sequence = sequence.wrapping_add(1);
    let mut reply = vec![0; size + 1];
    port.read_exact(&mut reply)?;
    ensure!(
        header
            .iter()
            .chain(&reply)
            .fold(0, |checksum, &byte| checksum ^ byte)
            == 0,
        "Invalid STK500v2 reply checksum"
    );
    ensure!(
        reply[0] == command[0] && reply[1] == 0,
        "STK500v2 rejected read command 0x{:02x}",
        command[0]
    );
    reply.pop();
    Ok(reply)
}

fn stk500v2_byte(
    port: &mut (impl Read + Write + ?Sized),
    sequence: &mut u8,
    command: &[u8],
) -> Result<u8> {
    let reply = stk500v2_read(port, sequence, command)?;
    match reply.as_slice() {
        [_, 0, value] | [_, 0, value, 0] => Ok(*value),
        _ => bail!("Invalid STK500v2 data response"),
    }
}

fn stk500v2_info(
    port: &mut (impl Read + Write + ?Sized),
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    let mut sequence = 1;
    stk500v2_read(port, &mut sequence, &[0x01])?; // SIGN_ON
    let mut bytes = [0; 3];
    for (index, byte) in bytes.iter_mut().enumerate() {
        job.check()?;
        *byte = stk500v2_byte(port, &mut sequence, &[0x1b, 4, 0x30, 0, index as u8, 0])?;
    }
    signature(report, bytes, "bootloader_signature")?;
    job.check()?;
    let version = (|| {
        let major = stk500v2_byte(port, &mut sequence, &[0x03, 0x91])?;
        let minor = stk500v2_byte(port, &mut sequence, &[0x03, 0x92])?;
        Ok(format!("{major}.{minor}"))
    })();
    report.read("bootloader_version", BOOT, version);
    for (key, command) in [
        ("low_fuse", [0x18, 4, 0x50, 0, 0, 0]),
        ("high_fuse", [0x18, 4, 0x58, 0x08, 0, 0]),
        ("extended_fuse", [0x18, 4, 0x50, 0x08, 0, 0]),
        ("lock_bits", [0x1a, 4, 0x58, 0, 0, 0]),
        ("factory_calibration", [0x1c, 4, 0x38, 0, 0, 0]),
    ] {
        job.check()?;
        report.read(
            key,
            BOOT,
            stk500v2_byte(port, &mut sequence, &command).map(|value| hex(&[value])),
        );
    }
    report.missing(
        "serial_number",
        "The serial STK500v2 bootloader does not expose a factory serial number",
    );
    Ok(())
}

fn info_fields(helper: &Helper, part: &str) -> Result<Vec<(&'static str, &'static str, usize)>> {
    let output = helper
        .command()
        .args(["-p", &format!("{part}/S")])
        .output()?;
    ensure!(
        output.status.success(),
        "The AVRDUDE catalog could not resolve {part}"
    );
    let catalog = [output.stdout, output.stderr].concat();
    let mut fields = Vec::new();
    let mut memory = None;
    for line in String::from_utf8_lossy(&catalog).lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("memory ") {
            memory = name.split('"').nth(1).and_then(|name| {
                [
                    ("fuses", "fuses"),
                    ("low_fuse", "lfuse"),
                    ("high_fuse", "hfuse"),
                    ("extended_fuse", "efuse"),
                    ("lock_bits", "lock"),
                    ("serial_number", "sernum"),
                    ("factory_calibration", "calibration"),
                    ("oscillator_calibration_16mhz", "osccal16"),
                    ("oscillator_calibration_20mhz", "osccal20"),
                    ("temperature_calibration", "tempsense"),
                ]
                .into_iter()
                .find(|&(_, mem)| mem == name)
            });
        } else if let Some((key, value)) = line.split_once('=')
            && key.trim() == "size"
            && let Some((field, name)) = memory.take()
        {
            let value = value.split(';').next().unwrap_or_default().trim();
            let size = match value.strip_prefix("0x") {
                Some(hex) => usize::from_str_radix(hex, 16)?,
                None => value.parse()?,
            };
            fields.push((field, name, size));
        }
    }
    Ok(fields)
}

fn programmer_info(
    board: &crate::boards::Board,
    port: &std::path::Path,
    programmer: &str,
    helper: &Helper,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    const SOURCE: &str = "avr_programmer_read";
    let fields = info_fields(helper, &board.mcu)?;
    if !fields.iter().any(|&(key, _, _)| key == "serial_number") {
        report.missing(
            "serial_number",
            "AVRDUDE does not list a factory serial memory for this part",
        );
    }
    let baud = (programmer == "nanoevery").then(|| board.baud[0]);
    let mut command = helper.command();
    select_part(&mut command, &board.mcu, programmer, port, baud);
    command.args(["-n", "-D", "-v", "-F", "-U", "signature:r:signature.bin:r"]);
    // The Nano Every bridge leaves programming mode when AVRDUDE disconnects.
    // Keep all reads in one session and report profile-specific data only after
    // checking the observed signature. -n and -D keep the entire session read-only.
    for &(_, memory, _) in &fields {
        command.args(["-U", &format!("{memory}:r:{memory}.bin:r")]);
    }
    let detail = run_read(&mut command, job);
    job.check()?;
    let bytes: [u8; 3] = fs::read(helper.directory.path().join("signature.bin"))
        .with_context(|| match &detail {
            Ok(detail) => format!("Could not read the AVR signature. {detail}"),
            Err(error) => format!("Could not read the AVR signature: {error:#}"),
        })?
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid AVR signature length"))?;
    let detected = signature(report, bytes, SOURCE)?;
    let version = detail
        .as_ref()
        .ok()
        .and_then(|detail| programmer_version(detail));
    report.read(
        "programmer_protocol_version",
        "programmer_response",
        version.context("The programmer did not report a protocol or firmware version"),
    );
    if detected != Some(board.mcu.as_str()) {
        for &(key, _, _) in &fields {
            report.missing(
                key,
                "The observed signature did not match the selected AVR profile",
            );
        }
        return Ok(());
    }
    for &(key, memory, size) in &fields {
        let reading = fs::read(helper.directory.path().join(format!("{memory}.bin")))
            .map_err(|error| match &detail {
                Ok(_) => anyhow::Error::new(error)
                    .context(format!("The programmer did not expose AVR memory {memory}")),
                Err(error) => anyhow::anyhow!("Could not read {memory}: {error:#}"),
            })
            .and_then(|bytes| {
                ensure!(bytes.len() == size, "Short AVRDUDE read of {memory}");
                Ok(hex(&bytes))
            });
        report.read(key, SOURCE, reading);
    }
    Ok(())
}

fn programmer_version(detail: &str) -> Option<&str> {
    detail.lines().find_map(|line| {
        let (label, version) = line.split_once(':')?;
        let label = label.trim().to_ascii_lowercase();
        (label.ends_with("communications protocol version")
            || label == "fw version"
            || label == "fw version controller"
            || label == "main mcu fw version")
            .then_some(version.trim())
            .filter(|version| {
                !version.is_empty()
                    && version
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || byte == b'.')
            })
    })
}

fn run_read(command: &mut Command, job: &Job<'_>) -> Result<String> {
    let mut session = Session::start(command)?;
    session.close_input();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        job.check()?;
        if let Some(status) = session.child.try_wait()? {
            let detail = session.output()?;
            ensure!(
                status.success(),
                "AVRDUDE information read failed: {detail}"
            );
            return Ok(detail);
        }
        if Instant::now() >= deadline {
            session.terminate()?;
            bail!("AVRDUDE information read timed out: {}", session.output()?);
        }
        job.wait()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Serial {
        replies: std::io::Cursor<Vec<u8>>,
        requests: Vec<u8>,
    }

    impl Read for Serial {
        fn read(&mut self, data: &mut [u8]) -> std::io::Result<usize> {
            self.replies.read(data)
        }
    }

    impl Write for Serial {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.requests.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn programmer_port_requires_a_qualified_usb_selector() {
        assert!(validate_programmer_port("usbasp", "USB").is_err());
        assert!(validate_programmer_port("usbtiny", "usb:serial").is_err());
        assert!(validate_programmer_port("usbasp", "usb:001:104").is_ok());
        assert!(validate_programmer_port("serialupdi", "COM4").is_ok());
    }

    #[test]
    fn programmer_version_accepts_the_nano_every_firmware_label() {
        assert_eq!(
            programmer_version(
                "Main MCU HW version   : 1\nMain MCU FW version   : 1.07\nSec. MCU FW version   : 6.07"
            ),
            Some("1.07")
        );
        assert_eq!(
            programmer_version("FW Version Controller : 2.10"),
            Some("2.10")
        );
        assert_eq!(
            programmer_version("Communications protocol version: 1"),
            Some("1")
        );
        assert_eq!(programmer_version("FW version: unavailable"), None);
    }

    #[test]
    #[cfg(fff_avrdude)]
    fn programmer_info_reads_modern_and_classic_avr_memories() -> Result<()> {
        for (profile, expected_signature, fields) in [
            (
                "arduino-nano-every",
                "1e9651",
                &[
                    "fuses",
                    "lock_bits",
                    "serial_number",
                    "oscillator_calibration_16mhz",
                    "oscillator_calibration_20mhz",
                    "temperature_calibration",
                ][..],
            ),
            (
                "avr128da48",
                "1e9708",
                &[
                    "fuses",
                    "lock_bits",
                    "serial_number",
                    "temperature_calibration",
                ][..],
            ),
            (
                "arduino-uno-r3",
                "1e950f",
                &[
                    "low_fuse",
                    "high_fuse",
                    "extended_fuse",
                    "lock_bits",
                    "factory_calibration",
                ][..],
            ),
        ] {
            let board = crate::boards::get(profile)?;
            let helper = Helper::open()?;
            let job = Job {
                cancel: &crate::flash::Cancel::default(),
                progress: &mut |_| {},
                changed: false,
                stage: None,
                prepared: Default::default(),
                evidence: Default::default(),
            };
            let mut report = Report::new(&Device::default(), board.protocol, Some(board));
            programmer_info(
                board,
                std::path::Path::new("unused"),
                "dryrun",
                &helper,
                &job,
                &mut report,
            )?;
            let data = serde_json::to_value(report)?;
            assert_eq!(data["readings"]["signature"]["value"], expected_signature);
            for field in fields {
                assert_eq!(data["readings"][field]["status"], "read", "{data}");
            }
        }
        Ok(())
    }

    #[test]
    #[cfg(fff_avrdude)]
    fn failed_information_read_keeps_avrdude_diagnostics() -> Result<()> {
        let helper = Helper::open()?;
        let job = Job {
            cancel: &crate::flash::Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut command = helper.command();
        command.args([
            "-c",
            "dryrun",
            "-p",
            "atmega4809",
            "-U",
            "missing_memory:r:unused.bin:r",
        ]);
        let error = run_read(&mut command, &job).unwrap_err().to_string();
        assert!(error.contains("AVRDUDE information read failed"), "{error}");
        assert!(error.contains("missing_memory"), "{error}");
        Ok(())
    }

    #[test]
    fn caterina_info_reads_without_sending_the_exit_command() -> Result<()> {
        let mut serial = Serial {
            replies: std::io::Cursor::new(vec![
                0x87, 0x95, 0x1e, b'1', b'0', 0xff, 0xd8, 0xcb, 0x2f,
            ]),
            requests: Vec::new(),
        };
        let job = Job {
            cancel: &crate::flash::Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut report = Report::new(&Device::default(), Protocol::Avr109, None);
        caterina_info(&mut serial, &job, &mut report)?;
        assert_eq!(serial.requests, b"sVFNQr");
        let data = serde_json::to_value(report)?;
        assert_eq!(data["readings"]["signature"]["value"], "1e9587");
        assert_eq!(
            data["readings"]["signature"]["source"],
            "bootloader_signature"
        );
        assert_eq!(data["readings"]["bootloader_version"]["value"], "1.0");
        assert_eq!(data["readings"]["lock_bits"]["value"], "2f");
        Ok(())
    }

    #[test]
    fn stk500v2_info_validates_the_checksum_and_sends_read_only_commands() -> Result<()> {
        let mut replies = Vec::new();
        for (index, payload) in [
            vec![1, 0],
            vec![0x1b, 0, 0x1e, 0],
            vec![0x1b, 0, 0x98, 0],
            vec![0x1b, 0, 1, 0],
            vec![3, 0, 2],
            vec![3, 0, 10],
            vec![0x18, 0, 0xff, 0],
            vec![0x18, 0, 0xd8, 0],
            vec![0x18, 0, 0xfd, 0],
            vec![0x1a, 0, 0x0f, 0],
            vec![0x1c, 0xc0],
        ]
        .into_iter()
        .enumerate()
        {
            let start = replies.len();
            replies.extend([0x1b, index as u8 + 1, 0, payload.len() as u8, 0x0e]);
            replies.extend(payload);
            replies.push(
                replies[start..]
                    .iter()
                    .fold(0, |checksum, &byte| checksum ^ byte),
            );
        }
        let mut serial = Serial {
            replies: std::io::Cursor::new(replies),
            requests: Vec::new(),
        };
        let job = Job {
            cancel: &crate::flash::Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Default::default(),
        };
        let mut report = Report::new(&Device::default(), Protocol::Stk500v2, None);
        stk500v2_info(&mut serial, &job, &mut report)?;
        let mut requests = serial.requests.as_slice();
        let mut commands = Vec::new();
        while !requests.is_empty() {
            commands.push(requests[5]);
            requests = &requests[6 + usize::from(requests[3])..];
        }
        assert_eq!(
            commands,
            [1, 0x1b, 0x1b, 0x1b, 3, 3, 0x18, 0x18, 0x18, 0x1a, 0x1c]
        );
        let data = serde_json::to_value(report)?;
        assert_eq!(data["readings"]["signature"]["value"], "1e9801");
        assert_eq!(
            data["readings"]["factory_calibration"]["status"],
            "unavailable"
        );
        Ok(())
    }
}
