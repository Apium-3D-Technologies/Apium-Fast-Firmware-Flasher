use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use super::{Erase, Job, Prepared, Stage, Verification};
use crate::{boards::Protocol, devices::Device, firmware};

mod info;
pub(super) use info::mcu_info;

#[cfg(fff_avrdude)]
const EMBEDDED: Option<(&[u8], &[u8])> = Some((
    include_bytes!(concat!(env!("OUT_DIR"), "/avrdude.bin")),
    include_bytes!(concat!(env!("OUT_DIR"), "/avrdude.conf")),
));
#[cfg(not(fff_avrdude))]
const EMBEDDED: Option<(&[u8], &[u8])> = None;

struct Helper {
    directory: tempfile::TempDir,
    executable: PathBuf,
    config: PathBuf,
}

impl Helper {
    fn open() -> Result<Self> {
        let Some((executable_bytes, config_bytes)) = EMBEDDED else {
            bail!(
                "This development build has no AVRDUDE payload. Run `task setup` followed by `task build`."
            );
        };
        let directory = tempfile::Builder::new().prefix("fff-avr-").tempdir()?;
        let executable = directory.path().join(if cfg!(windows) {
            "avrdude.exe"
        } else {
            "avrdude"
        });
        let config = directory.path().join("avrdude.conf");
        fs::write(&executable, executable_bytes)?;
        fs::write(&config, config_bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            directory,
            executable,
            config,
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        // Keep terminal interrupts with fff so it can finish an in-flight write.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP);
        }
        command
            .current_dir(self.directory.path())
            .arg("-C")
            .arg(&self.config)
            .arg("-N")
            .stdin(Stdio::null());
        command
    }
}

pub(super) fn smoke_test() -> Result<()> {
    let helper = Helper::open()?;
    let output = helper
        .command()
        .arg("-p?")
        .output()
        .context("Could not launch programming helper")?;
    let combined = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&combined).to_ascii_lowercase();
    ensure!(
        ["atmega168", "atmega328p", "atmega4809"]
            .iter()
            .all(|part| text.contains(part)),
        "Embedded AVRDUDE did not load the expected configuration."
    );
    let catalog = programmers()?;
    ensure!(
        catalog.len() > 30
            && catalog.iter().any(|p| p.id == "usbasp")
            && catalog.iter().any(|p| p.id == "atmelice_isp"),
        "Embedded AVRDUDE programmer catalog is incomplete"
    );
    simulator_smoke_test()?;
    Ok(())
}

pub(super) fn reset_caterina(board: &crate::boards::Board, target: &Device) -> Result<()> {
    let helper = Helper::open()?;
    let cancel = super::Cancel::default();
    let mut progress = |_| {};
    let mut job = Job {
        cancel: &cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: super::Evidence::default(),
    };
    let boot = super::recovery::caterina(board, None, target, &mut job)?;
    let mut command = helper.command();
    command
        .args([
            "-c",
            "avr109",
            "-p",
            &board.mcu,
            "-b",
            &board.baud[0].to_string(),
            "-P",
        ])
        .arg(boot.serial_path()?)
        .args(["-n", "-D", "-U", "signature:r:identity.bin:r"]);
    // Closing a successful AVR109 session sends Exit Bootloader, starting the sketch.
    let mut session = Session::start(&mut command)?;
    session.close_input();
    ensure!(
        session.finish(Duration::from_secs(30), &mut job)?,
        "Could not leave Caterina bootloader. {}",
        session.output()?
    );
    Ok(())
}

// External programmers define their own link speed in avrdude.conf.
fn connection_rates(
    board: &crate::boards::Board,
    protocol: Protocol,
    requested: Option<u32>,
) -> Vec<Option<u32>> {
    match (requested, protocol) {
        (Some(baud), _) => vec![Some(baud)],
        (None, Protocol::AvrProgrammer) => vec![None],
        (None, _) => board.baud.iter().copied().map(Some).collect(),
    }
}

fn select_part(
    command: &mut Command,
    mcu: &str,
    programmer: &str,
    port: &std::path::Path,
    baud: Option<u32>,
) {
    command.args(["-c", programmer, "-p", mcu, "-P"]).arg(port);
    if let Some(baud) = baud {
        command.arg("-b").arg(baud.to_string());
    }
}

pub(super) fn inspect(
    board: &crate::boards::Board,
    target: &Device,
    protocol: Protocol,
    programmer: Option<&str>,
    requested_baud: Option<u32>,
    job: &mut Job<'_>,
) -> Result<[u8; 3]> {
    let helper = Helper::open()?;
    let programmer = match protocol {
        Protocol::Avr109 => "avr109",
        Protocol::Stk500v1 => "arduino",
        Protocol::Stk500v2 => "wiring",
        Protocol::Jtag2Updi => "nanoevery",
        Protocol::AvrProgrammer => {
            let id =
                programmer.context("Specify --programmer for the AVR programmer connection")?;
            ensure!(
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
                "Invalid AVRDUDE programmer ID"
            );
            id
        }
        _ => bail!(
            "Select an AVR bootloader profile or identify the chip with an ISP/UPDI programmer"
        ),
    };
    let selected = if protocol == Protocol::Avr109 {
        super::recovery::caterina(board, None, target, job)?
    } else {
        if protocol == Protocol::Jtag2Updi {
            super::touch_1200_cancellable(target.serial_path()?, job)?;
        }
        target.clone()
    };
    let identity = helper.directory.path().join("identity.bin");
    let mut diagnostic = String::new();
    for baud in connection_rates(board, protocol, requested_baud) {
        job.check()?;
        let mut command = helper.command();
        select_part(
            &mut command,
            &board.mcu,
            programmer,
            selected.serial_path()?,
            baud,
        );
        command
            // The only operation is a signature read, including for mismatched profiles.
            .args(["-n", "-F", "-D", "-U", "signature:r:identity.bin:r"]);
        let mut session = Session::start(&mut command)?;
        session.close_input();
        if session.finish(Duration::from_secs(8), job)? {
            let data = fs::read(&identity)?;
            return data
                .try_into()
                .map_err(|_| anyhow::anyhow!("Incomplete AVR signature"));
        }
        diagnostic = session.output()?;
        if diagnostic
            .to_ascii_lowercase()
            .contains("expected signature")
        {
            break;
        }
    }
    Err(super::recovery::AvrFailure(format!(
        "Could not read the AVR signature. {}\n{diagnostic}",
        board.instructions
    ))
    .into())
}

