use std::process::Command;

use serde_json::Value;

#[cfg(target_os = "linux")]
#[test]
fn occupied_port_requires_separate_consent_and_resumes_the_same_read() -> anyhow::Result<()> {
    use std::{
        ffi::CStr,
        fs::File,
        io::{Read, Write},
        os::fd::FromRawFd,
        process::Stdio,
        time::{Duration, Instant},
    };

    // Keep only the master in the test runner. The disposable child exclusively
    // owns the slave, and EOF on its stdin cleans it up if an assertion fails.
    let fd = unsafe {
        libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK)
    };
    assert!(fd >= 0);
    let mut master = unsafe { File::from_raw_fd(fd) };
    assert_eq!(unsafe { libc::grantpt(fd) }, 0);
    assert_eq!(unsafe { libc::unlockpt(fd) }, 0);
    let mut name = [0; 128];
    assert_eq!(
        unsafe { libc::ptsname_r(fd, name.as_mut_ptr(), name.len()) },
        0
    );
    let path = unsafe { CStr::from_ptr(name.as_ptr()) }.to_str()?;
    let mut holder = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(File::options().write(true).open(path)?)
        .spawn()?;
    let run = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fff"));
        cmd.args([
            "info",
            "--port",
            path,
            "--protocol",
            "stm32-uart",
            "--nqa",
            "--json",
        ]);
        cmd
    };
    let denied = run().output()?;
    let report: Value = serde_json::from_slice(&denied.stdout)?;
    assert!(!denied.status.success(), "{report}");
    assert_eq!(
        report["error"]["details"]["port_owners"][0]["pid"],
        holder.id(),
        "{report}"
    );
    assert!(holder.try_wait()?.is_none());

    let temp = tempfile::tempdir()?;
    std::fs::write(temp.path().join("app.bin"), [0x00, 0xc0])?;
    for args in [
        vec!["flash", "arduino-uno-r3", "app.bin"],
        vec!["erase", "arduino-uno-r3"],
        vec!["reset", "arduino-uno-r3"],
        vec!["extract", "arduino-uno-r3", "backup.bin"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(temp.path())
            .args(&args)
            .args(["--port", path, "--nqa", "--json"])
            .output()?;
        let message = String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success() && message.contains(&format!("cat (PID {})", holder.id())),
            "{args:?}: {message}"
        );
        assert!(holder.try_wait()?.is_none());
    }
    let preview = Command::new(env!("CARGO_BIN_EXE_fff"))
        .current_dir(temp.path())
        .args([
            "--kill-process",
            "flash",
            "arduino-uno-r3",
            "app.bin",
            "--port",
            path,
            "--dry-run",
        ])
        .output()?;
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    assert!(holder.try_wait()?.is_none());

    let read = run()
        .arg("--kp")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Answer the STM32 ROM sync and GET commands after FFF reopens the port.
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut request = Vec::new();
    while request.len() < 3 && Instant::now() < deadline {
        let mut byte = [0];
        match master.read(&mut byte) {
            Ok(1) => {
                request.push(byte[0]);
                match request.as_slice() {
                    [0x7f] => master.write_all(&[0x79])?,
                    [0x7f, 0x00, 0xff] => master.write_all(&[0x79, 1, 0x31, 0, 0x79])?,
                    _ => {}
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(libc::EIO) =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            other => anyhow::bail!("Unexpected pseudo-terminal read: {other:?}"),
        }
    }
    let output = read.wait_with_output()?;
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(request, [0x7f, 0x00, 0xff]);
    assert!(holder.wait()?.code().is_none());
    Ok(())
}

#[test]
fn katapult_preview_checks_image_before_opening_ssh_or_hardware() -> anyhow::Result<()> {
    use std::io::Write;
    let temp = tempfile::tempdir()?;
    let mut image = 0x2001_0000u32.to_le_bytes().to_vec();
    image.extend_from_slice(&0x0800_2021u32.to_le_bytes());
    image.resize(64, 0xff);
    let mut dictionary =
        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    dictionary.write_all(br#"{"app":"Klipper","version":"fixture","config":{"MCU":"stm32g0b1xx","CANBUS_FREQUENCY":1000000,"RESERVE_PINS_CAN":"PB0,PB1"}}"#)?;
    image.extend_from_slice(&dictionary.finish()?);
    std::fs::write(temp.path().join("renamed.bin"), &image)?;
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(temp.path())
            .args([
                "flash",
                "renamed.bin",
                "--dry-run",
                "--json",
                "--host",
                "never-connect",
            ])
            .args(args)
            .output()
    };
    let output = run(&["--board", "btt-ebb36-42-v1.2-katapult"])?;
    let json: Value = serde_json::from_slice(&output.stdout)?;
    assert!(output.status.success(), "{json}");
    assert_eq!(json["result"]["application_start"], 0x0800_2000);
    assert_eq!(json["result"]["build_mcu"], "stm32g0b1xx");
    assert_eq!(json["result"]["can_bitrate"], 1_000_000);
    assert!(
        !json["result"]["checks_pending"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mismatch = run(&[
        "--board",
        "btt-ebb36-42-v1.2-katapult",
        "--can-bitrate",
        "500000",
    ])?;
    assert_eq!(mismatch.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&mismatch.stdout).contains("differs"));
    Ok(())
}

#[test]
fn flash_uses_fff_backup_and_sidecar_settings_before_hardware_access() -> anyhow::Result<()> {
    use std::fs;

    let directory = tempfile::tempdir()?;
    let payload = vec![0x42; 256];
    let manifest = serde_json::json!({
        "schema_version": 1,
        "board": "pico",
        "mcu": "rp2040",
        "protocol": "picoboot",
        "offset": 0x1000_0400,
        "bytes": payload.len(),
        "sha256": fff::checksum::sha256(&payload),
    });
    let json = serde_json::to_string_pretty(&manifest)?;
    let mut container = format!("FFF BACKUP\n{}\n{json}\n", json.len()).into_bytes();
    container.extend_from_slice(&payload);
    fs::write(directory.path().join("backup.fff"), container)?;
    fs::write(directory.path().join("backup.bin"), &payload)?;
    fs::write(directory.path().join("backup.json"), &json)?;
    let flash = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(directory.path())
            .args(["flash", "--dry-run", "--json"])
            .args(args)
            .output()
    };
    for args in [
        &["backup.fff"][..],
        &["backup.bin", "--manifest", "backup.json"],
        &["backup.fff", "--manifest", "backup.json"],
    ] {
        let output = flash(args)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let report: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["result"]["board"], "pico");
        assert_eq!(report["result"]["controller"], "rp2040");
        assert_eq!(report["result"]["protocol"], "picoboot");
        assert_eq!(report["result"]["source_sha256"], manifest["sha256"]);
        assert_eq!(report["result"]["write_ranges"][0]["start"], 0x1000_0400);
    }

    let mut corrupt = payload;
    corrupt[0] ^= 0xff;
    fs::write(directory.path().join("backup.bin"), &corrupt)?;
    for (args, reason) in [
        (&["backup.bin", "--manifest", "backup.json"][..], "SHA-256"),
        (
            &["backup.fff", "--offset", "0x10000000"][..],
            "--offset conflicts",
        ),
        (&["pico-w", "backup.fff"][..], "manifest targets pico"),
    ] {
        let output = flash(args)?;
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stdout).contains(reason));
    }
    Ok(())
}

