use std::process::Command;

use serde_json::Value;

#[test]
fn cli_reports_the_cargo_version_and_provides_flash_help() {
    let app = env!("CARGO_BIN_EXE_afk");
    let version = Command::new(app).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(
        String::from_utf8_lossy(&version.stdout).trim(),
        format!("afk {}", env!("CARGO_PKG_VERSION"))
    );

    let help = Command::new(app)
        .args(["flash", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("afk flash"));
    assert!(help.contains("--allow-unverified"));
    assert!(help.contains("jtag2updi"));
    assert!(help.contains("afk guide offsets"));
}

#[test]
fn json_stdout_contains_exactly_one_result() {
    let app = env!("CARGO_BIN_EXE_afk");
    let output = Command::new(app)
        .args(["boards", "pico-2", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema_version"], 1);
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
fn uf2_flash_refuses_missing_verification_consent_before_touching_a_device() {
    let output = Command::new(env!("CARGO_BIN_EXE_afk"))
        .args([
            "flash",
            "image.uf2",
            "--board",
            "pico",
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
    let output = Command::new(env!("CARGO_BIN_EXE_afk"))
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
