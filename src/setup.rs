use std::{
    fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::Serialize;

use crate::{cli::progress::Bar, devices::Device};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Args, Default)]
pub(crate) struct Options {
    /// Prepare all available supported packages and permissions, even without attached boards.
    #[arg(long)]
    pub prepare_all: bool,
    /// Show the setup plan without configuring the host.
    #[arg(long, conflicts_with = "yes")]
    pub check: bool,
    /// Use embedded and local packages only.
    #[arg(long, conflicts_with = "allow_download")]
    pub offline: bool,
    /// Confirm the setup plan in scripts.
    #[arg(long)]
    pub yes: bool,
    /// Permit listed official driver downloads in a non-interactive setup.
    #[arg(long)]
    pub allow_download: bool,
    /// Supply a validated local Windows driver package as ID=PATH.
    #[arg(long = "package", value_name = "ID=PATH", value_parser = local_package)]
    pub packages: Vec<(String, PathBuf)>,
    /// Account to provision when running Linux setup as root.
    #[arg(long, value_name = "ACCOUNT")]
    pub user: Option<String>,
    #[arg(skip)]
    pub unattended: bool,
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
    let mut stderr = io::stderr().lock();
    writeln!(stderr, "{description}\n{action}? [y/N] ")?;
    stderr.flush()?;
    drop(stderr);
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    Ok(matches!(
        reply.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "j" | "ja"
    ))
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
    let steps = vec![Step::new(
        "macos-usb",
        "system_managed",
        "macOS manages built-in USB access. Approve a new USB accessory if macOS asks. For a USB-UART bridge with no serial port, verify the adapter driver with its manufacturer.",
    )];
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
    progress.finish(report.as_ref().is_ok_and(|report| !report.failed()));
    eprintln!("{}", report?.text(false));
    Ok(())
}