#[test]
fn new_board_profiles_preflight_images_at_the_documented_application_addresses()
-> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let flash = |board: &str, path: &str| {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(directory.path())
            .args([
                "flash",
                board,
                path,
                "--dry-run",
                "--json",
                "--allow-unverified",
            ])
            .output()
    };
    for (board, protocol, start) in [
        ("arduino-uno-r4-minima", "arduino-dfu", 0x4000_u32),
        ("btt-skr-mini-e3-v3.0", "swd", 0x0800_2000),
        ("btt-ebb36-42-v1.2-rom", "stm32-dfu", 0x0800_0000),
        ("btt-ebb36-42-v1.2-katapult", "stm32-dfu", 0x0800_2000),
        ("btt-octopus-pro-f429", "stm32-dfu", 0x0800_8000),
        ("btt-octopus-pro-h723", "stm32-dfu", 0x0802_0000),
        ("btt-manta-m8p-v2.0", "stm32-dfu", 0x0802_0000),
    ] {
        let mut data = [0; 256];
        data[..4].copy_from_slice(&0x2000_8000_u32.to_le_bytes());
        data[4..8].copy_from_slice(&(start + 9).to_le_bytes());
        std::fs::write(directory.path().join("app.bin"), data)?;
        let output = flash(board, "app.bin")?;
        assert!(
            output.status.success(),
            "{board}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let value: Value = serde_json::from_slice(&output.stdout)?;
        let report = &value["result"];
        assert_eq!(report["protocol"], protocol);
        assert_eq!(report["write_ranges"][0]["start"], start);
        assert_eq!(report["erase_ranges"][0]["start"], start);
    }

    for (board, family, start) in [
        ("adafruit-feather-m0-express", 0x68ed_2b88_u32, 0x2000_u32),
        ("adafruit-feather-m4-express", 0x5511_4460, 0x4000),
        ("adafruit-feather-nrf52840-express", 0xada5_2840, 0x26000),
    ] {
        let mut uf2 = [0u8; 512];
        for (index, word) in [
            0x0a32_4655_u32,
            0x9e5d_5157,
            0x2000,
            start,
            256,
            0,
            1,
            family,
        ]
        .into_iter()
        .enumerate()
        {
            uf2[index * 4..(index + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        uf2[508..].copy_from_slice(&0x0ab1_6f30_u32.to_le_bytes());
        std::fs::write(directory.path().join("app.uf2"), uf2)?;
        let output = flash(board, "app.uf2")?;
        assert!(
            output.status.success(),
            "{board}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let value: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(value["result"]["write_ranges"][0]["start"], start);
    }
    Ok(())
}

#[test]
#[cfg(windows)]
fn serial_touch_worker_returns_errors_without_starting_background_maintenance() {
    let directory = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "--__fff-touch-nano-every",
            "fff-nonexistent-serial-touch-test-port",
        ])
        .env("LOCALAPPDATA", directory.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
    assert!(!directory.path().join("fff/man").exists());
}

#[test]
#[cfg(unix)]
fn first_run_installs_manpages_for_each_entry_point() {
    use std::fs;

    for (arguments, exit_code) in [
        (&[][..], 2), // Without a terminal, the bare invocation reports TUI requirements.
        (&["--help"][..], 0),
        (&["--version"][..], 0),
        (&["boards", "--json"][..], 0),
    ] {
        let home = tempfile::tempdir().unwrap();
        let data = home.path().join("data");
        let root = data.join("man");
        let existing_config = "# Existing user configuration\nMANDATORY_MANPATH /opt/manuals";
        let config = home.path().join(".manpath");
        fs::write(&config, existing_config).unwrap();

        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(arguments)
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", &data)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(exit_code), "{arguments:?}");
        assert!(root.join("man1/fff.1").is_file());
        assert!(root.join("man1/fff-flash.1").is_file());

        #[cfg(target_os = "linux")]
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            format!(
                "{existing_config}\n# FFF manual pages\nMANDATORY_MANPATH {}\n",
                root.display()
            )
        );
    }
}

#[test]
fn manpages_finish_after_help_exits_without_blocking_on_another_updater() {
    use std::{
        fs,
        process::Stdio,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    let directory = tempfile::tempdir().unwrap();
    let manuals = if cfg!(windows) {
        directory.path().join("fff/man/man1")
    } else {
        directory.path().join("man/man1")
    };
    fs::create_dir_all(&manuals).unwrap();
    fs::write(manuals.join("fff-flash.1"), "stale manual").unwrap();
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(manuals.join(".fff.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fff"))
        .arg("--help")
        .env("HOME", directory.path())
        .env("XDG_DATA_HOME", directory.path())
        .env("LOCALAPPDATA", directory.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("--help waited for the locked background updater");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    let output = receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("--help output pipes stayed open while the background updater was locked")
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("Usage: fff [OPTIONS] [COMMAND]"));
    assert!(help.contains("Fast Firmware Flasher"));
    assert!(output.stderr.is_empty());
    assert!(!manuals.join("fff.1").exists());
    #[cfg(target_os = "linux")]
    assert!(
        fs::read_to_string(directory.path().join(".manpath"))
            .unwrap()
            .contains(&format!(
                "MANDATORY_MANPATH {}\n",
                directory.path().join("man").display()
            ))
    );
    lock.unlock().unwrap();

    // The foreground process is already gone; its worker must still finish.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !manuals.join("fff-guide.1").is_file() {
        assert!(
            Instant::now() < deadline,
            "background manpage generation did not finish"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        fs::read_to_string(manuals.join("fff.1"))
            .unwrap()
            .contains(&format!("fff {}", env!("CARGO_PKG_VERSION")))
    );
    assert_ne!(
        fs::read_to_string(manuals.join("fff-flash.1")).unwrap(),
        "stale manual"
    );
    assert!(manuals.join("fff-alias-rename.1").is_file());
    assert!(manuals.join("fff-info.1").is_file());
    assert!(!manuals.join("fff-mcu-info.1").exists());
    assert!(!manuals.join("fff-doctor.1").exists());
    assert!(manuals.join("fff-info.1").is_file());
}

#[test]
fn legacy_aliases_are_used_until_the_first_edit_under_fff() {
    let directory = tempfile::tempdir().unwrap();
    let legacy = directory.path().join("afk");
    std::fs::create_dir(&legacy).unwrap();
    let saved = "[aliases.workbench]\nbinding = 'usb_port'\nlocation = 'port-1'\n";
    std::fs::write(legacy.join("aliases.toml"), saved).unwrap();
    let alias = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .arg("alias")
            .args(args)
            .env("XDG_CONFIG_HOME", directory.path())
            .env("APPDATA", directory.path())
            .env("XDG_DATA_HOME", directory.path())
            .env("LOCALAPPDATA", directory.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        String::from_utf8(output.stdout).unwrap()
    };

    assert!(alias(&["list"]).contains("workbench"));
    alias(&["rename", "workbench", "bench"]);
    assert!(
        alias(&["list"])
            .lines()
            .any(|line| line.contains("│ bench "))
    );
    assert_eq!(alias(&["list", "--concise"]).trim(), "bench");
    assert!(directory.path().join("fff/aliases.toml").is_file());
    assert_eq!(
        std::fs::read_to_string(legacy.join("aliases.toml")).unwrap(),
        saved
    );
}

#[test]
fn profile_search_matches_multiple_fields_and_preserves_exact_selectors() -> anyhow::Result<()> {
    let app = env!("CARGO_BIN_EXE_fff");
    let run = |args: &[&str]| Command::new(app).args(args).output();
    let result = run(&["boards", "--search", "RP2040 raspberry", "--concise"])?;
    assert!(result.status.success());
    assert_eq!(
        String::from_utf8(result.stdout)?
            .lines()
            .collect::<Vec<_>>(),
        ["pico", "pico-w"]
    );
    let result = run(&["boards", "-s", "stm32f411ce DFU", "--json"])?;
    let data: Value = serde_json::from_slice(&result.stdout)?;
    let profiles = data["result"]["boards"].as_array().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["id"], "stm32f411ce");
    let none = run(&["boards", "-s", "not-a-profile", "--json"])?;
    assert_eq!(
        serde_json::from_slice::<Value>(&none.stdout)?["result"]["boards"],
        serde_json::json!([])
    );
    assert_eq!(run(&["boards", "rp2040"])?.status.code(), Some(2));
    assert_eq!(
        run(&["boards", "pico", "--search", "uno"])?.status.code(),
        Some(2)
    );
    Ok(())
}

#[test]
fn preview_merges_adjacent_sectors_only_in_human_output() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("firmware.bin");
    std::fs::write(&path, [0x42; 8192])?;
    let preview = |format| {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(["flash", "pico"])
            .arg(&path)
            .args(["--dry-run", format])
            .output()
    };
    let text = String::from_utf8(preview("--concise")?.stdout)?;
    assert!(
        text.contains("Erase: 0x10000000..0x10002000 (8192 bytes)"),
        "{text}"
    );
    let json: Value = serde_json::from_slice(&preview("--json")?.stdout)?;
    assert_eq!(json["result"]["erase_ranges"].as_array().unwrap().len(), 2);
    Ok(())
}

#[test]
fn missing_images_and_conflicting_targets_fail_before_discovery() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for (args, message) in [
        (vec!["pico"], "Missing firmware file"),
        (vec!["absent.bin"], "Could not access"),
        (
            vec!["COM8", "absent.bin", "--probe", "abcd:0123"],
            "without --probe",
        ),
        (
            vec!["--board", "esp32", "--segment", "0x0=missing.bin"],
            "Could not access",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(dir.path())
            .arg("flash")
            .args(args)
            .args(["--json", "--dry-run"])
            .output()?;
        assert_eq!(output.status.code(), Some(2));
        let json: Value = serde_json::from_slice(&output.stdout)?;
        assert!(
            json["error"]["message"].as_str().unwrap().contains(message),
            "{json}"
        );
    }
    Ok(())
}

#[test]
fn cli_reports_the_cargo_version_and_provides_flash_help() {
    let app = env!("CARGO_BIN_EXE_fff");
    let version = Command::new(app).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        format!("fff {}", env!("CARGO_PKG_VERSION"))
    );
    for args in [
        vec!["version"],
        vec!["-V"],
        vec!["--json", "version"],
        vec!["version", "--json"],
        vec!["--version", "--json"],
    ] {
        let alias = Command::new(app).args(args).output().unwrap();
        assert_eq!(alias.status, version.status);
        assert_eq!(alias.stdout, version.stdout);
        assert_eq!(alias.stderr, version.stderr);
    }

    let help = Command::new(app)
        .args(["flash", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("fff flash [OPTIONS] <TARGET> <FIRMWARE>"));
    assert!(help.contains("fff flash pico blink.uf2 --dry-run"));
    assert!(help.contains("--show-device-path") && help.contains("--sdp"));
    for flag in [
        "--verify",
        "--nqa",
        "--concise",
        "--json=pretty",
        "--report",
    ] {
        assert!(help.contains(flag), "{flag} missing from {help}");
    }
    for alias in [
        "--force",
        "--no-questions-asked",
        "--json-pretty",
        "--compact",
        "--allow-unverified",
        "--require-verify",
    ] {
        assert!(help.contains(alias), "{alias} missing from {help}");
    }
    assert!(help.contains("jtag2updi"));
    assert!(help.contains("fff guide offsets"));
    assert!(help.contains("Klipper CAN and Katapult:"));
    assert!(help.contains("Erase and verification:"));
}

#[test]
fn flash_device_path_requires_a_live_usb_upload() {
    let app = env!("CARGO_BIN_EXE_fff");
    for flag in ["--sdp", "--show-device-path"] {
        let out = Command::new(app)
            .args(["flash", "pico", "blink.uf2", flag, "--c", "--dry-run"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(
            error.contains("--show-device-path") && error.contains("--dry-run"),
            "{error}"
        );
    }
}

#[test]
fn redirected_help_is_plain_even_if_the_parent_forces_color() {
    let app = env!("CARGO_BIN_EXE_fff");
    for args in [
        vec!["--help"],
        vec!["-h"],
        vec!["help"],
        vec!["help", "detect"],
        vec!["detect", "--help"],
        #[cfg(windows)]
        vec!["wsl-bridge", "--help"],
        #[cfg(windows)]
        vec!["help", "wsl-bridge"],
        vec!["version", "--help"],
        vec!["update", "--help"],
    ] {
        let output = Command::new(app)
            .args(&args)
            .env_remove("NO_COLOR")
            .env("CLICOLOR_FORCE", "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        assert!(help.contains("Usage:"));
        assert!(!help.contains('\x1b') && !help.contains('⠉'));
        if args.len() == 1 {
            assert!(
                help.contains(
                    "Run fff for the interactive menu or fff list to see connected boards."
                )
            );
            assert!(help.contains("fff flash firmware.bin --dry-run"));
            assert!(help.contains(
                "Use fff help <command> for options and fff guide permissions for device setup."
            ));
            assert!(!help.lines().any(|line| line.trim() == "Examples"));
            let commands = help
                .split_once("Commands:\n")
                .unwrap()
                .1
                .split_once("\nOptions:")
                .unwrap()
                .0;
            assert!(commands.contains(
                "bootloader   Enter the detected USB bootloader without a firmware file"
            ));
            let groups: Vec<Vec<_>> = commands
                .trim_end()
                .split("\n\n")
                .map(|group| {
                    group
                        .lines()
                        .map(|line| line.split_whitespace().next().unwrap())
                        .collect()
                })
                .collect();
            assert_eq!(
                groups,
                [
                    vec!["setup", "help", "version", "update"],
                    vec![
                        "list",
                        "detect",
                        "info",
                        #[cfg(windows)]
                        "wsl-bridge",
                        "reset",
                        "flash",
                        "erase",
                        "extract",
                        "monitor"
                    ],
                    vec!["guide", "boards", "programmers"],
                    vec!["alias", "rename", "bootloader", "can-status", "can-restore"],
                ]
            );
        }
    }
}

#[cfg(not(windows))]
#[test]
fn wsl_bridge_is_an_unknown_subcommand() {
    let app = env!("CARGO_BIN_EXE_fff");
    for args in [["wsl-bridge", "--help"], ["help", "wsl-bridge"]] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
    }
}

#[test]
fn redirected_previews_and_diagnostics_use_plain_text_by_default() {
    let app = env!("CARGO_BIN_EXE_fff");
    let run = |args: &[&str]| {
        let output = Command::new(app)
            .args(args)
            .env_remove("NO_COLOR")
            .env("CLICOLOR_FORCE", "1")
            .output()
            .unwrap();
        assert!(output.status.success() && output.stderr.is_empty());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(!text.contains('\x1b'));
        text
    };
    let board = run(&["boards", "pico"]);
    assert!(board.starts_with('╭'));
    assert!(
        board
            .lines()
            .any(|line| line.contains("│ MCU") && line.contains("│ rp2040"))
    );
    assert!(
        board
            .lines()
            .any(|line| line.contains("│ Default protocol") && line.contains("│ picoboot"))
    );
    assert!(board.contains("uf2, picoboot"));
    let catalog = run(&["boards"]);
    assert!(catalog.starts_with('╭') && catalog.contains("Board profile"));
    assert!(catalog.contains("arduino-mega-2560"));
    let preview = run(&["erase", "arduino-uno-r3", "--dry-run"]);
    assert!(preview.starts_with('╭') && preview.contains("Erase preview"));
    assert!(preview.contains("0x00000000..0x00007e00"));
    assert!(serde_json::from_str::<Value>(&preview).is_err());
    let image = tempfile::Builder::new().suffix(".bin").tempfile().unwrap();
    std::fs::write(image.path(), [0x42; 256]).unwrap();
    let preview = run(&["flash", "pico", image.path().to_str().unwrap(), "--dry-run"]);
    assert!(preview.starts_with('╭') && preview.contains("Flash preview"));
    assert!(preview.contains("0x10000000..0x10000100"));
    assert!(serde_json::from_str::<Value>(&preview).is_err());
    let doctor = run(&["doctor"]);
    assert!(doctor.starts_with('╭') && doctor.contains("Connection diagnostics"));
    let setup = run(&["setup", "--check"]);
    assert!(setup.starts_with('╭') && setup.contains("Host setup"));
    let guide = run(&["guide", "monitor"]);
    assert!(guide.starts_with('╭') && guide.contains("Serial monitor"));
    assert!(guide.contains("fff monitor COM4"));
    let compact = ["Device ID", "Device", "Endpoint"];
    let mut verbose = vec![
        "Device ID",
        "Device",
        "Endpoint",
        "Owner Process",
        "Board profile",
    ];
    if cfg!(target_os = "linux") {
        verbose.insert(3, "TTY path");
    }
    for (args, columns) in [
        (&["list"][..], &compact[..]),
        (&["list", "--verbose"][..], &verbose[..]),
        (&["list", "--v"][..], &verbose[..]),
        (&["--", "list", "--v"][..], &verbose[..]),
    ] {
        let list = run(args);
        if list.lines().next() == Some("No firmware targets detected.") {
            continue;
        }
        assert!(list.starts_with('╭'), "{args:?}\n{list}");
        let header = list.lines().nth(1).unwrap();
        assert_eq!(
            header
                .trim_matches('│')
                .split('│')
                .map(str::trim)
                .collect::<Vec<_>>(),
            columns
        );
    }
    let json: Value =
        serde_json::from_str(&run(&["erase", "arduino-uno-r3", "--dry-run", "--json"])).unwrap();
    assert_eq!(json["result"]["ranges"][0]["end"], 32256);
}

#[test]
fn global_concise_output_is_brief_and_json_remains_explicit() {
    let app = env!("CARGO_BIN_EXE_fff");
    for args in ["--concise", "--c", "--compact"]
        .into_iter()
        .flat_map(|flag| {
            [
                [flag, "boards", "arduino-mega-2560"],
                ["boards", "arduino-mega-2560", flag],
            ]
        })
    {
        let output = Command::new(app)
            .args(args)
            .env("CLICOLOR_FORCE", "1")
            .output()
            .unwrap();
        assert!(output.status.success() && output.stderr.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "arduino-mega-2560  atmega2560  stk500v2"
        );
    }
    let output = Command::new(app)
        .args(["erase", "--concise", "pico", "--dry-run"])
        .output()
        .unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("pico"));
    assert!(!text.contains(char::from(27)));
    let output = Command::new(app)
        .args(["boards", "pico", "--concise", "--json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["id"], "pico");
}

#[test]
fn unattended_flags_bypass_confirmation_but_keep_validation_and_timeouts() {
    let app = env!("CARGO_BIN_EXE_fff");
    let args = ["erase", "--board", "fff-test-unknown-board", "--json"];
    let unconfirmed = Command::new(app).args(args).output().unwrap();
    let report: Value = serde_json::from_slice(&unconfirmed.stdout).unwrap();
    assert!(
        report["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--yes")
    );
    for flag in ["--nqa", "--no-questions-asked", "--force"] {
        let output = Command::new(app).arg(flag).args(args).output().unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            report["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Unknown board profile")
        );
        assert!(output.stderr.is_empty());
    }

    let detect = Command::new(app)
        .args(["detect", "--force", "--concise", "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(detect.status.code(), Some(124));
    assert!(detect.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&detect.stderr).trim(),
        "fff: No board detected within 0 ms."
    );

    let setup = Command::new(app)
        .args(["setup", "--nqa", "--check", "--json"])
        .output()
        .unwrap();
    assert!(setup.status.success());
    let report: Value = serde_json::from_slice(&setup.stdout).unwrap();
    assert_eq!(report["status"], "ok");
}

#[test]
fn serial_monitor_help_describes_baud_detection_and_restore() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args(["monitor", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help.contains("--baud <BAUD>"));
    assert!(help.contains("--format <FORMAT>") && help.contains("8N1"));
    assert!(help.contains("--no-dtr"));
    assert!(!help.contains("--dtr"));
    for flag in ["--data-bits", "--parity", "--stop-bits"] {
        assert!(help.contains(flag), "{flag} missing from {help}");
    }
    assert!(help.contains("detect it from incoming text"));
    assert!(help.contains("--restore"));
    assert!(help.contains("reconnect after a reset or unplug"));
}

#[test]
fn unattended_serial_monitor_returns_at_the_deadline_with_stdin_still_open() {
    use std::process::Stdio;

    let directory = tempfile::tempdir().unwrap();
    let port = directory.path().join("not-a-serial-port");
    std::fs::write(&port, "").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "monitor",
            "--port",
            port.to_str().unwrap(),
            "--nqa",
            "--concise",
            "--timeout",
            "200",
        ])
        .env("XDG_CONFIG_HOME", directory.path())
        .env("APPDATA", directory.path())
        .env("XDG_DATA_HOME", directory.path())
        .env("LOCALAPPDATA", directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(124),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not connect within 200 ms"));
    drop(input);
}

#[test]
fn serial_monitor_restore_waits_for_an_unavailable_port() {
    let directory = tempfile::tempdir().unwrap();
    let port = directory.path().join("unavailable-serial-port");
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "monitor",
            "--port",
            port.to_str().unwrap(),
            "--restore",
            "--baud",
            "9600",
            "--nqa",
            "--concise",
            "--timeout",
            "200",
        ])
        .env("XDG_CONFIG_HOME", directory.path())
        .env("APPDATA", directory.path())
        .env("XDG_DATA_HOME", directory.path())
        .env("LOCALAPPDATA", directory.path())
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(124),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("could not connect within 200 ms"));
}

