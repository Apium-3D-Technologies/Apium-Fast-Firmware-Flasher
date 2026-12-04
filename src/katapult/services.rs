use anyhow::{Result, ensure};

use super::Target;

#[derive(Default)]
pub(super) struct Services {
    #[cfg(target_os = "linux")]
    instances: Vec<linux::Instance>,
    pub warnings: Vec<String>,
}

impl Services {
    pub fn discover() -> Self {
        #[cfg(target_os = "linux")]
        {
            linux::discover()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self::default()
        }
    }

    pub fn targets(&self) -> Vec<Target> {
        #[cfg(target_os = "linux")]
        {
            self.instances
                .iter()
                .flat_map(|instance| instance.targets.iter().cloned())
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    pub fn active_on(&self, interface: &str) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            self.instances
                .iter()
                .filter(|instance| {
                    instance
                        .targets
                        .iter()
                        .any(|target| target.interface == interface)
                })
                .map(|instance| instance.unit.clone())
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = interface;
            Vec::new()
        }
    }

    pub fn buses_for(&self, units: &[String]) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            self.instances
                .iter()
                .filter(|instance| units.contains(&instance.unit))
                .flat_map(|instance| {
                    instance
                        .targets
                        .iter()
                        .map(|target| target.interface.clone())
                })
                .collect()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = units;
            Vec::new()
        }
    }

    pub fn pause(&self, units: &[String], allow_stop: bool, maintenance: bool) -> Result<Paused> {
        ensure!(
            self.warnings.is_empty()
                || (units.is_empty() && maintenance && !cfg!(target_os = "linux")),
            "FFF could not establish Klipper's state: {}. Stop the affected Klipper services and try again",
            self.warnings.join("; ")
        );
        ensure!(
            cfg!(target_os = "linux") || maintenance,
            "Stop Klipper on the printer host before using a direct desktop CAN connection; confirm with --maintenance"
        );
        ensure!(
            units.is_empty() || allow_stop,
            "Update requires stopping {}. Confirm the service stop or use --allow-klipper-stop",
            units.join(", ")
        );
        #[cfg(target_os = "linux")]
        {
            linux::pause(&self.instances, units)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Ok(Paused { units: Vec::new() })
        }
    }
}

pub(super) struct Paused {
    pub units: Vec<String>,
}

