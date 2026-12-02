use std::process::Command;

use serde_json::Value;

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
    assert!(help.contains("Usage: fff"));
    assert!(help.contains("Fast Firmware Flasher"));
    assert!(output.stderr.is_empty());
    assert!(!manuals.join("fff.1").exists());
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
    assert!(manuals.join("fff-mcu-info.1").is_file());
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
    assert!(alias(&["list"]).starts_with("bench "));
    assert!(directory.path().join("fff/aliases.toml").is_file());
    assert_eq!(
        std::fs::read_to_string(legacy.join("aliases.toml")).unwrap(),
        saved
    );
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

    let help = Command::new(app)
        .args(["flash", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("fff flash"));
    assert!(help.contains("--allow-unverified"));
    assert!(help.contains("jtag2updi"));
    assert!(help.contains("fff guide offsets"));
}

#[test]
fn mcu_info_help_and_selectors_work_without_opening_hardware() {
    let app = env!("CARGO_BIN_EXE_fff");
    let help = Command::new(app)
        .args(["mcu-info", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for option in [
        "--device",
        "--port",
        "--alias",
        "--probe",
        "--allow-reset",
        "--programmer",
        "--json",
    ] {
        assert!(help.contains(option), "{option} missing from help");
    }
    for args in [
        vec!["mcu-info", "--json"],
        vec![
            "mcu-info", "--device", "selected", "--probe", "probe", "--json",
        ],
        vec![
            "mcu-info",
            "--probe",
            "probe",
            "--protocol",
            "esp",
            "--json",
        ],
    ] {
        let output = Command::new(app).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["status"], "error");
    }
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
            .contains("--allow-unverified")
    );
}

#[test]
fn arduino_due_erase_requires_explicit_confirmation_before_discovery() {
    let output = Command::new(env!("CARGO_BIN_EXE_fff"))
        .args([
            "flash",
            "image.bin",
            "--board",
            "arduino-due-programming",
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
            .contains("--erase chip --yes")
    );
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
                "usb",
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
fn standalone_erase_needs_confirmation_and_can_plan_without_hardware() {
    let app = env!("CARGO_BIN_EXE_fff");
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