#[test]
fn segmented_flash_accepts_a_positional_profile() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("app.bin"), [0x42; 256])?;
    let preview = |target: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .current_dir(dir.path())
            .args(["--json", "flash"])
            .args(target)
            .args(["--segment", "0x10000=app.bin", "--dry-run"])
            .output()
    };
    let positional = preview(&["esp32"])?;
    let explicit = preview(&["--board", "esp32"])?;
    assert!(
        positional.status.success(),
        "{}",
        String::from_utf8_lossy(&positional.stdout)
    );
    assert_eq!(positional.stdout, explicit.stdout);
    Ok(())
}

#[test]
fn conflicting_selectors_and_mixed_verification_modes_fail_before_access() {
    for args in [
        &["detect", "workbench"][..],
        &["detect", "--active", "COM4", "--alias", "workbench"],
        &["info", "workbench", "--port", "COM4", "--dry-run"],
        &[
            "flash",
            "COM4",
            "missing.bin",
            "--device",
            "other",
            "--dry-run",
        ],
        &[
            "flash",
            "missing.bin",
            "--verify",
            "auto",
            "--require-verify",
            "--dry-run",
        ],
        &[
            "flash",
            "missing.bin",
            "--verify",
            "required",
            "--allow-unverified",
            "--dry-run",
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?} {data}");
        assert!(
            !data["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Could not access"),
            "{data}"
        );
    }
}

