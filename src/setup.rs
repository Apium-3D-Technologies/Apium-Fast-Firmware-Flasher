use std::{
    fs,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::Serialize;

use crate::{cli::progress::Bar, devices::Device};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(windows)]
pub(crate) use windows::system_directory;

#[derive(Args, Default)]
pub(crate) struct Options {
    /// Prepare all available supported packages and permissions, even without attached boards.
    #[arg(long)]
    pub prepare_all: bool,
    /// Show the setup plan without configuring the host.
    #[arg(long, conflicts_with = "yes")]
    pub check: bool,
    /// Confirm the setup plan in scripts.
    #[arg(long)]
    pub yes: bool,
    /// Allow setup to download missing official drivers. By default, use local packages only.
    #[cfg_attr(not(any(windows, target_os = "macos")), arg(hide_short_help = true))]
    #[arg(long)]
    allow_download: bool,
    /// Supply a validated local Windows driver package as ID=PATH.
    #[cfg_attr(not(windows), arg(hide_short_help = true))]
    #[arg(long = "package", value_name = "ID=PATH", value_parser = local_package)]
    pub packages: Vec<(String, PathBuf)>,
    /// Account to provision when running Linux setup as root.
    #[cfg_attr(not(target_os = "linux"), arg(hide_short_help = true))]
    #[arg(long, value_name = "ACCOUNT")]
    pub user: Option<String>,
    #[arg(skip)]
    pub unattended: bool,
}

impl Options {
    fn for_repair(interactive: bool) -> Self {
        Self {
            yes: true,
            unattended: !interactive,
            ..Self::default()
        }
    }

    #[cfg(any(windows, target_os = "macos", test))]
    fn downloads_allowed(&self) -> bool {
        self.allow_download && !self.check
    }
}

fn local_package(value: &str) -> Result<(String, PathBuf), String> {
    let (id, path) = value.split_once('=').ok_or("Expected ID=PATH")?;
    if id.is_empty() || path.is_empty() {
        return Err("Both package ID and path are required".into());
    }
    Ok((id.into(), path.into()))
}

#[derive(Debug, Serialize)]
pub(crate) struct Step {
    id: &'static str,
    status: &'static str,
    message: String,
}

