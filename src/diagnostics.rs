use crate::{devices, flash};
use anyhow::{Context, Result};
use serde_json::{Value, json};

pub fn doctor(active: bool, selected: Option<&str>) -> Result<Value> {
    let (snapshot, warnings) = devices::scan_with_diagnostics()?;
    let mut entries = Vec::new();
    for device in &snapshot {
        if !crate::cli::relevant(device) {
            continue;
        }
        let evidence = if device.board_candidates.len() == 1 {
            "usb-profile-match"
        } else if device.board_candidates.is_empty() {
            "connection-only"
        } else {
            "ambiguous-profile"
        };
        entries.push(json!({"device":device,"identification":evidence,"capabilities":crate::detection::capabilities(device),"operations":crate::detection::operations(device),"port_owners":crate::access::owners(device),"chip_identity":"not_probed","access":"not_opened","hardware_validation":"unconfirmed"}));
    }
    let active_result = if active {
        let device = devices::by_id(
            &snapshot,
            selected.context("Active diagnostics require --device")?,
        )?;
        let _lock = flash::lock_target(device, crate::boards::Protocol::Stk500v1)?;
        let path = device
            .serial_path()?
            .to_str()
            .context("Unsupported port path")?;
        let _port=serialport::new(path,115200).dtr_on_open(false).timeout(std::time::Duration::from_millis(250)).open().context("Cannot open serial port. Check competing applications, driver binding and fff guide permissions")?;
        json!({"device":device.id,"serial_access":"opened","chip_identity":"not_probed"})
    } else {
        Value::Null
    };
    let programmers = match flash::avr::programmers() {
        Ok(entries) => json!({"catalog":entries,"access":"not_opened"}),
        Err(error) => {
            json!({"unavailable":format!("{error:#}"),"action":"Use task setup and task build to embed AVRDUDE"})
        }
    };
    Ok(
        json!({"devices":entries,"probes":flash::probe::list(),"programmers":programmers,"active_test":active_result,"warnings":warnings,
        "notes":["USB adapter identity does not prove controller or board identity","A missing USB interface may require BOOT/RESET, the Programming port, or an external programmer","Drivers and permissions are checked when explicitly opening a target; passive discovery does not prove access"]}),
    )
}

/// Compact human output; the JSON result retains the complete capability catalog.
pub fn summary(report: &Value) -> String {
    let mut lines = vec!["Connection diagnostics".to_string()];
    for entry in report["devices"].as_array().into_iter().flatten() {
        let d = &entry["device"];
        lines.push(format!(
            "{}  {}  [{}]",
            d["id"].as_str().unwrap_or("?"),
            d["name"].as_str().unwrap_or("?"),
            entry["identification"].as_str().unwrap_or("unknown")
        ));
        for owner in entry["port_owners"].as_array().into_iter().flatten() {
            let program = owner["program"].as_str().unwrap_or("unknown");
            let pid = owner["pid"].as_u64().unwrap_or_default();
            lines.push(format!("  Serial port owner {program} (PID {pid})"));
        }
    }
    if report["devices"].as_array().is_none_or(|v| v.is_empty()) {
        lines.push("No USB firmware connections detected".into());
    }
    for probe in report["probes"].as_array().into_iter().flatten() {
        lines.push(format!(
            "Probe {}  {}",
            probe["selector"].as_str().unwrap_or("?"),
            probe["name"].as_str().unwrap_or("?")
        ));
    }
    if let Some(catalog) = report["programmers"]["catalog"].as_array() {
        lines.push(format!(
            "AVRDUDE catalog: {} programmers (hardware validation unconfirmed)",
            catalog.len()
        ));
    } else if let Some(error) = report["programmers"]["unavailable"].as_str() {
        lines.push(format!("AVRDUDE: {error}"));
    }
    if !report["active_test"].is_null() {
        lines.push("Selected serial port opened successfully".into());
    }
    lines.extend(
        report["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    lines.push("Run fff guide recovery or fff guide permissions for next steps".into());
    lines.join("\n")
}