#[test]
fn esp_idf_manifest_is_checked_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("flasher_args.json");
    std::fs::create_dir(dir.path().join("bootloader")).unwrap();
    let mut header = [0; 24];
    header[..4].copy_from_slice(&[0xe9, 1, 2, 0x20]);
    std::fs::write(dir.path().join("bootloader/bootloader.bin"), header).unwrap();
    std::fs::write(dir.path().join("app.bin"), header).unwrap();
    let manifest = serde_json::json!({
        "extra_esptool_args": {"chip": "esp32", "before": "default_reset", "after": "hard_reset", "stub": true},
        "flash_settings": {"flash_mode": "dio", "flash_freq": "40m", "flash_size": "4MB"},
        "write_flash_args": ["--flash_mode", "dio", "--flash_freq", "40m", "--flash_size", "4MB"],
        "flash_files": {"0x1000": "bootloader/bootloader.bin", "0x10000": "app.bin"},
        "app": {"file":"app.bin", "offset":"0x10000", "encrypted":"false"}
    });
    let preflight = |doc: &Value| {
        std::fs::write(&path, serde_json::to_vec(doc).unwrap()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(["flash", "ESP32"])
            .arg(&path)
            .args(["--dry-run", "--json"])
            .output()
            .unwrap();
        (
            out.status.success(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    let (ok, result) = preflight(&manifest);
    assert!(ok, "{result}");
    let auto = Command::new(env!("CARGO_BIN_EXE_fff"))
        .arg("flash")
        .arg(&path)
        .args(["--dry-run", "--json"])
        .output()
        .unwrap();
    let inferred: Value = serde_json::from_slice(&auto.stdout).unwrap();
    assert!(auto.status.success(), "{inferred}");
    let plan = &inferred["result"]["plan"];
    assert_eq!(plan["board"], "esp32");
    assert_eq!(plan["identity_source"], "firmware");
    assert!(plan["endpoint"].is_null());
    assert_eq!(
        inferred["result"]["write_ranges"],
        result["result"]["write_ranges"]
    );
    for (field, invalid, expected) in [
        ("/extra_esptool_args/chip", "esp32s3", "requires"),
        ("/flash_settings/flash_mode", "qio", "Conflicting"),
        ("/flash_files/0x10000", "missing.bin", "missing.bin"),
        ("/app/encrypted", "true", "Encrypted"),
    ] {
        let mut bad = manifest.clone();
        *bad.pointer_mut(field).unwrap() = invalid.into();
        let (ok, result) = preflight(&bad);
        assert!(
            !ok && result["error"]["message"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{result}"
        );
    }
    let mut overlap = manifest;
    overlap["flash_files"]["0x1004"] = "app.bin".into();
    let (ok, result) = preflight(&overlap);
    assert!(
        !ok && result["error"]["message"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("overlap"),
        "{result}"
    );
}

#[test]
fn positional_commands_keep_preflight_non_destructive() {
    let app = env!("CARGO_BIN_EXE_fff");
    let directory = tempfile::tempdir().unwrap();
    let image = directory.path().join("blink.bin");
    std::fs::write(&image, [0x42; 256]).unwrap();
    let image = image.to_str().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(app).args(args).output().unwrap();
        let json = serde_json::from_slice::<Value>(&output.stdout).unwrap();
        (output.status.code(), json)
    };
    let (legacy_status, legacy) = run(&["flash", image, "--board", "pico", "--dry-run", "--json"]);
    let (short_status, short) = run(&["flash", "pico", image, "--dry-run", "--json"]);
    assert_eq!(legacy_status, Some(0));
    assert_eq!(short_status, Some(0));
    assert_eq!(legacy, short);
    let (status, error) = run(&["erase", "pico", "--json"]);
    assert_eq!(status, Some(2));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--yes")
    );
    let (status, error) = run(&[
        "flash",
        "arduino-due-programming",
        image,
        "--erase",
        "page",
        "--yes",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(status, Some(2));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("both flash banks")
    );
    let (status, error) = run(&["extract", "pico", image, "--json"]);
    assert_eq!(status, Some(2));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    let (status, error) = run(&[
        "rename",
        "arduino-due-native",
        "invalid name",
        "--yes",
        "--json",
    ]);
    assert_eq!(status, Some(2));
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Klipper board name")
    );
}

#[test]
fn downloads_are_setup_only_and_offline_is_no_longer_a_flag() {
    for args in [
        &["--offline", "version"][..],
        &["setup", "--check", "--offline"],
        &[
            "flash",
            "pico",
            "blink.uf2",
            "--dry-run",
            "--allow-download",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("unexpected argument"), "{error}");
    }
}

#[test]
fn short_help_focuses_on_common_options_and_full_help_keeps_specialized_flags() {
    for (command, common, advanced) in [
        ("flash", "--report", "--install-katapult"),
        ("info", "--no-reset", "--isp-test"),
        ("erase", "--dry-run", "--programmer"),
        ("extract", "--manifest", "--probe"),
        ("list", "--can", "--can-interface"),
        ("monitor", "--format", "--line-ending"),
    ] {
        for flag in ["-h", "--help"] {
            let output = Command::new(env!("CARGO_BIN_EXE_fff"))
                .args([command, flag])
                .output()
                .unwrap();
            assert!(output.status.success());
            let help = String::from_utf8(output.stdout).unwrap();
            let words = help
                .split_whitespace()
                .map(|word| word.trim_end_matches([',', ']', ')']))
                .collect::<Vec<_>>();
            for alias in [
                "--c",
                "--compact",
                "--force",
                "--no-questions-asked",
                "--kp",
                "--json-pretty",
            ] {
                assert!(words.contains(&alias), "{alias} missing from {help}");
            }
            if command == "flash" {
                assert!(
                    help.contains("--sdp") && help.contains("--show-device-path"),
                    "{help}"
                );
                assert!(!help.contains("With --concise") && !help.contains("--sdp --concise"));
                for name in ["Linux", "macOS", "Windows"] {
                    assert!(help.contains(name), "{help}");
                }
            }
            assert!(help.contains(common), "{help}");
            assert_eq!(help.contains(advanced), flag == "--help", "{help}");
            assert!(!help.contains("--offline"), "{help}");
        }
    }
}

#[test]
fn setup_check_emits_one_json_report() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args(["setup", "--check", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["result"]["platform"], std::env::consts::OS);
    assert!(!report["result"]["steps"].as_array().unwrap().is_empty());
}

#[test]
fn info_accepts_case_insensitive_board_profiles_and_exposes_auto() {
    let app = env!("CARGO_BIN_EXE_fff");
    let output = Command::new(app).args(["info", "--help"]).output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("--auto") && help.contains("native device path"));
    let output = Command::new(app)
        .args([
            "info",
            "ARDUINO-UNO-R3",
            "--board",
            "arduino-mega-2560",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["error"]["message"], "Conflicting board profiles");
}

#[test]
fn info_help_and_selectors_work_without_opening_hardware() {
    let app = env!("CARGO_BIN_EXE_fff");
    for args in [["mcu-info", "--help"], ["help", "mcu-info"]] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized subcommand"));
    }
    let doctor = Command::new(app)
        .args(["doctor", "--help"])
        .output()
        .unwrap();
    assert!(doctor.status.success());
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("Diagnose USB"));
    let help = Command::new(app).args(["help", "info"]).output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("fff info usbmodem1101"));
    assert!(help.contains("fff info --auto --no-reset"));
    assert!(help.contains("By default, FFF may reset the device"));
    assert!(!help.contains("--allow-reset"));

    let help = Command::new(app).args(["info", "--help"]).output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for option in [
        "--device",
        "--port",
        "--alias",
        "--probe",
        "--no-reset",
        "--programmer",
        "--json",
    ] {
        assert!(help.contains(option), "{option} missing from help");
    }
    for args in [
        vec!["info", "--json"],
        vec!["info", "--device", "selected", "--probe", "probe", "--json"],
        vec!["info", "--probe", "probe", "--protocol", "esp", "--json"],
    ] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], "error");
    }
}