impl Step {
    fn new(id: &'static str, status: &'static str, message: impl Into<String>) -> Self {
        Self {
            id,
            status,
            message: message.into(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Report {
    platform: &'static str,
    steps: Vec<Step>,
    devices: Vec<Device>,
    warnings: Vec<String>,
}

impl Report {
    pub(crate) fn failed(&self) -> bool {
        self.steps.iter().any(|step| step.status == "failed")
    }

    pub(crate) fn text(&self, concise: bool) -> String {
        if concise {
            return self
                .steps
                .iter()
                .map(|step| {
                    if matches!(step.status, "ready" | "configured" | "present") {
                        format!("{}: {}", step.id, step.status)
                    } else {
                        format!("{}: {}", step.id, step.message)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        let mut lines = vec![format!("Host setup ({})", self.platform)];
        lines.extend(
            self.steps
                .iter()
                .map(|step| format!("{} · {} · {}", step.id, step.status, step.message)),
        );
        for device in &self.devices {
            lines.extend(
                device
                    .access
                    .iter()
                    .map(|issue| format!("{} · {}", device.name, issue.message)),
            );
        }
        lines.extend(self.warnings.iter().cloned());
        lines.join("\n")
    }
}

pub(crate) fn ask(description: &str, action: &str) -> Result<bool> {
    crate::cli::prompt::ask(description, action)
}

pub(crate) fn run(options: Options, interactive: bool, progress: &Bar) -> Result<Report> {
    ensure!(
        cfg!(target_os = "linux") || options.user.is_none(),
        "--user is specific to Linux setup"
    );
    ensure!(
        cfg!(target_os = "windows") || options.packages.is_empty(),
        "--package is specific to Windows setup"
    );
    let (before, mut warnings) = crate::devices::scan_with_diagnostics().unwrap_or_else(|error| {
        (
            Vec::new(),
            vec![format!("Could not inspect attached devices: {error:#}")],
        )
    });
    #[cfg(target_os = "windows")]
    let steps = windows::configure(&options, interactive, &before, progress)?;
    #[cfg(target_os = "linux")]
    let steps = {
        let attached = before.iter().any(crate::cli::relevant);
        let mut steps = Vec::new();
        if options.prepare_all || options.check || options.user.is_some() || attached {
            steps = linux::configure(&options, interactive, progress)?;
        }
        if !attached {
            steps.push(Step::new("devices", "no_target", "No supported device is attached. Use fff setup --prepare-all to provision USB access before connecting boards."));
        }
        steps
    };
    #[cfg(target_os = "macos")]
    let steps = macos::configure(&options, interactive, &before, progress)?;
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let steps = vec![Step::new(
        "device-access",
        "unsupported",
        "Host setup is unavailable on this operating system.",
    )];
    let devices = if options.check {
        before
    } else {
        match crate::devices::scan_with_diagnostics() {
            Ok((devices, current_warnings)) => {
                warnings = current_warnings;
                devices
            }
            Err(error) => {
                warnings.push(format!("Could not recheck attached devices: {error:#}"));
                before
            }
        }
    };
    let report = Report {
        platform: std::env::consts::OS,
        steps,
        devices: devices
            .into_iter()
            .filter(|device| !device.access.is_empty())
            .collect(),
        warnings,
    };
    if !options.check
        && !report.failed()
        && report.devices.is_empty()
        && !report.steps.iter().any(|step| {
            matches!(
                step.status,
                "manual_action"
                    | "setup_required"
                    | "login_required"
                    | "declined"
                    | "restart_required"
            )
        })
        && (interactive || options.yes)
        && let Err(error) = onboarding_marker().and_then(|marker| record_offer(&marker))
    {
        progress.suspend(|| eprintln!("fff: Could not save the setup preference: {error:#}"));
    }
    Ok(report)
}

fn onboarding_marker() -> Result<PathBuf> {
    Ok(crate::aliases::configuration_root()?
        .join("fff")
        .join("setup-offered-v1"))
}

fn record_offer(marker: &Path) -> Result<()> {
    let directory = marker
        .parent()
        .context("Setup state has no parent directory")?;
    fs::create_dir_all(directory)?;
    let file = tempfile::NamedTempFile::new_in(directory)?;
    match file.persist_noclobber(marker) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn offer() -> Result<()> {
    let marker = onboarding_marker()?;
    if marker.is_file() {
        return Ok(());
    }
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    let mut progress = Bar::start("Checking host setup", true);
    let report = run(Options::default(), interactive, &progress);
    progress.finish();
    eprintln!("{}", report?.text(false));
    Ok(())
}

static INTERACTIVE_REPAIR: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(crate) fn set_interactive_repair(interactive: bool) {
    let _ = INTERACTIVE_REPAIR.set(interactive);
}

/// Active operations alone may repair host access. Discovery and previews never call this.
pub(crate) fn prepare_active(device: &Device) -> Result<Device> {
    use crate::devices::AccessReason;
    let repairable = device.access.iter().any(|issue| {
        (!cfg!(target_os = "linux") || issue.transport != crate::devices::AccessTransport::Uf2Drive)
            && matches!(
                issue.reason,
                AccessReason::DriverMissing
                    | AccessReason::PermissionDenied
                    | AccessReason::SerialUnavailable
            )
    });
    if !repairable {
        return Ok(device.clone());
    }
    let result = crate::cli::progress::suspend_active(|| repair_active(device));
    #[cfg(target_os = "linux")]
    if let Some(issue) = device.access.iter().find(|issue| {
        issue.reason == AccessReason::PermissionDenied
            && issue.transport != crate::devices::AccessTransport::Uf2Drive
    }) {
        return result.context(issue.clone());
    }
    result
}

fn repair_active(device: &Device) -> Result<Device> {
    use crate::devices::AccessReason;
    let interactive = INTERACTIVE_REPAIR.get().copied().unwrap_or_else(|| {
        io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal()
    });
    let progress = Bar::default();
    let options = Options::for_repair(interactive);
    #[cfg(target_os = "windows")]
    let steps = windows::configure(
        &options,
        interactive,
        std::slice::from_ref(device),
        &progress,
    )?;
    #[cfg(target_os = "linux")]
    let steps = {
        ensure!(
            interactive || unsafe { libc::geteuid() } == 0,
            "USB access needs setup. Run: sudo fff setup --yes --user $(id -un). Then repeat this command."
        );
        let steps = linux::configure(&options, interactive, &progress)?;
        linux::resume_with_groups(device, interactive)?;
        steps
    };
    #[cfg(target_os = "macos")]
    let steps = macos::configure(
        &options,
        interactive,
        std::slice::from_ref(device),
        &progress,
    )?;
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let steps: Vec<Step> = Vec::new();
    ensure!(
        !steps.iter().any(|step| step.status == "failed"),
        "Host access setup failed: {}",
        steps
            .iter()
            .map(|step| step.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    ensure!(
        steps
            .iter()
            .any(|step| matches!(step.status, "configured" | "present" | "ready")),
        "No automatic access repair is available. {} Run fff setup --check for the affected interface and installation command.",
        steps
            .iter()
            .map(|step| step.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let snapshot = crate::devices::scan()?;
        let matching: Vec<_> = snapshot
            .iter()
            .filter(|current| device.same_attachment(current))
            .collect();
        if let [current] = matching.as_slice()
            && current.access.iter().all(|issue| {
                (cfg!(target_os = "linux")
                    && issue.transport == crate::devices::AccessTransport::Uf2Drive)
                    || !matches!(
                        issue.reason,
                        AccessReason::DriverMissing
                            | AccessReason::PermissionDenied
                            | AccessReason::SerialUnavailable
                    )
            })
        {
            let mut current = (*current).clone();
            if device.ports.len() == 1 && current.ports.contains(&device.ports[0]) {
                current.ports.clone_from(&device.ports);
            }
            return Ok(current);
        }
        if std::time::Instant::now() >= deadline
            || (cfg!(target_os = "linux") && steps.iter().all(|step| step.status == "ready"))
        {
            break;
        }
        std::thread::sleep(crate::devices::POLL_INTERVAL);
    }
    anyhow::bail!(
        "Host access is still unavailable for {}. {} Run fff setup --check for details.",
        device.name,
        steps
            .iter()
            .map(|step| step.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    )
}

pub(crate) fn has_winusb_helper() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::has_winusb_helper()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_setup_can_download_drivers() {
        assert!(!Options::default().downloads_allowed());
        for interactive in [true, false] {
            assert!(!Options::for_repair(interactive).downloads_allowed());
        }
        let mut setup = Options {
            yes: true,
            unattended: true,
            ..Options::default()
        };
        assert!(!setup.downloads_allowed());
        setup.allow_download = true;
        assert!(setup.downloads_allowed());
        setup.check = true;
        assert!(!setup.downloads_allowed());
    }
}
