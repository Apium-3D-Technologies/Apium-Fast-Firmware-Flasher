//! Use the logical application window reported by a bootloader-aware BOSSA helper.
use super::*;
use std::process::Command;

use std::path::PathBuf;

pub(super) struct Connection {
    pub endpoint: Device,
    pub chip: String,
    executable: PathBuf,
    unlocked: bool,
}

fn executable(board: &Board) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("FFF_BOSSAC") {
        return fs::canonicalize(path).context("FFF_BOSSAC must name the bossac executable");
    }
    let name = if cfg!(windows) {
        "bossac.exe"
    } else {
        "bossac"
    };
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(name));
    }
    let arduino = std::env::var_os("ARDUINO_DIRECTORIES_DATA")
        .map(PathBuf::from)
        .or_else(|| {
            if cfg!(windows) {
                std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Arduino15"))
            } else {
                std::env::var_os("HOME").map(|p| {
                    PathBuf::from(p).join(if cfg!(target_os = "macos") {
                        "Library/Arduino15"
                    } else {
                        ".arduino15"
                    })
                })
            }
        });
    if let Some(data) = arduino {
        let tool = if board.mcu == "samd11d14a" {
            "MattairTech_Arduino/tools/bossac/1.7.0-mattairtech-2"
        } else {
            "arduino/tools/bossac/1.7.0-arduino3"
        };
        candidates.push(data.join("packages").join(tool).join(name));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        candidates.extend(
            std::env::split_paths(&paths)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(name)),
        );
    }
    candidates.into_iter().find(|p| p.is_file()).context("Install a compatible bossac on PATH or set FFF_BOSSAC (MattairTech for MuxTO, Arduino for SAMD21)")
}

impl Connection {
    fn command(&self) -> Result<Command> {
        self.endpoint.revalidate(&devices::scan()?)?;
        let path = self
            .endpoint
            .serial_path()?
            .to_str()
            .context("Unsupported port name")?;
        #[cfg(unix)]
        let path = path
            .strip_prefix("/dev/")
            .context("BOSSA requires a /dev serial port")?;
        let mut cmd = Command::new(&self.executable);
        cmd.arg(format!("--port={path}")).args(["-U", "true"]);
        Ok(cmd)
    }
}

fn geometry(output: &str, board: &Board) -> Result<(String, bool)> {
    let field = |key| {
        output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim() == key)
            .map(|(_, value)| value.trim())
    };
    let number = |key| field(key).and_then(|v| v.split_whitespace().next()?.parse::<u32>().ok());
    let id = field("Chip ID")
        .unwrap_or_default()
        .trim_start_matches("0x");
    ensure!(
        matches!(
            (board.mcu.as_str(), field("Device"), id),
            ("samd11d14a", Some("ATSAMD11D14AM"), "10030000")
                | ("samd11d14a", Some("ATSAMD11D14AS"), "10030003")
                | ("samd21g18a", Some("ATSAMD21G18A"), "10010005")
        ),
        "BOSSA device name and chip ID differ from {}",
        board.mcu
    );
    ensure!(
        number("Address") == Some(board.flash_start)
            && number("Page Size") == Some(64)
            && number("Pages").and_then(|pages| pages.checked_mul(64))
                == Some(board.flash_end - board.flash_start),
        "BOSSA flash window differs from the board profile; use a bootloader-aware bossac"
    );
    ensure!(
        field("Security") == Some("false"),
        "The SAMD reports read protection"
    );
    Ok((
        id.to_owned(),
        field("Locked").is_some_and(|locks| locks.eq_ignore_ascii_case("none")),
    ))
}