#[test]
fn info_allows_reset_by_default_and_no_reset_blocks_interrupting_transports() {
    let app = env!("CARGO_BIN_EXE_fff");
    let directory = tempfile::tempdir().unwrap();
    let port = directory.path().join("unopened-port");
    std::fs::write(&port, []).unwrap();
    let run = |extra: &[&str]| {
        let output = Command::new(app)
            .args(["info", "arduino-uno-r3", "--port"])
            .arg(&port)
            .args(["--protocol", "esp", "--json"])
            .args(extra)
            .env("APPDATA", directory.path())
            .env("XDG_CONFIG_HOME", directory.path())
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.code(), report)
    };
    // An incompatible profile stops the default path before any serial I/O.
    let (code, default) = run(&[]);
    assert_eq!(code, Some(3));
    assert!(
        default["error"]["message"]
            .as_str()
            .unwrap()
            .contains("incompatible")
    );
    assert_eq!(run(&["--allow-reset"]), (code, default));
    let (code, denied) = run(&["--no-reset"]);
    assert_eq!(code, Some(3));
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Remove --no-reset")
    );
    assert_eq!(run(&["--allow-reset", "--no-reset"]).0, Some(2));
}

#[test]
fn json_stdout_contains_exactly_one_result() {
    let app = env!("CARGO_BIN_EXE_fff");
    let output = Command::new(app)
        .args(["boards", "pico-2", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema_version"], 2);
    assert_eq!(result["status"], "ok");
    assert_eq!(result["result"]["id"], "pico-2");

    let output = Command::new(app)
        .args([
            "flash",
            "--port",
            "COM4",
            "--alias",
            "example",
            "sketch.hex",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["error"]["exit_code"], 2);
}

#[test]
fn pretty_json_is_indented_and_colorless_when_stdout_is_redirected() {
    let app = env!("CARGO_BIN_EXE_fff");
    let compact = Command::new(app)
        .args(["boards", "pico-2", "--json"])
        .output()
        .unwrap();
    assert!(compact.status.success());
    assert_eq!(String::from_utf8_lossy(&compact.stdout).lines().count(), 1);
    let expected: Value = serde_json::from_slice(&compact.stdout).unwrap();
    for args in [
        &["--json=pretty", "boards", "pico-2"][..],
        &["boards", "--json=pretty", "pico-2"][..],
        &["--json-pretty", "boards", "pico-2"][..],
        &["boards", "pico-2", "--json", "--json-pretty"][..],
    ] {
        let output = Command::new(app)
            .args(args)
            .env("CLICOLOR_FORCE", "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout, format!("{expected:#}\n").into_bytes());
    }
}

#[test]
fn pretty_json_formats_cli_errors_and_keeps_their_exit_codes() {
    let app = env!("CARGO_BIN_EXE_fff");
    for (args, code, message) in [
        (
            &["boards", "--json=pretty", "--unknown"][..],
            2,
            "--unknown",
        ),
        (
            &["detect", "--json-pretty", "--timeout", "0"][..],
            124,
            "0 ms",
        ),
        (
            &["detect", "--json=pretty", "--raw-output"][..],
            2,
            "--raw-output",
        ),
        (&["monitor", "--json=pretty", "COM4"][..], 2, "--log"),
    ] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        assert!(output.stderr.is_empty());
        let document: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["status"], "error");
        assert_eq!(document["error"]["exit_code"], code);
        assert!(
            document["error"]["message"]
                .as_str()
                .unwrap()
                .contains(message)
        );
        assert_eq!(output.stdout, format!("{document:#}\n").into_bytes());
    }
}

#[test]
fn picoboot_preflights_bin_and_uf2_without_a_mount_or_unverified_consent() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("pico.bin");
    std::fs::write(&bin, [0x42; 256]).unwrap();
    let uf2 = dir.path().join("pico.uf2");
    let mut block = [0u8; 512];
    for (offset, value) in [
        (0, 0x0a324655u32),
        (4, 0x9e5d5157),
        (8, 0x2000),
        (12, 0x10000000),
        (16, 256),
        (24, 1),
        (28, 0xe48bff56),
        (508, 0x0ab16f30),
    ] {
        block[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    block[32..288].fill(0x42);
    std::fs::write(&uf2, block).unwrap();
    let preview = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            "pico",
            uf2.to_str().unwrap(),
            "--protocol",
            "uf2",
            "--dry-run",
            "--nqa",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stdout)
    );
    let report: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(report["result"]["protocol"], "uf2");
    for mode in [
        &["--verify", "required"][..],
        &["--require-verify"],
        &["--verify=optional"],
        &["--allow-unverified"],
        &["--verify", "auto"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(["flash", "pico"])
            .arg(&uf2)
            .args(["--protocol", "uf2", "--dry-run", "--nqa", "--json"])
            .args(mode)
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&out.stdout).unwrap();
        if mode.contains(&"required") || mode.contains(&"--require-verify") {
            assert_eq!(out.status.code(), Some(2), "{data}");
            assert!(
                data["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("--verify required"),
                "{data}"
            );
        } else {
            assert!(out.status.success(), "{mode:?} {data}");
            assert_eq!(data["result"], report["result"]);
        }
    }
    for image in [&bin, &uf2] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args([
                "flash",
                image.to_str().unwrap(),
                "--board",
                "pico",
                "--dry-run",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["result"]["protocol"], "picoboot");
        assert_eq!(json["result"]["write_ranges"][0]["start"], 0x10000000u32);
        assert_eq!(json["result"]["erase_ranges"][0]["end"], 0x10001000u32);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            uf2.to_str().unwrap(),
            "--board",
            "pico-2",
            "--protocol",
            "picoboot",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("incompatible")
    );
}

#[test]
fn uf2_flash_refuses_missing_verification_consent_before_touching_a_device() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            "image.uf2",
            "--board",
            "pico",
            "--protocol",
            "uf2",
            "--wait-for-bootloader",
            "1",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--verify optional")
    );
}

#[test]
fn due_flash_authorizes_required_erase_but_standalone_erase_still_needs_confirmation() {
    let directory = tempfile::tempdir().unwrap();
    let image = directory.path().join("due.bin");
    std::fs::write(
        &image,
        [
            0x2008_8000u32.to_le_bytes(),
            0x0008_0009u32.to_le_bytes(),
            [0x42; 4],
        ]
        .concat(),
    )
    .unwrap();
    for board in ["arduino-due-programming", "arduino-due-native"] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args([
                "flash",
                image.to_str().unwrap(),
                "--board",
                board,
                "--dry-run",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], "ok");
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(["erase", "--board", board, "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            result["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--yes")
        );
    }
}

#[test]
fn arduino_due_dry_run_accepts_the_klipper_stack_pointer() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("klipper.bin");
    std::fs::write(
        &image,
        [
            0x2001_8000u32.to_le_bytes(),
            0x0008_0009u32.to_le_bytes(),
            [0x42; 4],
        ]
        .concat(),
    )
    .unwrap();

    for board in ["arduino-due-programming", "arduino-due-native"] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args([
                "flash",
                image.to_str().unwrap(),
                "--board",
                board,
                "--erase",
                "chip",
                "--yes",
                "--dry-run",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{board}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn unsupported_probe_chip_erase_is_rejected_before_discovery() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            "missing.bin",
            "--board",
            "stm32f411ce",
            "--protocol",
            "swd",
            "--erase",
            "chip",
            "--yes",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("page/sector erase")
    );
}

#[test]
fn dry_run_checks_images_without_opening_the_selected_port() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("blink.bin");
    fs::write(
        &image,
        [
            0x2000_5000u32.to_le_bytes(),
            0x0800_0009u32.to_le_bytes(),
            [0x42; 4],
        ]
        .concat(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            image.to_str().unwrap(),
            "--board",
            "stm32f103c8",
            "--protocol",
            "swd",
            "--probe",
            "not-a-probe",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema_version"], 2);
    assert_eq!(result["result"]["erase_ranges"][0]["end"], 0x08000400u32);
    assert_eq!(
        result["result"]["source_sha256"],
        "541aa8c3bd954596ef8df34fdbf22e35cb94e2d9fcfcc80b994f3302d3047d83"
    );
    assert_eq!(result["result"]["hardware_validation"], "unconfirmed");
    assert!(
        !result["result"]["checks_pending"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn programmer_erase_cannot_silently_destroy_a_board_bootloader() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            "missing.hex",
            "--board",
            "arduino-leonardo",
            "--protocol",
            "avr-programmer",
            "--programmer",
            "usbasp",
            "--port",
            "usb",
            "--erase",
            "chip",
            "--yes",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("full-controller")
    );
}

#[test]
fn monitor_and_active_diagnostics_require_explicit_intent() {
    let app = env!("CARGO_BIN_EXE_fff");
    for args in [
        vec!["doctor", "--active", "--json"],
        vec!["monitor", "--json"],
    ] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["schema_version"], 2);
        assert_eq!(result["status"], "error");
    }
    for topic in ["recovery", "monitor", "programmers"] {
        let output = Command::new(app)
            .args(["guide", topic, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!result["result"]["content"].as_str().unwrap().is_empty());
    }
}

#[test]
fn controller_profiles_and_formats_are_exposed_in_schema_two() {
    for id in [
        "arduino-leonardo",
        "arduino-micro",
        "pro-micro-8mhz",
        "pro-micro-16mhz",
        "stm32f103c8",
        "stm32f103cb",
        "stm32f401cc",
        "stm32f411ce",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(["boards", id, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["result"]["id"], id);
        assert!(
            result["result"]["controller"]["flash_size"]
                .as_u64()
                .unwrap()
                > 0
        );
    }
}

#[test]
fn runtime_failures_export_evidence_without_touching_hardware() {
    let directory = tempfile::tempdir().unwrap();
    let image = directory.path().join("application.bin");
    let report = directory.path().join("report.json");
    std::fs::write(&image, [0u8; 4]).unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_fff"))
            .env("XDG_CONFIG_HOME", directory.path())
            .env("APPDATA", directory.path())
            .args([
                "flash",
                image.to_str().unwrap(),
                "--board",
                "atmega32u4",
                "--protocol",
                "avr-programmer",
                "--programmer",
                "__nonexistent_fff_test__",
                "--port",
                "usb:missing-fff-test",
                "--erase",
                "chip",
                "--yes",
                "--report",
                report.to_str().unwrap(),
                "--json",
            ])
            .output()
            .unwrap()
    };
    let output = run();
    assert!(!output.status.success());
    let result: Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    assert_eq!(result["schema_version"], 2);
    assert_eq!(result["status"], "error");
    assert_eq!(result["error"]["flash_may_have_changed"], false);
    assert_eq!(result["error"]["last_stage"], "connecting");
    let original = std::fs::read(&report).unwrap();
    let second = run();
    assert_eq!(second.status.code(), Some(2));
    assert_eq!(std::fs::read(&report).unwrap(), original);
}

#[test]
fn nano_every_erase_defaults_to_full_and_respects_explicit_mode() {
    let app = env!("CARGO_BIN_EXE_fff");
    let preview = |extra: &[&str]| {
        Command::new(app)
            .args(["erase", "arduino-nano-every", "--dry-run", "--json"])
            .args(extra)
            .output()
            .unwrap()
    };
    let output = preview(&["--mode", "application"]);
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("full chip erase"), "{message}");
    assert!(message.contains("--mode full"), "{message}");

    for extra in [&[][..], &["--mode", "full"][..]] {
        let output = preview(extra);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(plan["result"]["protocol"], "jtag2updi");
        assert_eq!(plan["result"]["mode"], "full");
        assert_eq!(plan["result"]["ranges"][0]["start"], 0);
        assert_eq!(plan["result"]["ranges"][0]["end"], 0xc000);
    }
    let output = Command::new(app)
        .args(["erase", "arduino-nano-every", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--yes")
    );

    for (profile, expected_mode) in [
        ("arduino-nano-every", "full"),
        ("nucleo-f446re", "full"),
        ("arduino-uno-r3", "application"),
        ("arduino-mega-2560", "application"),
        ("arduino-leonardo", "application"),
        ("btt-octopus-v1.1-f446", "application"),
    ] {
        let output = Command::new(app)
            .args(["erase", profile, "--dry-run", "--json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{profile}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(plan["result"]["mode"], expected_mode, "{profile}");
        let output = Command::new(app)
            .args(["boards", profile, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let board: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(board["result"]["erase_default"], expected_mode, "{profile}");
    }
    let output = Command::new(app)
        .args([
            "erase",
            "nucleo-f446re",
            "--mode",
            "application",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["result"]["mode"], "application");
}

#[test]
fn standalone_erase_needs_confirmation_and_can_plan_without_hardware() {
    let app = env!("CARGO_BIN_EXE_fff");
    // A native endpoint preview goes through discovery, even without --board.
    let absent = Command::new(app)
        .args(["erase", "/dev/fff-test-absent-port", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert_eq!(absent.status.code(), Some(3));
    let diagnostic: Value = serde_json::from_slice(&absent.stdout).unwrap();
    assert!(
        diagnostic["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fff-test-absent-port")
    );
    let output = Command::new(app)
        .args(["erase", "--board", "arduino-due-programming", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--yes")
    );
    let output = Command::new(app)
        .args([
            "erase",
            "--board",
            "arduino-due-native",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(plan["result"]["mode"], "application");
    assert_eq!(plan["result"]["ranges"][0]["start"], 0x80000);
    assert_eq!(plan["result"]["ranges"][0]["end"], 0x100000);
    assert!(
        plan["result"]["bootloader"]
            .as_str()
            .unwrap()
            .contains("ROM")
    );
    let output = Command::new(app)
        .args([
            "erase",
            "--board",
            "pico",
            "--mode",
            "full",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let check: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(check["result"]["protocol"], "picoboot");
    assert_eq!(check["result"]["ranges"][0]["end"], 0x10200000u32);
    assert_eq!(check["result"]["capacity_confirmed"], false);
}

#[test]
fn detect_raw_timeout_is_silent_and_json_reports_the_same_deadline() {
    let app = env!("CARGO_BIN_EXE_fff");
    for ms in ["0", "40"] {
        let output = Command::new(app)
            .args(["detect", "--raw-output", "--timeout", ms])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(124));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    let json = Command::new(app)
        .args(["detect", "--timeout", "0", "--json"])
        .output()
        .unwrap();
    assert_eq!(json.status.code(), Some(124));
    let document: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(document["error"]["exit_code"], 124);
    assert!(json.stderr.is_empty());
    let plain = Command::new(app)
        .args(["detect", "--timeout", "0"])
        .output()
        .unwrap();
    assert_eq!(plain.status.code(), Some(124));
    assert!(plain.stdout.is_empty());
    assert!(String::from_utf8_lossy(&plain.stderr).contains("0 ms"));
}

#[test]
fn detect_rejects_conflicting_modes_and_invalid_timeouts() {
    for args in [
        vec!["detect", "--raw-output", "--json", "--timeout", "0"],
        vec!["--json", "detect", "--raw-output", "--timeout", "0"],
        vec!["detect", "--raw-output", "--active"],
        vec!["detect", "--timeout", "10", "--active"],
        vec!["detect", "--timeout", "-1"],
        vec!["detect", "--timeout", "1.5"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
}

#[test]
fn active_detection_and_inactive_firmware_require_explicit_intent() {
    let app = env!("CARGO_BIN_EXE_fff");
    let output = Command::new(app)
        .args(["detect", "--active", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));

    let output = Command::new(app)
        .args([
            "erase",
            "--board",
            "arduino-uno-r3",
            "--allow-inactive-firmware",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));

    let output = Command::new(app)
        .args([
            "erase",
            "--board",
            "arduino-uno-r3",
            "--allow-inactive-firmware",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let check: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(check["result"]["strategy"], "inactive_firmware");
    assert_eq!(
        check["result"]["inactive_image_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(check["result"]["ranges"][0]["end"], 0x7e00);
}

#[test]
fn transfer_baud_accepts_auto_and_positive_rates_and_rejects_zero() {
    for command in ["flash", "erase", "extract"] {
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args([command, "--help"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).contains("--baud <AUTO|RATE>"));
        let output = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args([command, "--baud", "0", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args(["setup", "--check", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
}

#[test]
fn muxto_and_external_programmer_previews_are_offline_and_region_specific() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("bridge.bin");
    std::fs::write(&app, [0x00, 0x10, 0x00, 0x20, 0x09, 0x10, 0, 0, 0xfe, 0xe7]).unwrap();
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_fff"))
            .args(args)
            .args(["--dry-run", "--json"])
            .env("FFF_BOSSAC", dir.path().join("unavailable"))
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(result.status.success(), "{data}");
        data["result"].clone()
    };
    let board = "arduino-nano-every-muxto";
    let flash = run(&["flash", board, app.to_str().unwrap()]);
    assert_eq!(flash["plan"]["backend"], "bossac");
    assert_eq!(flash["erase_ranges"][0]["start"], 4096);
    assert_eq!(
        flash["erase_ranges"].as_array().unwrap().last().unwrap()["end"],
        16384
    );
    let output = dir.path().join("backup.bin");
    let read = run(&["extract", board, output.to_str().unwrap()]);
    assert_eq!(read["profile_range"], flash["plan"]["profile_range"]);
    assert!(!output.exists());
    assert_eq!(run(&["info", board])["target_controller"], "samd11d14a");
    assert_eq!(run(&["reset", board])["backend"], "bossac");
    assert_eq!(run(&["reset", "arduino-nano-every"])["backend"], "fff");
    let erase = run(&[
        "erase",
        "attiny85",
        "--programmer",
        "usbasp",
        "--port",
        "usb:001:104",
    ]);
    assert_eq!(erase["plan"]["backend"], "avrdude");
    assert_eq!(erase["ranges"][0]["end"], 8192);
    let reset = run(&[
        "reset",
        "attiny85",
        "--programmer",
        "usbasp",
        "--port",
        "usb:001:104",
    ]);
    assert_eq!(reset["backend"], "avrdude");
    assert_eq!(reset["target_controller"], "attiny85");
}