/// An ISP session asserts RESET on entry and releases it on normal exit.
pub(super) fn release_reset(board: &crate::boards::Board, target: &Device) -> Result<()> {
    let programmer = target.programmer().context("Select an ISP programmer")?;
    let port = target
        .serial_path()?
        .to_str()
        .context("Invalid programmer port")?;
    info::validate_programmer_port(programmer, port)?;
    let helper = Helper::open()?;
    let mut cmd = helper.command();
    cmd.args([
        "-c",
        programmer,
        "-p",
        &board.mcu,
        "-P",
        port,
        "-D",
        "-n",
        "-U",
        "signature:r:chip.bin:r",
    ]);
    let mut job = Job {
        cancel: &super::Cancel::default(),
        progress: &mut |_| {},
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Default::default(),
    };
    helper_output(&mut cmd, &mut job, true)?;
    let chip = fs::read(helper.directory.path().join("chip.bin"))?;
    ensure!(
        board.controller().avr_signature.as_deref() == Some(&crate::checksum::hex(&chip)),
        "AVR signature mismatch"
    );
    Ok(())
}

fn observed_signature(log: &str) -> Option<[u8; 3]> {
    let line = log
        .lines()
        .find_map(|line| line.trim().strip_prefix("Device signature = "))?;
    let mut bytes = line.split_whitespace();
    let mut signature = [0; 3];
    for slot in &mut signature {
        let byte = bytes.next()?;
        if byte.len() != 2 {
            return None;
        }
        *slot = u8::from_str_radix(byte, 16).ok()?;
    }
    Some(signature)
}

/// AVRDUDE needs a part to open a programmer. A read-only session prints the actual
/// signature even on mismatch. The seed part never authorizes a write.
pub(super) fn external_signature(
    target: &Device,
    programmer: &str,
    job: &mut Job<'_>,
) -> Result<[u8; 3]> {
    ensure!(
        !programmer.is_empty()
            && programmer
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            && !programmer.to_ascii_lowercase().starts_with("dryrun"),
        "Select a physical AVRDUDE programmer"
    );
    info::validate_programmer_port(
        programmer,
        target
            .serial_path()?
            .to_str()
            .context("Unsupported programmer port")?,
    )?;
    let helper = Helper::open()?;
    let catalog = helper.command().args(["-c", programmer, "-p?"]).output()?;
    let parts = String::from_utf8_lossy(&[catalog.stdout, catalog.stderr].concat()).into_owned();
    let mut names = parts
        .lines()
        .filter_map(|line| line.split_once(" = ")?.1.split_whitespace().next());
    let seed = ["ATmega328P", "ATmega4809", "ATmega32U4"]
        .into_iter()
        .find(|name| names.clone().any(|part| part.eq_ignore_ascii_case(name)))
        .or_else(|| names.find(|part| crate::controllers::get(&part.to_ascii_lowercase()).is_ok()))
        .context(
            "No compatible AVR signature probe for this programmer; select the board explicitly",
        )?;
    let mut cmd = helper.command();
    cmd.args(["-c", programmer, "-p", seed, "-n", "-D", "-v", "-P"])
        .arg(target.serial_path()?);
    job.check()?;
    let mut session = Session::start(&mut cmd)?;
    session.close_input();
    let success = session.finish_transfer(Duration::from_secs(12), job, Transfer::Read)?;
    let output = session.output()?;
    ensure!(
        success || output.to_lowercase().contains("expected signature"),
        "AVR programmer identification failed: {output}"
    );
    observed_signature(&output)
        .context("AVRDUDE did not return a silicon signature; select the board explicitly")
}

pub(super) fn controller_for_signature(signature: [u8; 3]) -> Option<&'static str> {
    let signature = format!(
        "{:02x}{:02x}{:02x}",
        signature[0], signature[1], signature[2]
    );
    let mut matches = crate::controllers::all()
        .iter()
        .filter(|c| c.avr_signature.as_deref() == Some(&signature));
    let controller = matches.next()?;
    matches.next().is_none().then_some(controller.id.as_str())
}

