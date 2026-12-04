use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::flash::{Cancel, Progress};

use super::{Connection, Inventory, Report, Request, Target};

const VERSION: u32 = 1;
const MAX_SOURCE: u64 = 4 * 1024 * 1024;
#[cfg(target_os = "linux")]
const MAX_MESSAGE: u64 = 12 * 1024 * 1024;
pub const AGENT_ARGUMENT: &str = "--fff-katapult-agent";
pub const WORKER_ARGUMENT: &str = "--fff-katapult-worker";

#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u32,
    request: Action,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    List {
        connection: Connection,
        scan: bool,
    },
    Units {
        target: Option<Target>,
        connection: Connection,
        board: String,
        installing: bool,
    },
    Start {
        id: String,
        flash: Box<Upload>,
    },
    Status {
        id: String,
    },
    Cancel {
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Upload {
    request: Request,
    application: Payload,
    bootloader: Option<Payload>,
    config: Option<Payload>,
}

#[derive(Serialize, Deserialize)]
struct Payload {
    extension: String,
    sha256: String,
    data: String,
}

impl Payload {
    fn from_path(path: &Path) -> Result<Self> {
        let mut bytes = Vec::new();
        File::open(path)
            .with_context(|| format!("Opening {}", path.display()))?
            .take(MAX_SOURCE + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_SOURCE,
            "Firmware or build configuration is too large for the Katapult profiles"
        );
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("bin")
            .to_ascii_lowercase();
        let extension = if matches!(extension.as_str(), "bin" | "hex" | "elf") {
            extension
        } else {
            "bin".into()
        };
        Ok(Self {
            extension,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            data: STANDARD.encode(bytes),
        })
    }

    #[cfg(target_os = "linux")]
    fn write_to(self, folder: &Path, name: &str) -> Result<std::path::PathBuf> {
        ensure!(
            matches!(self.extension.as_str(), "bin" | "hex" | "elf"),
            "Unsupported remote image type"
        );
        let bytes = STANDARD.decode(self.data)?;
        ensure!(
            bytes.len() as u64 <= MAX_SOURCE
                && self.sha256 == format!("{:x}", Sha256::digest(&bytes)),
            "Uploaded file failed its size or SHA-256 check"
        );
        let path = folder.join(format!("{name}.{}", self.extension));
        std::fs::write(&path, bytes)?;
        Ok(path)
    }
}

#[derive(Serialize, Deserialize)]
struct Reply<T> {
    version: u32,
    result: Option<T>,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub id: String,
    pub progress: Option<Progress>,
    pub report: Option<Report>,
    pub error: Option<String>,
}

pub fn discover(host: &str, connection: &Connection, scan: bool) -> Result<Inventory> {
    call(
        host,
        Action::List {
            connection: connection.clone(),
            scan,
        },
    )
}

pub fn service_units(host: &str, request: &Request) -> Result<Vec<String>> {
    call(
        host,
        Action::Units {
            target: request.target.clone(),
            connection: request.connection.clone(),
            board: request.board.clone(),
            installing: request.install.is_some(),
        },
    )
}

pub fn status(host: &str, id: &str) -> Result<Status> {
    validate_id(id)?;
    call(host, Action::Status { id: id.into() })
}

pub fn flash(
    host: &str,
    request: Request,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<Report> {
    let application = Payload::from_path(&request.firmware)?;
    let bootloader = request
        .install
        .as_ref()
        .map(|install| Payload::from_path(&install.firmware))
        .transpose()?;
    let config = request
        .install
        .as_ref()
        .and_then(super::Install::config_path)
        .as_deref()
        .map(Payload::from_path)
        .transpose()?;
    let seed = tempfile::Builder::new().prefix("can-").tempfile()?;
    let id = seed
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .context("Generating Katapult job ID")?
        .to_owned();
    ensure!(
        !cancel.requested(),
        "Cancelled before submitting the remote update"
    );
    let acknowledgement = call::<Status>(
        host,
        Action::Start {
            id: id.clone(),
            flash: Box::new(Upload {
                request,
                application,
                bootloader,
                config,
            }),
        },
    );
    let status_hint = format!("Run fff can-status --host {host} {id} to check the original job");
    let mut last_error = acknowledgement.err();
    let mut cancel_sent = false;
    let mut last_progress: Option<(crate::flash::Stage, String, Option<f64>)> = None;
    let mut last_response = Instant::now();
    loop {
        let action = if cancel.requested() && !cancel_sent {
            Action::Cancel { id: id.clone() }
        } else {
            Action::Status { id: id.clone() }
        };
        let requesting_cancel = matches!(action, Action::Cancel { .. });
        match call::<Status>(host, action) {
            Ok(status) => {
                last_response = Instant::now();
                cancel_sent |= requesting_cancel;
                if let Some(report) = status.report {
                    return Ok(report);
                }
                if let Some(error) = status.error {
                    bail!("{error}");
                }
                if let Some(update) = status.progress {
                    let current = (update.stage, update.message.clone(), update.fraction);
                    if Some(&current) != last_progress.as_ref() {
                        progress(update);
                        last_progress = Some(current);
                    }
                }
            }
            Err(error) => {
                if last_response.elapsed() > Duration::from_secs(8) {
                    let error = last_error.take().unwrap_or(error);
                    return Err(error).context(status_hint);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(650));
    }
}

fn validate_host(host: &str) -> Result<()> {
    ensure!(
        !host.is_empty()
            && host.len() <= 255
            && !host.starts_with('-')
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]@".contains(&b)),
        "Use an OpenSSH host alias, hostname or user@hostname"
    );
    Ok(())
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.starts_with("can-")
            && (8..=32).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Invalid Katapult job ID"
    );
    Ok(())
}

fn call<T: DeserializeOwned>(host: &str, request: Action) -> Result<T> {
    validate_host(host)?;
    let mut child = Command::new("ssh")
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ServerAliveInterval=3",
            "-o",
            "ServerAliveCountMax=2",
            "--",
            host,
            "fff",
            AGENT_ARGUMENT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Starting OpenSSH. Install its client and configure the printer host in SSH")?;
    let sent = (|| -> Result<()> {
        let mut input = child.stdin.take().context("Opening the SSH input stream")?;
        serde_json::to_writer(
            &mut input,
            &Envelope {
                version: VERSION,
                request,
            },
        )?;
        input.flush()?;
        Ok(())
    })();
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "FFF on {host} did not respond. Verify the SSH host key, login and remote FFF installation. {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    sent?;
    let reply: Reply<T> = serde_json::from_slice(&output.stdout)
        .context("The remote FFF did not return a valid Katapult response")?;
    ensure!(
        reply.version == VERSION,
        "Update FFF on the client and printer host to compatible versions"
    );
    match (reply.result, reply.error) {
        (Some(result), None) => Ok(result),
        (_, Some(error)) => bail!("{error}"),
        _ => bail!("Remote FFF returned an incomplete response"),
    }
}

pub fn agent() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        server::agent()
    }
    #[cfg(not(target_os = "linux"))]
    {
        bail!("The FFF remote CAN worker requires a Linux printer host")
    }
}

