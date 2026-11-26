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

#[cfg(afk_avrdude)]
const EMBEDDED: Option<(&[u8], &[u8])> = Some((
    include_bytes!(concat!(env!("OUT_DIR"), "/avrdude.bin")),
    include_bytes!(concat!(env!("OUT_DIR"), "/avrdude.conf")),
));
#[cfg(not(afk_avrdude))]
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
        let directory = tempfile::Builder::new().prefix("afk-avr-").tempdir()?;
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
        // Keep terminal interrupts with afk so it can finish an in-flight write.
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
        .context("Could not launch embedded AVRDUDE")?;
    let combined = [output.stdout, output.stderr].concat();
    let text = String::from_utf8_lossy(&combined).to_ascii_lowercase();
    ensure!(
        ["atmega168", "atmega328p", "atmega4809"]
            .iter()
            .all(|part| text.contains(part)),
        "Embedded AVRDUDE did not load the expected configuration."
    );
    Ok(())
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let helper = Helper::open()?;
    let port = target.serial_path()?;
    let filename = "firmware.hex";
    let mut file = File::create(helper.directory.path().join(filename))?;
    firmware::write_hex(&mut file, &plan.firmware.segments)?;
    drop(file);
    let programmer = match plan.protocol {
        Protocol::Stk500v1 => "arduino",
        Protocol::Stk500v2 => "wiring",
        Protocol::Jtag2Updi => "nanoevery",
        _ => unreachable!("AVRDUDE transport"),
    };
    let bauds = plan
        .settings
        .baud
        .map_or_else(|| plan.board.baud.clone(), |baud| vec![baud]);
    let command = |baud: u32| {
        let mut command = helper.command();
        command
            .args([
                "-c",
                programmer,
                "-p",
                &plan.board.mcu,
                "-b",
                &baud.to_string(),
                "-P",
            ])
            .arg(port);
        if plan.protocol == Protocol::Jtag2Updi {
            command.arg("-r");
        }
        command
    };

    let deadline = plan.settings.wait.map(|duration| Instant::now() + duration);
    let baud = loop {
        let mut connected = None;
        let mut last_error = String::new();
        for baud in &bauds {
            job.check()?;
            job.emit(
                Stage::Connecting,
                format!("Checking the AVR bootloader at {baud} baud"),
                None,
            );
            let result = run_child(
                command(*baud).args(["-n", "-U", "signature:r:-:h"]),
                Duration::from_secs(30),
                job,
                false,
            )?;
            if result.0 {
                connected = Some(*baud);
                break;
            }
            last_error = result.1;
            let message = last_error.to_ascii_lowercase();
            if message.contains("signature")
                && (message.contains("expected") || message.contains("invalid device"))
            {
                bail!("AVR device signature check failed. {last_error}");
            }
        }
        if let Some(baud) = connected {
            break baud;
        }
        if deadline.is_none_or(|end| Instant::now() >= end) {
            bail!(
                "Could not synchronize with AVRDUDE. {} {last_error}",
                plan.board.instructions
            );
        }
        job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
    };

    job.mutate()?;
    job.emit(Stage::Writing, "Uploading and verifying with AVRDUDE", None);
    let operation = format!("flash:w:{filename}:i");
    let mut upload = command(baud);
    match (plan.protocol, plan.settings.erase) {
        (Protocol::Jtag2Updi, Erase::Page) => {}
        (Protocol::Jtag2Updi, Erase::Chip) => {
            upload.args(["-e", "-D"]);
        }
        _ => {
            upload.arg("-D");
        }
    }
    let (success, output) = run_child(
        upload.args(["-U", &operation]),
        Duration::from_secs(240),
        job,
        true,
    )?;
    if !success {
        job.check()?;
        bail!("AVRDUDE failed. {output}");
    }
    Ok(Verification::Verified)
}

fn run_child(
    command: &mut Command,
    timeout: Duration,
    job: &mut Job<'_>,
    writing: bool,
) -> Result<(bool, String)> {
    let stdout = tempfile::NamedTempFile::new()?;
    let mut stderr = tempfile::NamedTempFile::new()?;
    let mut child = command
        .stdout(Stdio::from(stdout.reopen()?))
        .stderr(Stdio::from(stderr.reopen()?))
        .spawn()
        .context("Could not launch embedded AVRDUDE")?;
    let end = Instant::now() + timeout;
    let mut last_progress = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error).context("Could not monitor AVRDUDE");
            }
        }
        if Instant::now() >= end || (!writing && job.cancel.requested()) {
            let _ = child.kill();
            let _ = child.wait();
            job.check()?;
            bail!("AVRDUDE timed out.");
        }
        if writing {
            let log = stderr.as_file_mut();
            if let Ok(size) = log.metadata().map(|metadata| metadata.len()) {
                let mut bytes = Vec::new();
                // Reopened log handles keep reads independent of the child's write position.
                if log.seek(SeekFrom::Start(size.saturating_sub(4096))).is_ok()
                    && log.take(4096).read_to_end(&mut bytes).is_ok()
                    && let Some(progress) = avr_progress(&String::from_utf8_lossy(&bytes))
                    && last_progress != Some(progress)
                {
                    job.emit(
                        progress.0,
                        match progress.0 {
                            Stage::Writing => "Writing AVR flash",
                            _ => "Verifying AVR flash",
                        },
                        Some(progress.1),
                    );
                    last_progress = Some(progress);
                }
            }
        }
        thread::sleep(Duration::from_millis(100));
    };
    let mut bytes = Vec::new();
    for mut log in [stdout, stderr] {
        let size = log.as_file().metadata()?.len();
        log.seek(SeekFrom::Start(size.saturating_sub(4096)))?;
        log.read_to_end(&mut bytes)?;
    }
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    Ok((status.success(), text))
}

fn avr_progress(log: &str) -> Option<(Stage, f64)> {
    log.rsplit(['\r', '\n']).find_map(|line| {
        let line = line.trim();
        let stage = if line.starts_with("Writing") {
            Stage::Writing
        } else if line.starts_with("Reading") || line.starts_with("Verifying") {
            Stage::Verifying
        } else {
            return None;
        };
        let before = line.split_once('%')?.0;
        let percent = before.split_whitespace().next_back()?.parse::<f64>().ok()?;
        (percent.is_finite() && (0.0..=100.0).contains(&percent))
            .then_some((stage, percent / 100.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avrdude_progress_without_inventing_percentages() {
        assert_eq!(
            avr_progress("Writing | ####   | 25% 0.5s\rWriting | ###### | 50%"),
            Some((Stage::Writing, 0.5))
        );
        assert_eq!(
            avr_progress("Reading | ######## | 100% 1.2s"),
            Some((Stage::Verifying, 1.0))
        );
        assert_eq!(avr_progress("Writing | ###"), None);
        assert_eq!(avr_progress("Writing | ### | NaN%"), None);
    }
}