pub(super) fn extract(
    board: &crate::boards::Board,
    target: &Device,
    protocol: Protocol,
    programmer: Option<&str>,
    requested_baud: Option<u32>,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    let helper = Helper::open()?;
    let programmer = match protocol {
        Protocol::Avr109 => "avr109",
        Protocol::Stk500v1 => "arduino",
        Protocol::Stk500v2 => "wiring",
        Protocol::Jtag2Updi => "nanoevery",
        Protocol::AvrProgrammer => programmer.context("Select an AVRDUDE programmer")?,
        _ => bail!("This connection is not an AVR programming transport"),
    };
    if protocol == Protocol::AvrProgrammer {
        info::validate_programmer_port(
            programmer,
            target
                .serial_path()?
                .to_str()
                .context("Unsupported programmer port")?,
        )?;
    }
    let target = if protocol == Protocol::Avr109 {
        super::recovery::caterina(board, None, target, job)?
    } else {
        target.clone()
    };
    let mut diagnostic = String::new();
    let path = helper.directory.path().join("firmware.bin");
    for baud in connection_rates(board, protocol, requested_baud) {
        job.check()?;
        if path.exists() {
            fs::remove_file(&path)?;
        }
        let mut command = helper.command();
        select_part(
            &mut command,
            &board.mcu,
            programmer,
            target.serial_path()?,
            baud,
        );
        command.args(["-q", "-n", "-D", "-A", "-U", "flash:r:firmware.bin:r"]);
        if protocol == Protocol::Jtag2Updi {
            super::touch_1200_cancellable(target.serial_path()?, job)?;
        }
        job.emit(Stage::Reading, "Reading AVR flash", None);
        let mut session = Session::start(&mut command)?;
        session.close_input();
        if session.finish_transfer(Duration::from_secs(120), job, Transfer::Read)? {
            let controller = board.controller();
            let start = (board.flash_start - controller.flash_start) as usize;
            let end = (board.flash_end - controller.flash_start) as usize;
            let mut bytes = fs::read(&path)?;
            ensure!(
                bytes.len() >= end,
                "AVR read did not cover the selected firmware range"
            );
            bytes.truncate(end);
            if start != 0 {
                bytes.drain(..start);
            }
            job.evidence.transfer = Some(super::TransferInfo {
                mode: if requested_baud.is_some() {
                    "fixed"
                } else if baud.is_none() {
                    "programmer"
                } else {
                    "profile"
                },
                requested_baud,
                selected_baud: baud,
            });
            return Ok(bytes);
        }
        diagnostic = session.output()?;
        if diagnostic
            .to_ascii_lowercase()
            .contains("expected signature")
        {
            break;
        }
    }
    Err(super::recovery::AvrFailure(format!(
        "Could not read AVR firmware. {}\n{diagnostic}",
        board.instructions
    ))
    .into())
}