impl Paused {
    pub fn restore(&self) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            linux::restore(&self.units)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    pub fn ready(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        {
            linux::ready(&self.units)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        fs,
        io::{BufRead, BufReader, Read, Write},
        os::unix::{ffi::OsStrExt, net::UnixStream},
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    use anyhow::{Context, bail};
    use serde_json::{Value, json};

    use super::*;
    use crate::katapult::can::Application;

    #[derive(Debug)]
    pub(super) struct Instance {
        pub unit: String,
        socket: PathBuf,
        pub targets: Vec<Target>,
    }

    pub fn discover() -> Services {
        let mut services = Services::default();
        if !Path::new("/run/systemd/system").is_dir() {
            if has_klipper_process() {
                services
                    .warnings
                    .push("Klipper runs outside a supported systemd service".into());
            }
            return services;
        }
        let units = Command::new("systemctl")
            .args([
                "list-units",
                "--type=service",
                "--state=running,activating,reloading",
                "--no-legend",
                "--plain",
                "--no-pager",
                "klipper*.service",
            ])
            .output();
        let units = match units {
            Ok(output) if output.status.success() => {
                String::from_utf8_lossy(&output.stdout).into_owned()
            }
            _ => {
                services
                    .warnings
                    .push("Could not read the running Klipper systemd units".into());
                return services;
            }
        };
        for unit in units
            .lines()
            .filter_map(|line| line.split_whitespace().next())
        {
            match instance(unit) {
                Ok(instance) => services.instances.push(instance),
                Err(error) => services.warnings.push(format!("{unit}: {error:#}")),
            }
        }
        // A nonstandard unit or a manually started Klipper process could share
        // this bus. A service name match alone does not grant maintenance access.
        let known_pids = services
            .instances
            .iter()
            .filter_map(|i| pid(&i.unit).ok())
            .collect::<Vec<_>>();
        if klipper_pids()
            .into_iter()
            .any(|pid| !known_pids.contains(&pid))
        {
            services
                .warnings
                .push("A running Klipper process could not be tied to a known service".into());
        }
        services
    }

    fn has_klipper_process() -> bool {
        !klipper_pids().is_empty()
    }

    fn klipper_pids() -> Vec<u32> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let pid = entry.file_name().to_str()?.parse().ok()?;
                let args = fs::read(entry.path().join("cmdline")).ok()?;
                args.split(|&byte| byte == 0)
                    .any(|arg| arg.ends_with(b"/klippy.py") || arg == b"klippy.py")
                    .then_some(pid)
            })
            .collect()
    }

    fn pid(unit: &str) -> Result<u32> {
        let output = Command::new("systemctl")
            .args(["show", "--property=MainPID", "--value", "--", unit])
            .output()?;
        ensure!(output.status.success(), "Could not read Klipper's MainPID");
        let pid = std::str::from_utf8(&output.stdout)?.trim().parse::<u32>()?;
        ensure!(pid != 0, "Klipper is still starting or stopping");
        Ok(pid)
    }

    fn instance(unit: &str) -> Result<Instance> {
        let pid = pid(unit)?;
        let cmdline = fs::read(format!("/proc/{pid}/cmdline"))?;
        let mut args = cmdline.split(|&byte| byte == 0);
        ensure!(
            args.any(|arg| arg.ends_with(b"/klippy.py") || arg == b"klippy.py"),
            "The main systemd process is not Klipper"
        );
        let mut socket = None;
        while let Some(arg) = args.next() {
            let address = match arg {
                b"-a" | b"--api-server" => args.next(),
                _ => arg
                    .strip_prefix(b"--api-server=")
                    .or_else(|| arg.strip_prefix(b"-a").filter(|p| p.starts_with(b"/"))),
            };
            if let Some(address) = address.filter(|bytes| !bytes.is_empty()) {
                socket = Some(PathBuf::from(std::ffi::OsStr::from_bytes(address)));
                break;
            }
        }
        let socket = socket.context("Klipper does not expose a local API socket")?;
        let socket = if socket.is_absolute() {
            socket
        } else {
            fs::read_link(format!("/proc/{pid}/cwd"))?.join(socket)
        };
        let data = api(
            &socket,
            "objects/query",
            json!({"objects":{"configfile":["settings"]}}),
        )?;
        let settings = data
            .pointer("/status/configfile/settings")
            .and_then(Value::as_object)
            .context("Klipper did not supply its effective configuration")?;
        let mut targets = Vec::new();
        for (name, value) in settings {
            if name != "mcu" && !name.starts_with("mcu ") {
                continue;
            }
            if let Some(uuid) = value.get("canbus_uuid").and_then(Value::as_str) {
                let iface = value
                    .get("canbus_interface")
                    .and_then(Value::as_str)
                    .unwrap_or("can0");
                targets.push(Target {
                    interface: iface.to_owned(),
                    uuid: uuid.trim().parse()?,
                    name: Some(name.to_string()),
                    application: Application::Configured,
                    bridge: false,
                });
            }
        }
        Ok(Instance {
            unit: unit.into(),
            socket,
            targets,
        })
    }

    fn api(socket: &Path, method: &str, params: Value) -> Result<Value> {
        let mut stream =
            UnixStream::connect(socket).context("Opening Klipper's local API socket")?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        serde_json::to_writer(
            &mut stream,
            &json!({"id":1,"method":method,"params":params}),
        )?;
        stream.write_all(&[3])?;
        let mut data = Vec::new();
        BufReader::new(stream.take(1024 * 1024)).read_until(3, &mut data)?;
        ensure!(
            data.pop() == Some(3),
            "Incomplete response from the Klipper API"
        );
        let mut reply: Value = serde_json::from_slice(&data)?;
        ensure!(
            reply["id"] == 1 && reply.get("result").is_some(),
            "Klipper API request failed"
        );
        Ok(reply["result"].take())
    }

    fn verify_idle(instance: &Instance) -> Result<()> {
        let list = api(&instance.socket, "objects/list", json!({}))?;
        let objects = list["objects"]
            .as_array()
            .context("Klipper did not list its status objects")?;
        let mut requested = json!({
            "idle_timeout":["state"], "webhooks":["state"], "toolhead":["print_time","estimated_print_time"]
        });
        let print_stats = objects.iter().any(|value| value == "print_stats");
        let pause_resume = objects.iter().any(|value| value == "pause_resume");
        if print_stats {
            requested["print_stats"] = json!(["state"]);
        }
        if pause_resume {
            requested["pause_resume"] = json!(["is_paused"]);
        }
        let data = api(
            &instance.socket,
            "objects/query",
            json!({"objects":requested}),
        )?;
        validate_idle(&data["status"], print_stats, pause_resume, &instance.unit)
    }

    fn validate_idle(
        status: &Value,
        print_stats: bool,
        pause_resume: bool,
        unit: &str,
    ) -> Result<()> {
        ensure!(
            status["webhooks"]["state"] == "ready"
                && matches!(
                    status["idle_timeout"]["state"].as_str(),
                    Some("Idle" | "Ready")
                ),
            "{unit} is busy or its idle state is unknown"
        );
        let motion = status["toolhead"]["print_time"]
            .as_f64()
            .zip(status["toolhead"]["estimated_print_time"].as_f64());
        ensure!(
            motion.is_some_and(|(queued, current)| queued <= current + 0.05),
            "{unit} has pending motion or its motion state is unknown"
        );
        ensure!(
            (!print_stats
                || matches!(
                    status["print_stats"]["state"].as_str(),
                    Some("standby" | "complete" | "cancelled" | "error")
                ))
                && (!pause_resume || status["pause_resume"]["is_paused"] == false),
            "{unit} has a running or paused print, or its print state is unknown"
        );
        Ok(())
    }

    #[test]
    fn verifies_motion_pause_and_print_from_the_same_status_snapshot() -> Result<()> {
        let mut status = json!({
            "webhooks":{"state":"ready"}, "idle_timeout":{"state":"Ready"},
            "toolhead":{"print_time":12.5,"estimated_print_time":12.8},
            "print_stats":{"state":"standby"}, "pause_resume":{"is_paused":false}
        });
        validate_idle(&status, true, true, "klipper.service")?;
        for state in ["printing", "paused", "unknown"] {
            status["print_stats"]["state"] = json!(state);
            assert!(validate_idle(&status, true, true, "klipper.service").is_err());
        }
        status["print_stats"]["state"] = json!("complete");
        status["pause_resume"]["is_paused"] = json!(true);
        assert!(validate_idle(&status, true, true, "klipper.service").is_err());
        status["pause_resume"]["is_paused"] = json!(false);
        status["toolhead"]["print_time"] = json!(14.0);
        assert!(validate_idle(&status, true, true, "klipper.service").is_err());
        Ok(())
    }

    fn change(unit: &str, operation: &str) -> Result<()> {
        let args = ["--no-ask-password", operation, "--", unit];
        let result = Command::new("systemctl")
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if result.status.success() {
            return Ok(());
        }
        if Command::new("sudo")
            .args(["-n", "systemctl"])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success())
        {
            return Ok(());
        }
        bail!("Could not {operation} {unit}. Check systemd permissions or use manual maintenance");
    }

    pub fn pause(instances: &[Instance], units: &[String]) -> Result<Paused> {
        let mut stopped = Vec::new();
        for unit in units {
            let result = instances
                .iter()
                .find(|instance| &instance.unit == unit)
                .context("Klipper unit selection changed")
                .and_then(|instance| {
                    let refreshed = self::instance(unit)?;
                    ensure!(
                        refreshed.socket == instance.socket
                            && refreshed.targets == instance.targets,
                        "Klipper's configuration changed; select the target again"
                    );
                    verify_idle(&refreshed)?;
                    change(unit, "stop")
                });
            if let Err(error) = result {
                let failures = restore(&stopped);
                if failures.is_empty() {
                    return Err(error);
                }
                bail!("{error:#}. Could not restore: {}", failures.join("; "));
            }
            stopped.push(unit.clone());
        }
        Ok(Paused { units: stopped })
    }

    pub fn restore(units: &[String]) -> Vec<String> {
        units
            .iter()
            .rev()
            .filter_map(|unit| change(unit, "start").err().map(|error| error.to_string()))
            .collect()
    }

    pub fn ready(units: &[String]) -> Option<bool> {
        if units.is_empty() {
            return None;
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if units.iter().all(|unit| {
                instance(unit)
                    .and_then(|inst| api(&inst.socket, "info", json!({})))
                    .is_ok_and(|data| data["state"] == "ready")
            }) {
                return Some(true);
            }
            if Instant::now() >= deadline {
                return Some(false);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}
