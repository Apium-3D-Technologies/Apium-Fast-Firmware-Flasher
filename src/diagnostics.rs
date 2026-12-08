use crate::{devices, flash};
use anyhow::{Context, Result};
use serde_json::{Value, json};

pub(crate) fn device_access_error(
    error: anyhow::Error,
    transport: devices::AccessTransport,
    path: Option<&std::path::Path>,
) -> anyhow::Error {
    #[cfg(target_os = "linux")]
    {
        use std::io::{Error, ErrorKind};
        if error.is::<devices::AccessIssue>() {
            return error;
        }
        let denied = error.chain().find_map(|cause| {
            if let Some(io) = cause.downcast_ref::<Error>()
                && (io.kind() == ErrorKind::PermissionDenied
                    || (transport == devices::AccessTransport::Uf2Drive
                        && io.raw_os_error() == Some(libc::EROFS)))
            {
                return Some(io.raw_os_error().map(|code| code as u32));
            }
            let usb = cause.downcast_ref::<nusb::Error>().or_else(|| match cause
                .downcast_ref::<picoboot_nusb::UsbError>(
            )? {
                picoboot_nusb::UsbError::Open(_, error)
                | picoboot_nusb::UsbError::DetachKernelDriver(_, error)
                | picoboot_nusb::UsbError::ClaimInterface(_, error) => Some(error),
                _ => None,
            });
            if let Some(usb) = usb
                && usb.kind() == nusb::ErrorKind::PermissionDenied
            {
                return Some(usb.os_error());
            }
            cause
                .downcast_ref::<serialport::Error>()
                .filter(|serial| {
                    serial.kind() == serialport::ErrorKind::Io(ErrorKind::PermissionDenied)
                })
                .map(|_| None)
        });
        if let Some(code) = denied {
            return error.context(devices::linux_permission_issue(transport, path, code));
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (transport, path);
    error
}

pub(crate) fn linux_access_denied(error: &anyhow::Error) -> bool {
    cfg!(target_os = "linux")
        && error
            .downcast_ref::<devices::AccessIssue>()
            .is_some_and(|issue| issue.reason == devices::AccessReason::PermissionDenied)
}

/// A recovery action shared by the device views, CLI errors, and operation reports.
#[derive(Clone, Debug, serde::Serialize, thiserror::Error)]
#[error("{action}")]
pub struct Remedy {
    pub reason: &'static str,
    pub action: String,
    pub interface: Option<u8>,
    pub transport: Option<devices::AccessTransport>,
}

impl Remedy {
    pub(crate) fn new(reason: &'static str, action: impl Into<String>) -> Self {
        Self {
            reason,
            action: action.into(),
            interface: None,
            transport: None,
        }
    }

    pub(crate) fn boot(instructions: &str) -> Self {
        Self::new("bootloader_required", instructions)
    }

    pub(crate) fn for_error(error: &anyhow::Error) -> Option<Self> {
        if let Some(issue) = error.downcast_ref::<devices::AccessIssue>() {
            use devices::AccessReason::*;
            let reason = match issue.reason {
                DriverMissing => "driver_missing",
                UsbEnumerationFailed => "usb_enumeration_failed",
                DeviceProblem => "device_problem",
                PermissionDenied => "permission_denied",
                SerialUnavailable => "serial_unavailable",
            };
            return Some(Self {
                reason,
                action: issue.message.clone(),
                interface: issue.interface,
                transport: Some(issue.transport),
            });
        }
        if let Some(busy) = error.downcast_ref::<crate::access::PortBusy>() {
            return Some(Self::new("port_busy", busy.to_string()));
        }
        if let Some(remedy) = error.downcast_ref::<Self>() {
            return Some(remedy.clone());
        }
        if matches!(
            error.downcast_ref::<espflash::Error>(),
            Some(espflash::Error::ChipMismatch(..))
        ) {
            return Some(Self::new(
                "chip_mismatch",
                "Select the board profile matching the reported chip.",
            ));
        }
        None
    }
}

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
        crate::access::release_port(device)?;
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
        let profiles = d["board_candidates"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        if !profiles.is_empty() {
            lines.push(format!("  Board profiles: {}", profiles.join(", ")));
        }
        let endpoints = d["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(d["volume"].as_str())
            .collect::<Vec<_>>();
        if !endpoints.is_empty() {
            lines.push(format!("  Ports / drives: {}", endpoints.join(", ")));
        }
        for issue in d["access"].as_array().into_iter().flatten() {
            if let Some(message) = issue["message"].as_str() {
                lines.push(format!("  {message}"));
            }
        }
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

pub(crate) fn concise_summary(report: &Value) -> String {
    let devices = report["devices"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let probes = report["probes"].as_array().map_or(0, Vec::len);
    let mut lines = vec![format!("Devices: {}  Probes: {probes}", devices.len())];
    lines.extend(devices.iter().flat_map(|entry| {
        entry["device"]["access"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|issue| issue["message"].as_str())
            .map(str::to_owned)
    }));
    if let Some(error) = report["programmers"]["unavailable"].as_str() {
        lines.push(format!("AVRDUDE: {error}"));
    }
    if !report["active_test"].is_null() {
        lines.push("Serial port opened".into());
    }
    lines.extend(
        report["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    lines.join("\n")
}