fn simulator_smoke_test() -> Result<()> {
    use crate::{
        boards,
        firmware::{Segment, Source},
        flash::{Cancel, Evidence, Settings},
    };
    for (board_id, generic_id) in [
        ("arduino-nano-atmega168", "atmega168"),
        ("arduino-uno-r3", "atmega328p"),
        ("arduino-mega-2560", "atmega2560"),
        ("arduino-nano-every", "atmega4809"),
        ("arduino-leonardo", "atmega32u4"),
    ] {
        for (erase, erase_only, inactive) in [
            (Erase::Page, false, false),
            (Erase::Chip, false, false),
            (Erase::Chip, true, false),
            (Erase::Page, true, false),
            (Erase::Page, true, true),
        ] {
            if (erase_only && erase == Erase::Page && board_id == "arduino-nano-every")
                || (inactive && board_id != "arduino-uno-r3")
            {
                continue;
            }
            let helper = Helper::open()?;
            let board = boards::get(if erase == Erase::Chip {
                generic_id
            } else {
                board_id
            })?;
            let page_size = board.controller().erase_size.expect("AVR page size") as usize;
            let mut image = vec![Segment {
                address: 32,
                data: vec![0x42; 4],
            }];
            if board.mcu == "atmega2560" {
                image.push(Segment {
                    address: 0x20020,
                    data: vec![0x24; 4],
                });
            }
            let input = helper.directory.path().join("input.hex");
            firmware::write_hex(File::create(&input)?, &image)?;
            let mut plan = Prepared::new(
                board,
                None,
                Settings {
                    erase,
                    confirmed_erase: erase == Erase::Chip,
                    programmer: (erase == Erase::Chip).then(|| "dryrun".into()),
                    ..Settings::default()
                },
                &Source::File {
                    path: input,
                    offset: None,
                },
            )?;
            if erase_only {
                plan.erase_only = Some(if erase == Erase::Chip {
                    super::EraseMode::Full
                } else {
                    super::EraseMode::Application
                });
                plan.settings.allow_inactive_firmware = inactive;
            }
            let mut command = helper.command();
            // Both programmers operate on in-memory targets.
            command.args([
                "-c",
                if board.mcu == "atmega4809" || erase == Erase::Chip {
                    "dryrun"
                } else {
                    "dryboot"
                },
                "-p",
                &board.mcu,
            ]);
            let seed = vec![Segment {
                address: 0,
                data: vec![0x55; page_size],
            }];
            firmware::write_hex(
                File::create(helper.directory.path().join("seed.hex"))?,
                &seed,
            )?;
            command.args(["-A", "-T", "restore flash seed.hex:i"]);
            session_arguments(&mut command, plan.protocol, erase, erase_only, false);
            let cancel = Cancel::default();
            let mut progress = |_| {};
            let mut job = Job {
                cancel: &cancel,
                progress: &mut progress,
                changed: false,
                stage: None,
                prepared: Default::default(),
                evidence: Evidence::default(),
            };
            let mut session = Session::start(&mut command)?;
            ensure!(
                session.wait_for_file(
                    &helper.directory.path().join("ready.bin"),
                    3,
                    Duration::from_secs(10),
                    &job
                )?,
                "AVR simulator did not reach the read/write barrier: {}",
                session.output()?
            );
            let segments = if erase_only && erase == Erase::Page {
                vec![application_erase_image(&plan)?]
            } else if erase == Erase::Page {
                preserved_pages(
                    &plan,
                    &fs::read(helper.directory.path().join("preserve.bin"))?,
                )?
            } else {
                image
            };
            ensure!(
                erase_only || erase != Erase::Page || segments[0].data[31] == 0x55,
                "AVR simulator preservation failed"
            );
            firmware::write_hex(
                File::create(helper.directory.path().join("firmware.hex"))?,
                &segments,
            )?;
            session.begin_transfer()?;
            fs::write(helper.directory.path().join(WRITE_APPROVAL), b"")?;
            session.close_input();
            ensure!(
                session.finish(Duration::from_secs(10), &mut job)?,
                "AVR simulator write/verify failed for {board_id}: {}",
                session.output()?
            );
            if erase_only {
                let blank = fs::read(helper.directory.path().join("blank.bin"))?;
                ensure!(
                    blank.len() == board.controller().flash_size as usize,
                    "Incomplete simulated blank readback"
                );
                if erase == Erase::Page {
                    let original = fs::read(helper.directory.path().join("preserve.bin"))?;
                    let end = board.flash_end as usize;
                    ensure!(
                        blank[..end] == segments[0].data,
                        "Incomplete simulated application erase"
                    );
                    ensure!(
                        blank[end..] == original[end..],
                        "Simulated erase touched the bootloader"
                    );
                } else {
                    super::erase::verify_blank(0, &blank)?;
                }
            }
        }
    }
    // A cancelled preparation must kill the child before EOF can release queued work.
    let helper = Helper::open()?;
    let queued_output = helper.directory.path().join("released.bin");
    let marker = b"queued read has not run";
    // AVRDUDE probes output paths before opening the device. On Windows its
    // create/unlink probe can leave a file behind, so test for a real write.
    fs::write(&queued_output, marker)?;
    let mut command = helper.command();
    command.args([
        "-c",
        "dryrun",
        "-p",
        "atmega328p",
        "-D",
        "-U",
        "signature:r:ready.bin:r",
        "-t",
        "-U",
        "signature:r:released.bin:r",
    ]);
    let cancel = Cancel::default();
    let mut progress = |_| {};
    let job = Job {
        cancel: &cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    let mut session = Session::start(&mut command)?;
    ensure!(
        session.wait_for_file(
            &helper.directory.path().join("ready.bin"),
            3,
            Duration::from_secs(10),
            &job
        )?,
        "AVR cancellation simulator did not reach its barrier"
    );
    cancel.request();
    ensure!(job.check().is_err(), "Cancellation was ignored");
    drop(session);
    ensure!(
        fs::read(&queued_output)? == marker,
        "Cancelled AVR session overwrote the queued read marker"
    );
    Ok(())
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let helper = Helper::open()?;
    let port = target.serial_path()?;
    let programmer = match plan.protocol {
        Protocol::Avr109 => "avr109",
        Protocol::AvrProgrammer => plan
            .settings
            .programmer
            .as_deref()
            .expect("validated programmer"),
        Protocol::Stk500v1 => "arduino",
        Protocol::Stk500v2 => "wiring",
        Protocol::Jtag2Updi => "nanoevery",
        _ => unreachable!("AVRDUDE transport"),
    };
    if plan.protocol == Protocol::AvrProgrammer {
        info::validate_programmer_port(
            programmer,
            port.to_str().context("Unsupported programmer port")?,
        )?;
        ensure!(
            programmers()?.iter().any(|p| p.id == programmer),
            "Programmer {programmer} is unavailable in this platform bundle"
        );
    }
    let bauds = connection_rates(plan.board, plan.protocol, plan.settings.baud);
    let deadline = plan.settings.wait.map(|duration| Instant::now() + duration);
    loop {
        let mut last_error = String::new();
        for &baud in &bauds {
            job.check()?;
            for name in [
                "identity.bin",
                "ready.bin",
                "preserve.bin",
                "firmware.hex",
                "blank.bin",
                WRITE_APPROVAL,
            ] {
                let path = helper.directory.path().join(name);
                if path.exists() {
                    fs::remove_file(path)?;
                }
            }
            let mut command = helper.command();
            select_part(&mut command, &plan.board.mcu, programmer, port, baud);
            if plan.protocol == Protocol::Jtag2Updi {
                super::touch_1200_cancellable(port, job)?;
            }
            session_arguments(
                &mut command,
                plan.protocol,
                plan.settings.erase,
                plan.erase_only.is_some(),
                job.evidence.recovery_attempts > 0,
            );
            job.emit(Stage::Connecting, "Connecting with AVRDUDE", None);
            let mut session = Session::start(&mut command)?;
            if !session.wait_for_file(
                &helper.directory.path().join("identity.bin"),
                3,
                Duration::from_secs(30),
                job,
            )? {
                last_error = session.output()?;
                let message = last_error.to_ascii_lowercase();
                if message.contains("signature")
                    && (message.contains("expected") || message.contains("invalid device"))
                {
                    return Err(anyhow::Error::new(crate::diagnostics::Remedy::new(
                        "chip_mismatch",
                        "Select the board profile matching the reported AVR signature.",
                    ))
                    .context(format!("AVR device signature check failed. {last_error}")));
                }
                continue;
            }
            job.evidence.transfer = Some(super::TransferInfo {
                mode: if plan.settings.baud.is_some() {
                    "fixed"
                } else if baud.is_none() {
                    "programmer"
                } else {
                    "profile"
                },
                requested_baud: plan.settings.baud,
                selected_baud: baud,
            });
            let signature = fs::read(helper.directory.path().join("identity.bin"))?;
            ensure!(signature.len() == 3, "Incomplete AVR signature");
            job.confirm_identity("avr-identity", &signature)?;
            job.evidence.chip_identity = Some(format!(
                "{} (AVR signature {:02x}{:02x}{:02x} verified)",
                plan.board.mcu, signature[0], signature[1], signature[2]
            ));
            job.emit(Stage::Connecting, "Checking AVR preparation", None);
            ensure!(
                session.wait_for_file(
                    &helper.directory.path().join("ready.bin"),
                    3,
                    Duration::from_secs(120),
                    job
                )?,
                super::recovery::AvrFailure(format!(
                    "AVR preservation read failed.\n{}",
                    session.output()?
                ))
            );
            let serial_erase = plan.erase_only.is_some() && super::erase::avr_serial(plan.protocol);
            let original = if serial_erase {
                if let Some(cached) = job.prepared("avr-original") {
                    Some(cached[0].data.clone())
                } else {
                    let bytes = fs::read(helper.directory.path().join("preserve.bin"))?;
                    ensure!(
                        bytes.len() == plan.board.controller().flash_size as usize,
                        "Incomplete AVR flash read before erase"
                    );
                    job.remember(
                        "avr-original",
                        &[firmware::Segment {
                            address: 0,
                            data: bytes.clone(),
                        }],
                    );
                    Some(bytes)
                }
            } else {
                None
            };
            let segments = if let Some(cached) = job.prepared("avr") {
                cached
            } else {
                let segments = if serial_erase {
                    vec![application_erase_image(plan)?]
                } else if plan.erase_only.is_some() {
                    Vec::new()
                } else if plan.settings.erase == Erase::Page {
                    let original = fs::read(helper.directory.path().join("preserve.bin"))?;
                    preserved_pages(plan, &original)?
                } else {
                    plan.firmware.segments.clone()
                };
                job.remember("avr", &segments);
                segments
            };
            let verified_bytes = segments
                .iter()
                .map(|segment| segment.data.len() as u64)
                .sum();
            if job.evidence.recovery_attempts > 0 {
                let actual = fs::read(helper.directory.path().join("preserve.bin"))?;
                if matches_desired(plan, &segments, &actual, original.as_deref())? {
                    // Do not release the write barrier. Close the interrupted
                    // programmer, then use a signature-only session for normal exit.
                    session.terminate()?;
                    drop(session);
                    ensure!(
                        inspect(
                            plan.board,
                            target,
                            plan.protocol,
                            plan.settings.programmer.as_deref(),
                            baud,
                            job
                        )?
                        .as_slice()
                            == signature.as_slice(),
                        crate::diagnostics::Remedy::new(
                            "chip_mismatch",
                            "AVR changed while recovering the programming session"
                        )
                    );
                    job.evidence.bytes_verified = if plan.erase_only.is_some() {
                        let range = plan.erase_range(None)?;
                        u64::from(range.end - range.start)
                    } else {
                        verified_bytes
                    };
                    job.evidence.verification_method = Some(
                        if plan.erase_only.is_some() {
                            if plan.settings.allow_inactive_firmware {
                                "inactive-image-readback"
                            } else {
                                "blank-readback"
                            }
                        } else {
                            "avrdude-recovery-readback"
                        }
                        .into(),
                    );
                    job.evidence.restart_requested = plan.protocol != Protocol::AvrProgrammer;
                    return Ok(Verification::Verified);
                }
            }
            let mut file = File::create(helper.directory.path().join("firmware.hex"))?;
            firmware::write_hex(&mut file, &segments)?;
            file.sync_all()?;
            drop(file);
            session.begin_transfer()?;
            job.mutate()?;
            job.emit(
                if plan.erase_only.is_some() {
                    Stage::Erasing
                } else {
                    Stage::Writing
                },
                if plan.erase_only.is_some() {
                    "Erasing and reading back AVR flash"
                } else {
                    "Uploading and verifying AVR flash"
                },
                None,
            );
            fs::write(helper.directory.path().join(WRITE_APPROVAL), b"")?;
            // EOF releases the terminal barrier. AVRDUDE then runs the remaining -T/-U
            // operations before closing the transport and leaving the bootloader once.
            session.close_input();
            ensure!(
                session.finish(Duration::from_secs(240), job)?,
                super::recovery::AvrFailure(format!("AVRDUDE failed. {}", session.output()?))
            );
            if plan.erase_only.is_some() {
                let blank = fs::read(helper.directory.path().join("blank.bin"))?;
                ensure!(
                    blank.len() == plan.board.controller().flash_size as usize,
                    "Incomplete AVR blank readback"
                );
                let range = plan.erase_range(None)?;
                let base = plan.board.controller().flash_start;
                let start = (range.start - base) as usize;
                let end = (range.end - base) as usize;
                if plan.settings.allow_inactive_firmware {
                    ensure!(
                        segments[0].data == blank[start..end],
                        "Deactivation firmware readback did not match"
                    );
                } else {
                    super::erase::verify_blank(range.start, &blank[start..end])?;
                }
                if let Some(original) = original {
                    ensure!(
                        blank[..start] == original[..start] && blank[end..] == original[end..],
                        "AVR data outside the application range changed"
                    );
                }
                job.evidence.bytes_verified = u64::from(range.end - range.start);
                job.evidence.verification_method = Some(
                    if plan.settings.allow_inactive_firmware {
                        "inactive-image-readback"
                    } else {
                        "blank-readback"
                    }
                    .into(),
                );
                return Ok(Verification::Verified);
            }
            job.evidence.verification_method = Some("avrdude-readback".into());
            job.evidence.bytes_verified = verified_bytes;
            job.evidence.restart_requested = plan.protocol != Protocol::AvrProgrammer;
            job.emit(
                Stage::Restarting,
                "AVRDUDE finished and released the target",
                Some(1.0),
            );
            return Ok(Verification::Verified);
        }
        if deadline.is_none_or(|end| Instant::now() >= end) {
            return Err(anyhow::Error::new(crate::diagnostics::Remedy::boot(
                &plan.board.instructions,
            ))
            .context(super::recovery::AvrFailure(format!(
                "Could not synchronize with AVRDUDE.\n{last_error}"
            ))));
        }
        job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
        job.wait()?;
    }
}

const WRITE_APPROVAL: &str = "write-approved.txt";

fn session_arguments(
    command: &mut Command,
    protocol: Protocol,
    erase: Erase,
    erase_only: bool,
    recovery_read: bool,
) {
    let serial_erase = erase_only && super::erase::avr_serial(protocol);
    command.arg("-A");
    if protocol != Protocol::Jtag2Updi || erase == Erase::Chip || erase_only {
        command.arg("-D");
    }

    command.args(["-U", "signature:r:identity.bin:r"]);
    if (erase == Erase::Page && !erase_only) || serial_erase || recovery_read {
        command.args(["-U", "flash:r:preserve.bin:r"]);
    }
    command.args(["-U", "signature:r:ready.bin:r", "-t"]);
    // An unexpected terminal exit must not release destructive operations.
    command.arg("-T").arg(format!("include {WRITE_APPROVAL}"));
    if serial_erase {
        command.args(["-U", "flash:w:firmware.hex:i"]);
    } else if erase == Erase::Chip || erase_only {
        command.args(["-T", "erase"]);
    }
    if erase_only {
        command.args(["-U", "flash:r:blank.bin:r"]);
    } else {
        command.args(["-U", "flash:w:firmware.hex:i"]);
    }
}

fn application_erase_image(plan: &Prepared) -> Result<firmware::Segment> {
    let range = plan.erase_range(None)?;
    let mut data = vec![0xff; (range.end - range.start) as usize];
    if plan.settings.allow_inactive_firmware {
        let image = super::erase::inactive_image(plan.board, plan.protocol)
            .expect("validated inactive image");
        ensure!(
            data.len() >= image.len(),
            "Deactivation image exceeds the application area"
        );
        data[..image.len()].copy_from_slice(image);
    }
    Ok(firmware::Segment {
        address: range.start,
        data,
    })
}

fn matches_desired(
    plan: &Prepared,
    segments: &[firmware::Segment],
    actual: &[u8],
    original: Option<&[u8]>,
) -> Result<bool> {
    let controller = plan.board.controller();
    ensure!(
        actual.len() == controller.flash_size as usize,
        "Incomplete recovery readback"
    );
    let mut expected = if plan.settings.erase == Erase::Chip {
        vec![0xff; actual.len()]
    } else {
        original.unwrap_or(actual).to_vec()
    };
    for segment in segments {
        let start = segment
            .address
            .checked_sub(controller.flash_start)
            .context("Invalid cached AVR address")? as usize;
        let end = start
            .checked_add(segment.data.len())
            .context("Cached AVR range overflow")?;
        ensure!(end <= expected.len(), "Cached AVR range exceeds controller");
        expected[start..end].copy_from_slice(&segment.data);
    }
    Ok(expected == actual)
}

fn preserved_pages(plan: &Prepared, original: &[u8]) -> Result<Vec<crate::firmware::Segment>> {
    let controller = plan.board.controller();
    plan.upload_erase_sectors()?
        .into_iter()
        .map(|(_, range)| {
            let from = (range.start - controller.flash_start) as usize;
            let to = (range.end - controller.flash_start) as usize;
            ensure!(
                to <= original.len(),
                "AVR flash read did not cover a complete erase page"
            );
            crate::controllers::preserve_sector(
                range.start,
                original[from..to].to_vec(),
                &plan.firmware.segments,
            )
        })
        .collect()
}

/// Run a non-interactive programmer helper with the same bounded lifetime as AVRDUDE.
pub(super) fn helper_output(
    command: &mut Command,
    job: &mut Job<'_>,
    read_only: bool,
) -> Result<String> {
    job.check()?;
    let mut session = Session::start(command)?;
    session.close_input();
    let transfer = match (read_only, job.stage) {
        (true, Some(Stage::Verifying)) => Transfer::BossaReadback,
        (true, _) => Transfer::Read,
        (false, _) => Transfer::Bossa,
    };
    let ok = session.finish_transfer(Duration::from_secs(120), job, transfer)?;
    let output = session.output()?;
    ensure!(ok, "Programming helper failed: {output}");
    Ok(output)
}

#[derive(Clone, Copy)]
enum Transfer {
    Read,
    Avr,
    Bossa,
    BossaReadback,
}

struct Session {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: tempfile::NamedTempFile,
    stderr: tempfile::NamedTempFile,
    progress_start: u64,
}

impl Session {
    fn start(command: &mut Command) -> Result<Self> {
        let stdout = tempfile::NamedTempFile::new()?;
        let stderr = tempfile::NamedTempFile::new()?;
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::from(stdout.reopen()?))
            .stderr(Stdio::from(stderr.reopen()?))
            .spawn()
            .with_context(|| {
                format!(
                    "Could not launch {}",
                    command.get_program().to_string_lossy()
                )
            })?;
        Ok(Self {
            // Child::wait closes its stdin before waiting. Keep the pipe open
            // here until the session explicitly releases it or the child exits.
            stdin: child.stdin.take(),
            child,
            stdout,
            stderr,
            progress_start: 0,
        })
    }

    fn close_input(&mut self) {
        self.stdin.take();
    }

    fn begin_transfer(&mut self) -> Result<()> {
        // The child is still at the terminal barrier. Preparation can contain
        // completed Reading bars; they must never become upload progress.
        self.progress_start = self.stderr.as_file().metadata()?.len();
        Ok(())
    }

    fn terminate(&mut self) -> std::io::Result<()> {
        self.child.kill()?;
        #[cfg(windows)]
        {
            // TerminateProcess is asynchronous. A stuck USB driver can keep a
            // killed process alive; never wait indefinitely for its I/O cleanup.
            let deadline = Instant::now() + Duration::from_secs(1);
            while self.child.try_wait()?.is_none() {
                if Instant::now() >= deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "AVRDUDE termination is waiting for the Windows USB driver",
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        #[cfg(not(windows))]
        self.child.wait()?;
        Ok(())
    }

    fn wait_for_file(
        &mut self,
        path: &std::path::Path,
        length: u64,
        timeout: Duration,
        job: &Job<'_>,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        loop {
            job.check()?;
            if self.child.try_wait()?.is_some() {
                return Ok(false);
            }
            if path.metadata().is_ok_and(|m| m.len() == length) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                self.terminate()?;
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    fn finish(&mut self, timeout: Duration, job: &mut Job<'_>) -> Result<bool> {
        self.finish_transfer(timeout, job, Transfer::Avr)
    }

    fn finish_transfer(
        &mut self,
        timeout: Duration,
        job: &mut Job<'_>,
        transfer: Transfer,
    ) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut last_progress = None;
        loop {
            if matches!(transfer, Transfer::Read | Transfer::BossaReadback) {
                job.check()?;
            }
            let status = self.child.try_wait()?;
            let progress = match transfer {
                Transfer::Read => None,
                Transfer::Avr => avr_progress(&read_tail_from(&self.stderr, self.progress_start)?)
                    .map(|(stage, part)| {
                        let label = if stage == Stage::Writing {
                            "Writing AVR flash"
                        } else {
                            "Verifying AVR flash"
                        };
                        (stage, label, part)
                    }),
                Transfer::Bossa | Transfer::BossaReadback => super::bossac::progress(
                    &read_tail(&self.stdout)?,
                    job.stage,
                    matches!(transfer, Transfer::BossaReadback),
                ),
            };
            if let Some((stage, label, part)) = progress
                && last_progress != progress
            {
                job.emit(stage, label, Some(part));
                last_progress = progress;
            }
            if let Some(status) = status {
                if !status.success() {
                    job.check()?;
                }
                return Ok(status.success());
            }
            if Instant::now() >= deadline {
                self.terminate()?;
                job.check()?;
                bail!("Programming helper timed out");
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn output(&self) -> Result<String> {
        Ok(
            format!("{}\n{}", read_tail(&self.stdout)?, read_tail(&self.stderr)?)
                .trim()
                .to_owned(),
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Wait for termination before dropping stdin. Sending the kill alone
        // does not mean the child has stopped processing input.
        let _ = self.terminate();
    }
}

fn read_tail(file: &tempfile::NamedTempFile) -> Result<String> {
    read_tail_from(file, 0)
}

fn read_tail_from(file: &tempfile::NamedTempFile, start: u64) -> Result<String> {
    let mut file = file.reopen()?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(start.max(length.saturating_sub(8192))))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn avr_progress(log: &str) -> Option<(Stage, f64)> {
    let (stage, bar) = log.rsplit(['\r', '\n']).find_map(|line| {
        let (heading, bar) = line.trim().split_once('|')?;
        let stage = match heading.trim() {
            "Writing" => Stage::Writing,
            "Reading" | "Verifying" => Stage::Verifying,
            _ => return None,
        };
        Some((stage, bar))
    })?;
    let fraction = if let Some((_, detail)) = bar.split_once('|') {
        let before = detail.split_once('%')?.0;
        let percent = before.trim().parse::<f64>().ok()?;
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
            return None;
        }
        percent / 100.0
    } else {
        // With redirected stderr AVRDUDE appends one '#' per 2% and prints the
        // numeric percentage only when the operation finishes. Use those real
        // updates instead of waiting for the final 100% line.
        let hashes = bar.bytes().filter(|&byte| byte == b'#').count();
        if hashes > 50 || !bar.bytes().all(|byte| byte == b'#' || byte == b' ') {
            return None;
        }
        hashes as f64 / 50.0
    };
    Some((stage, fraction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_selects_the_full_controller_and_rejects_bad_transcripts() {
        for (signature, name) in [
            ([0x1e, 0x93, 0x0b], "attiny85"),
            ([0x1e, 0x95, 0x0f], "atmega328p"),
            ([0x1e, 0x96, 0x51], "atmega4809"),
        ] {
            assert_eq!(controller_for_signature(signature), Some(name));
            let board = crate::boards::get(name).unwrap();
            assert_eq!(board.protocol, Protocol::AvrProgrammer);
            assert_eq!(board.flash_end, board.controller().end());
        }
        assert_eq!(
            observed_signature("Device signature = 1E 93 0B (ATtiny85)"),
            Some([0x1e, 0x93, 0x0b])
        );
        assert_eq!(
            observed_signature("Expected signature for ATmega328P is 1E 95 0F"),
            None
        );
        assert_eq!(controller_for_signature([0xff; 3]), None);
    }

    #[test]
    fn full_chip_recovery_checks_erased_gaps_and_serial_erase_keeps_protected_bytes() -> Result<()>
    {
        let board = crate::boards::get("arduino-nano-atmega328p")?;
        let mut plan = Prepared {
            board,
            protocol: Protocol::Stk500v1,
            device: None,
            settings: super::super::Settings {
                erase: Erase::Chip,
                ..Default::default()
            },
            erase_only: None,
            firmware: firmware::Firmware {
                name: "recovery".into(),
                segments: Vec::new(),
                uf2: None,
                source_sha256: None,
            },
        };
        let segments = [firmware::Segment {
            address: 0,
            data: vec![0x42; 256],
        }];
        let mut actual = vec![0xff; board.controller().flash_size as usize];
        actual[..256].fill(0x42);
        assert!(matches_desired(&plan, &segments, &actual, None)?);
        *actual.last_mut().unwrap() = 0;
        assert!(!matches_desired(&plan, &segments, &actual, None)?);
        plan.settings.erase = Erase::Page;
        let original = actual.clone();
        assert!(matches_desired(&plan, &segments, &actual, Some(&original))?);
        *actual.last_mut().unwrap() = 0x99;
        assert!(!matches_desired(
            &plan,
            &segments,
            &actual,
            Some(&original)
        )?);
        Ok(())
    }

    // A child process reproduces AVRDUDE's redirected output and stdin barrier
    // without touching a board. Running the ignored test directly is harmless.
    #[test]
    #[ignore]
    fn redirected_progress_worker() -> Result<()> {
        use std::io::Write;

        let Some(ready) = std::env::var_os("FFF_TEST_AVR_PROGRESS_READY") else {
            return Ok(());
        };
        let mut stderr = std::io::stderr().lock();
        writeln!(stderr, "Reading | {} | 100% 1.00s", "#".repeat(50))?;
        stderr.flush()?;
        fs::write(ready, b"ready")?;
        std::io::stdin().read_to_end(&mut Vec::new())?;
        thread::sleep(Duration::from_millis(150));
        for heading in ["Writing", "Reading"] {
            write!(stderr, "{heading} | ")?;
            for _ in 0..50 {
                stderr.flush()?;
                thread::sleep(Duration::from_millis(10));
                write!(stderr, "#")?;
            }
            writeln!(stderr, " | 100% 0.50s")?;
        }
        Ok(())
    }

    #[test]
    fn transfer_reports_live_progress_without_reusing_completed_preparation() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let ready = directory.path().join("ready.bin");
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args([
                "--ignored",
                "--nocapture",
                "--exact",
                "flash::avr::tests::redirected_progress_worker",
            ])
            .env("FFF_TEST_AVR_PROGRESS_READY", &ready);
        let mut session = Session::start(&mut command)?;
        let mut progress = Vec::new();
        let cancel = super::super::Cancel::default();
        {
            let mut job = Job {
                cancel: &cancel,
                progress: &mut |event| progress.push(event),
                changed: false,
                stage: None,
                prepared: Default::default(),
                evidence: Default::default(),
            };
            ensure!(session.wait_for_file(&ready, 5, Duration::from_secs(10), &job)?);
            // No new log output yet: the completed preparation is excluded.
            session.begin_transfer()?;
            assert!(read_tail_from(&session.stderr, session.progress_start)?.is_empty());
            session.close_input();
            ensure!(session.finish(Duration::from_secs(10), &mut job)?);
        }
        assert_eq!(progress.first().unwrap().stage, Stage::Writing);
        assert!(progress.first().unwrap().fraction.unwrap() < 1.0);
        for stage in [Stage::Writing, Stage::Verifying] {
            let fractions: Vec<_> = progress
                .iter()
                .filter(|event| event.stage == stage)
                .filter_map(|event| event.fraction)
                .collect();
            assert!(
                fractions
                    .iter()
                    .any(|fraction| (0.0..1.0).contains(fraction)),
                "Missing live {stage:?} progress: {progress:?}"
            );
            assert!(fractions.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        assert_eq!(progress.last().unwrap().stage, Stage::Verifying);
        assert_eq!(progress.last().unwrap().fraction, Some(1.0));
        Ok(())
    }

    #[test]
    fn erase_and_write_are_queued_after_the_identity_barrier() {
        for erase_only in [false, true] {
            let mut command = Command::new("avrdude");
            session_arguments(
                &mut command,
                Protocol::AvrProgrammer,
                Erase::Chip,
                erase_only,
                false,
            );
            let args = command
                .get_args()
                .map(|a| a.to_str().unwrap())
                .collect::<Vec<_>>();
            let barrier = args.iter().position(|a| *a == "-t").unwrap();
            let approval = format!("include {WRITE_APPROVAL}");
            assert_eq!(args[barrier + 1..barrier + 3], ["-T", &approval]);
            assert!(args.iter().position(|a| *a == "erase").unwrap() > barrier + 2);
            assert!(!args.contains(&"-e"));
            assert!(!args.contains(&"-V"));
            assert!(args[..barrier].contains(&"signature:r:identity.bin:r"));
            assert_eq!(args.contains(&"flash:w:firmware.hex:i"), !erase_only);
            assert_eq!(args.contains(&"flash:r:blank.bin:r"), erase_only);
        }
        let mut command = Command::new("avrdude");
        session_arguments(&mut command, Protocol::Jtag2Updi, Erase::Page, false, false);
        let args = command
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        assert!(!args.contains(&"-r"));
        assert!(!args.contains(&"-D"));
        assert!(args.contains(&"flash:r:preserve.bin:r"));
    }

    #[test]
    fn parses_avrdude_progress_from_terminal_and_redirected_output() {
        assert_eq!(
            avr_progress("Writing | ####   | 25% 0.5s\rWriting | ###### | 50%"),
            Some((Stage::Writing, 0.5))
        );
        assert_eq!(
            avr_progress("Reading | ######## | 100% 1.2s"),
            Some((Stage::Verifying, 1.0))
        );
        assert_eq!(avr_progress("Writing | ###"), Some((Stage::Writing, 0.06)));
        assert_eq!(avr_progress("Writing | "), Some((Stage::Writing, 0.0)));
        assert_eq!(avr_progress("Writing | ###?"), None);
        assert_eq!(avr_progress(&format!("Writing | {}", "#".repeat(51))), None);
        assert_eq!(avr_progress("Writing | ### | NaN%"), None);
        assert_eq!(
            avr_progress(
                "Writing | ################################################## | 100% 1.2s\nReading | #####"
            ),
            Some((Stage::Verifying, 0.1))
        );
    }
}

#[derive(Debug, serde::Serialize)]
pub struct Programmer {
    pub id: String,
    pub name: String,
    pub hardware_validation: &'static str,
}

pub fn programmers() -> Result<Vec<Programmer>> {
    let helper = Helper::open()?;
    let result = helper.command().arg("-c?").output()?;
    let text = String::from_utf8_lossy(&result.stderr).to_string()
        + &String::from_utf8_lossy(&result.stdout);
    parse_programmers(&text)
}

fn parse_programmers(text: &str) -> Result<Vec<Programmer>> {
    let mut entries = Vec::new();
    for line in text.lines() {
        if let Some((id, name)) = line.trim().split_once(" = ")
            && id
                .trim()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            let id = id.trim();
            if !cfg!(target_os = "linux") && matches!(id, "linuxgpio" | "linuxspi") {
                continue;
            }
            entries.push(Programmer {
                id: id.into(),
                name: name.into(),
                hardware_validation: "unconfirmed",
            });
        }
    }
    ensure!(
        !entries.is_empty(),
        "Could not read the AVRDUDE programmer catalog"
    );
    Ok(entries)
}

#[cfg(test)]
mod catalog_tests {
    #[test]
    fn padded_programmer_columns_are_not_discarded() {
        let entries=super::parse_programmers("Valid programmers are:\n  usbasp                 = USBasp ISP\n  atmelice_isp            = Atmel-ICE (ISP)\n  serialupdi             = Serial UPDI\n").unwrap();
        assert_eq!(
            entries.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["usbasp", "atmelice_isp", "serialupdi"]
        );
    }
}