pub(super) fn connect(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Connection> {
    ensure!(
        target.compatible_protocol(board, Protocol::Bossac),
        "Select the matching SAMD USB endpoint"
    );
    let executable = executable(board)?;
    let boot = if target.boot_ready(Protocol::Bossac) {
        target.clone()
    } else {
        job.check()?;
        touch_1200(target.serial_path()?)?;
        job.emit(
            Stage::WaitingForBootloader,
            "Waiting for the selected SAMD bootloader",
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            job.wait()?;
            if let Some(device) =
                recovery::boot_candidate(&devices::scan()?, target, board, Protocol::Bossac)?
            {
                break device;
            }
            ensure!(
                Instant::now() < deadline,
                "SAMD bootloader did not appear on the selected USB connection"
            );
        }
    };
    let mut connection = Connection {
        endpoint: boot,
        chip: String::new(),
        unlocked: false,
        executable,
    };
    let info = avr::helper_output(connection.command()?.arg("-i"), job, true)?;
    (connection.chip, connection.unlocked) = geometry(&info, board)?;
    job.confirm_identity("bossac-chip", connection.chip.as_bytes())?;
    job.evidence.chip_identity = Some(format!("{} ({})", board.mcu, connection.chip));
    Ok(connection)
}

fn read_application(board: &Board, connection: &Connection, job: &mut Job<'_>) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("application.bin");
    avr::helper_output(connection.command()?.arg("-r").arg(&file), job, true)?;
    let bytes = fs::read(file)?;
    ensure!(
        bytes.len() == (board.flash_end - board.flash_start) as usize,
        "Incomplete BOSSA application read"
    );
    Ok(bytes)
}

pub(super) fn extract(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<Vec<u8>> {
    let connection = connect(board, target, job)?;
    read_application(board, &connection, job)
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let board = plan.board;
    let connection = connect(board, target, job)?;
    ensure!(
        connection.unlocked,
        "BOSSA did not confirm an unlocked application region; inspect flash locks before writing"
    );
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("application.bin");
    let mut expected = vec![0xff; (board.flash_end - board.flash_start) as usize];
    let mut cmd = connection.command()?;
    cmd.arg("-e");
    if plan.erase_only.is_none() {
        let [image] = plan.firmware.segments.as_slice() else {
            bail!("Expected a contiguous SAMD application")
        };
        ensure!(
            image.address == board.flash_start && image.data.len() <= expected.len(),
            "Invalid SAMD application range"
        );
        fs::write(&file, &image.data)?;
        expected[..image.data.len()].copy_from_slice(&image.data);
        cmd.args(["-w", "-v"]).arg(&file);
    }
    connection.endpoint.revalidate(&devices::scan()?)?;
    job.emit(Stage::Erasing, "Replacing the SAMD application area", None);
    job.mutate()?;
    avr::helper_output(&mut cmd, job, false)?;
    job.emit(
        Stage::Verifying,
        "Reading back the SAMD application area",
        None,
    );
    ensure!(
        read_application(board, &connection, job)? == expected,
        "SAMD application verification failed"
    );
    job.evidence.bytes_verified = expected.len() as u64;
    job.evidence.verification_method = Some("bossac_readback".into());
    if plan.erase_only.is_none() {
        avr::helper_output(connection.command()?.arg("-R"), job, false)?;
        job.evidence.restart_requested = true;
    }
    Ok(Verification::Verified)
}

pub(crate) fn rename_muxto(
    target: &Device,
    cancel: &Cancel,
    progress: &mut impl FnMut(Progress),
    patch: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
) -> Result<PathBuf> {
    let board = crate::boards::get("arduino-nano-every-muxto")?;
    let mut job = Job {
        cancel,
        progress,
        changed: false,
        stage: None,
        evidence: Default::default(),
        prepared: Default::default(),
    };
    let conn = connect(board, target, &mut job)?;
    ensure!(conn.unlocked, "MuxTO application is locked");
    let original = read_application(board, &conn, &mut job)?;
    let updated = patch(&original)?;
    ensure!(
        updated.len() == original.len(),
        "Invalid MuxTO application length"
    );
    let backup = crate::usb_name::backup("muxto", &original)?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("muxto.bin");
    fs::write(&file, &updated)?;
    let mut cmd = conn.command()?;
    job.mutate()?;
    avr::helper_output(cmd.args(["-e", "-w", "-v"]).arg(file), &mut job, false)
        .with_context(|| format!("Original MuxTO application: {}", backup.display()))?;
    ensure!(
        read_application(board, &conn, &mut job)? == updated,
        "MuxTO verification failed. Backup: {}",
        backup.display()
    );
    avr::helper_output(conn.command()?.arg("-R"), &mut job, false)?;
    Ok(backup)
}

pub(super) fn reset(board: &Board, target: &Device) -> Result<()> {
    let mut job = Job {
        cancel: &Cancel::default(),
        progress: &mut |_| {},
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    let connection = connect(board, target, &mut job)?;
    avr::helper_output(connection.command()?.arg("-R"), &mut job, false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_chip_and_bootloader_relative_addressing_before_access() {
        let board = crate::boards::get("arduino-nano-every-muxto").unwrap();
        let info = "Device : ATSAMD11D14AM\nChip ID : 10030000\nAddress : 4096\nPages : 192\nPage Size : 64 bytes\nSecurity : false";
        assert!(!geometry(info, board).unwrap().1);
        assert!(
            geometry(&format!("{info}\nLocked : none"), board)
                .unwrap()
                .1
        );
        assert!(!geometry(&format!("{info}\nLocked : 0"), board).unwrap().1);
        let samd21 = crate::boards::get("arduino-nano-33-iot").unwrap();
        let other = info
            .replace("ATSAMD11D14AM", "ATSAMD21G18A")
            .replace("10030000", "10010005")
            .replace("4096", "8192")
            .replace("Pages : 192", "Pages : 3968");
        assert!(geometry(&other, samd21).is_ok());
        assert!(geometry(&other, board).is_err());
        assert!(geometry(info, samd21).is_err());
        for (old, new) in [
            ("4096", "0"),
            ("192", "256"),
            ("10030000", "10020000"),
            ("false", "true"),
        ] {
            assert!(geometry(&info.replace(old, new), board).is_err());
        }
    }
}