pub fn worker(id: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        server::worker(id)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        bail!("The FFF remote CAN worker requires Linux")
    }
}

#[cfg(target_os = "linux")]
mod server {
    use super::*;
    use serde_json::Value;
    use std::{
        fs, io,
        os::unix::fs::{DirBuilderExt, PermissionsExt},
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };

    pub fn agent() -> Result<()> {
        let mut input = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_MESSAGE + 1)
            .read_to_end(&mut input)?;
        ensure!(
            input.len() as u64 <= MAX_MESSAGE,
            "Remote Katapult request is too large"
        );
        let result = serde_json::from_slice::<Envelope>(&input)
            .map_err(anyhow::Error::from)
            .and_then(|envelope| {
                ensure!(
                    envelope.version == VERSION,
                    "Remote Katapult protocol version differs from this FFF"
                );
                execute(envelope.request)
            });
        let result = match result {
            Ok(result) => Reply {
                version: VERSION,
                result: Some(result),
                error: None,
            },
            Err(error) => Reply {
                version: VERSION,
                result: None,
                error: Some(format!("{error:#}")),
            },
        };
        serde_json::to_writer(io::stdout().lock(), &result)?;
        Ok(())
    }

    fn execute(request: Action) -> Result<Value> {
        Ok(match request {
            Action::List { connection, scan } => {
                serde_json::to_value(super::super::discover(&connection, scan)?)?
            }
            Action::Units {
                target,
                connection,
                board,
                installing,
            } => {
                let request = Request {
                    firmware: PathBuf::new(),
                    offset: None,
                    target,
                    connection,
                    board,
                    allow_stop: false,
                    approved_units: None,
                    install: installing.then(|| super::super::Install {
                        firmware: PathBuf::new(),
                        config: None,
                        device: None,
                        confirmed: false,
                        allow_unconfirmed_build: false,
                    }),
                    wait_seconds: 0,
                };
                serde_json::to_value(super::super::service_units(&request)?)?
            }
            Action::Start { id, flash } => serde_json::to_value(submit(&id, *flash)?)?,
            Action::Status { id } => serde_json::to_value(status(&id)?)?,
            Action::Cancel { id } => {
                let folder = job(&id)?;
                ensure!(folder.is_dir(), "No remote Katapult job {id}");
                fs::write(folder.join("cancel"), [])?;
                serde_json::to_value(status(&id)?)?
            }
        })
    }

    fn job(id: &str) -> Result<PathBuf> {
        validate_id(id)?;
        Ok(crate::aliases::configuration_root()?
            .join("afk")
            .join("can-jobs")
            .join(id))
    }

    fn unit_name(id: &str) -> String {
        format!("fff-katapult-{id}.service")
    }

    fn submit(id: &str, upload: Upload) -> Result<Status> {
        let folder = job(id)?;
        ensure!(
            upload.request.wait_seconds > 0 && upload.request.wait_seconds <= 600,
            "Invalid wait for Katapult"
        );
        ensure!(
            !folder.exists(),
            "A job with this ID already exists. Read its status"
        );
        // The user manager must remain alive if sshd loses its last session.
        // SAFETY: geteuid has no pointers or preconditions.
        let uid = unsafe { libc::geteuid() }.to_string();
        let linger = Command::new("loginctl")
            .args(["show-user", "-p", "Linger", "--value", &uid])
            .output()?;
        ensure!(
            linger.status.success() && String::from_utf8_lossy(&linger.stdout).trim() == "yes",
            "Enable systemd user lingering for the SSH account so firmware writes survive disconnects (loginctl enable-linger USER)"
        );
        fs::create_dir_all(folder.parent().context("Missing job directory")?)?;
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
        let result = (|| -> Result<()> {
            let mut request = upload.request;
            request.firmware = upload.application.write_to(&folder, "application")?;
            if let Some(install) = request.install.as_mut() {
                install.firmware = upload
                    .bootloader
                    .context("Missing remote Katapult image")?
                    .write_to(&folder, "katapult")?;
                install.config = upload
                    .config
                    .map(|file| file.write_to(&folder, "katapult-config"))
                    .transpose()?;
            }
            super::super::preview(&request)?;
            write_json(&folder, "request.json", &request)?;
            let executable = std::env::current_exe()?
                .to_string_lossy()
                .replace('$', "$$");
            let config = crate::aliases::configuration_root()?
                .to_string_lossy()
                .replace('$', "$$");
            let unit = unit_name(id);
            let launched = Command::new("systemd-run")
                .args([
                    "--user",
                    "--quiet",
                    "--collect",
                    "--property=Type=exec",
                    "--unit",
                    &unit,
                    "--setenv",
                    &format!("XDG_CONFIG_HOME={config}"),
                    "--",
                    &executable,
                    WORKER_ARGUMENT,
                    id,
                ])
                .stdin(Stdio::null())
                .output()?;
            ensure!(
                launched.status.success(),
                "Could not start the remote systemd user job: {}",
                String::from_utf8_lossy(&launched.stderr).trim()
            );
            Ok(())
        })();
        if let Err(error) = result {
            write_json(&folder, "error.json", &format!("{error:#}"))?;
        }
        status(id)
    }

    pub fn worker(id: &str) -> Result<()> {
        let folder = job(id)?;
        let settings: Request =
            read_json(&folder, "request.json")?.context("Remote Katapult job has no request")?;
        let cancel = Cancel::default();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    if folder.join("cancel").is_file() {
                        cancel.request();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            let report = super::super::flash(settings, &cancel, |progress| {
                let _ = write_json(&folder, "progress.json", &progress);
            });
            done.store(true, Ordering::Relaxed);
            write_json(&folder, "report.json", &report)?;
            for name in [
                "application.bin",
                "application.hex",
                "application.elf",
                "katapult.bin",
                "katapult.hex",
                "katapult.elf",
                "katapult-config.bin",
            ] {
                let _ = fs::remove_file(folder.join(name));
            }
            Ok(())
        })
    }

    fn status(id: &str) -> Result<Status> {
        let folder = job(id)?;
        ensure!(folder.is_dir(), "No remote Katapult job {id}");
        let mut result = Status {
            id: id.into(),
            progress: read_json(&folder, "progress.json")?,
            report: read_json(&folder, "report.json")?,
            error: read_json(&folder, "error.json")?,
        };
        if result.report.is_none() && result.error.is_none() {
            let state = Command::new("systemctl")
                .args(["--user", "is-active", &unit_name(id)])
                .output()?;
            if !matches!(
                String::from_utf8_lossy(&state.stdout).trim(),
                "active" | "activating"
            ) {
                result.report = read_json(&folder, "report.json")?;
                if result.report.is_none() {
                    result.error = Some("The remote job exited without a report. Check the target and Klipper service before retrying".into());
                }
            }
        }
        Ok(result)
    }

    fn read_json<T: DeserializeOwned>(folder: &Path, name: &str) -> Result<Option<T>> {
        match File::open(folder.join(name)) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn write_json(folder: &Path, name: &str, value: &impl Serialize) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(file.as_file_mut(), value)?;
        file.as_file().sync_all()?;
        file.persist(folder.join(name))?;
        Ok(())
    }
}
