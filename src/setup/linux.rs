use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

use super::{Options, Step, ask};
use crate::{
    cli::progress::Bar,
    flash::{Progress, Stage},
};

const RULES_PATH: &str = "/etc/udev/rules.d/70-fff.rules";
const USB_GROUP: &str = "fff-usb";
const REFERENCE_PROBES: &[(u16, u16)] = &[
    (0x2e8a, 0x000c), // Raspberry Pi Debug Probe
    (0x0d28, 0x0204), // DAPLink
    (0x0483, 0x3748),
    (0x0483, 0x374b),
    (0x0483, 0x374e),
    (0x0483, 0x374f),
    (0x03eb, 0xc8b4), // AVRISP mkII
    (0x16c0, 0x05dc), // USBasp
];

fn rules() -> String {
    let ids: std::collections::BTreeSet<_> = crate::boards::all()
        .iter()
        .flat_map(|board| board.usb.iter().chain(&board.boot_usb))
        .filter(|id| id.product.is_none())
        .map(|id| (id.vid, id.pid))
        .chain(
            crate::devices::USB_SERIAL_BRIDGES
                .iter()
                .map(|&(vid, pid, _)| (vid, pid)),
        )
        .chain(REFERENCE_PROBES.iter().copied())
        .chain(crate::usb_name::DFU_IDS)
        .collect();
    let mut rules = "# Managed by fff setup. Reconnect devices after changes.\n".to_owned();
    use std::fmt::Write as _;
    for (vid, pid) in ids {
        let _ = writeln!(
            rules,
            "SUBSYSTEM==\"tty\", ATTRS{{idVendor}}==\"{vid:04x}\", ATTRS{{idProduct}}==\"{pid:04x}\", TAG+=\"uaccess\""
        );
        let _ = writeln!(
            rules,
            "SUBSYSTEM==\"usb\", ENV{{DEVTYPE}}==\"usb_device\", ATTR{{idVendor}}==\"{vid:04x}\", ATTR{{idProduct}}==\"{pid:04x}\", GROUP=\"{USB_GROUP}\", MODE=\"0660\", TAG+=\"uaccess\""
        );
        if REFERENCE_PROBES.contains(&(vid, pid)) {
            let _ = writeln!(
                rules,
                "SUBSYSTEM==\"hidraw\", ATTRS{{idVendor}}==\"{vid:04x}\", ATTRS{{idProduct}}==\"{pid:04x}\", GROUP=\"{USB_GROUP}\", MODE=\"0660\", TAG+=\"uaccess\""
            );
        }
    }
    // These runtime USB IDs are shared with other firmware. Match the USB product as well.
    for (vid, pid, product) in [
        (0x1209, 0x0001, "FFF *Blink"),
        (0x1209, 0x0001, "FFF 16U2 Loader"),
        (0x2e8a, 0x000a, "Pico SSR Control"),
    ] {
        let _ = writeln!(
            rules,
            "SUBSYSTEM==\"usb\", ENV{{DEVTYPE}}==\"usb_device\", ATTR{{idVendor}}==\"{vid:04x}\", ATTR{{idProduct}}==\"{pid:04x}\", ATTR{{product}}==\"{product}\", GROUP=\"{USB_GROUP}\", MODE=\"0660\", TAG+=\"uaccess\""
        );
    }
    // EEPROM names can change. Scope serial access by the three bridge releases.
    for model in &crate::usb_name::fff::MODELS {
        let _ = writeln!(
            rules,
            "SUBSYSTEM==\"tty\", ATTRS{{idVendor}}==\"1209\", ATTRS{{idProduct}}==\"0001\", ATTRS{{bcdDevice}}==\"16{:02x}\", TAG+=\"uaccess\"",
            model.id
        );
    }
    rules
}

fn groups(user: Option<&str>) -> Result<String> {
    let mut command = Command::new("/usr/bin/id");
    command.arg("-Gn").args(user);
    let result = command
        .output()
        .context("Could not check the account's Linux groups")?;
    ensure!(
        result.status.success(),
        "Could not read the Linux groups for {}",
        user.unwrap_or("this session")
    );
    Ok(String::from_utf8(result.stdout)?)
}

fn account(options: &Options) -> Result<String> {
    let name = options.user.clone().or_else(|| {
        // sudo carries the original account for root-initiated unattended setup.
        (unsafe { libc::geteuid() } == 0)
            .then(|| std::env::var("SUDO_USER").ok())
            .flatten()
    });
    let name = match name {
        Some(name) => name,
        None => {
            let output = Command::new("/usr/bin/id").arg("-un").output()?;
            ensure!(
                output.status.success(),
                "Could not identify the Linux account"
            );
            String::from_utf8(output.stdout)?.trim().to_owned()
        }
    };
    ensure!(
        !name.is_empty()
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$')),
        "Invalid Linux account name"
    );
    Ok(name)
}

fn serial_group() -> Option<&'static str> {
    ["dialout", "uucp"].into_iter().find(|group| {
        Command::new("/usr/bin/getent")
            .args(["group", group])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

pub(super) fn configure(options: &Options, interactive: bool, progress: &Bar) -> Result<Vec<Step>> {
    let user = account(options)?;
    let serial = serial_group();
    let expected = rules();
    let entitlement = groups(Some(&user))?;
    let required = [Some(USB_GROUP), serial];
    let missing: Vec<_> = required
        .into_iter()
        .flatten()
        .filter(|name| !entitlement.split_whitespace().any(|group| group == *name))
        .collect();
    let rules_current = fs::read_to_string(RULES_PATH).is_ok_and(|contents| contents == expected);
    if rules_current && missing.is_empty() {
        let effective = groups(None)?;
        let refresh = required
            .into_iter()
            .flatten()
            .any(|name| !effective.split_whitespace().any(|group| group == name));
        let message = if refresh {
            "Permissions are configured. Start a new login or SSH session to load group membership."
        } else {
            "Scoped USB and serial permissions are configured."
        };
        return Ok(vec![Step::new(
            "linux-permissions",
            if refresh { "login_required" } else { "ready" },
            message,
        )]);
    }
    let changes = format!(
        "Install FFF's device-specific udev rules at {RULES_PATH} and configure {} for {user}.",
        required
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ")
    );
    if options.check || (!interactive && !options.yes) {
        return Ok(vec![Step::new(
            "linux-permissions",
            "setup_required",
            format!("{changes} Run fff setup interactively or pass --yes."),
        )]);
    }
    if !options.yes
        && !progress.suspend(|| {
            ask(
                &changes,
                "Configure device permissions with administrator privileges",
            )
        })?
    {
        return Ok(vec![Step::new("linux-permissions", "declined", changes)]);
    }
    ensure!(
        user != "root",
        "Select the regular account with fff setup --user ACCOUNT"
    );
    let using_sudo = unsafe { libc::geteuid() } != 0;
    let mut command = if !using_sudo {
        Command::new("/bin/sh")
    } else {
        let mut command = Command::new("/usr/bin/sudo");
        if options.unattended {
            command.arg("-n");
        }
        command.args(["--", "/bin/sh"]);
        command
    };
    progress.update(Progress {
        stage: Stage::Writing,
        message: "Configuring Linux device permissions".into(),
        fraction: None,
    });
    let sudo_can_prompt = using_sudo && !options.unattended;
    let mut apply = || -> Result<_> {
        let mut child = command
            .args([
                "-eu",
                "-c",
                include_str!("../../resources/setup-linux.sh"),
                "fff-setup",
                &user,
                serial.unwrap_or(""),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(if sudo_can_prompt {
                Stdio::inherit()
            } else {
                Stdio::piped()
            })
            .spawn()
            .context("Could not start Linux setup. Use sudo or run as root with --user ACCOUNT")?;
        let written = child
            .stdin
            .take()
            .context("Could not send udev rules")?
            .write_all(expected.as_bytes());
        Ok((child.wait_with_output()?, written))
    };
    let (output, written) = if sudo_can_prompt {
        progress.suspend(apply)?
    } else {
        apply()?
    };
    if !output.status.success() {
        let mut message = format!("Linux permission setup failed ({}).", output.status);
        let detail = String::from_utf8_lossy(&output.stderr);
        if !detail.trim().is_empty() {
            message.push_str(&format!("\n{}", detail.trim()));
        }
        if options.unattended && using_sudo {
            message
                .push_str("\nRun with administrator privileges or configure non-interactive sudo.");
        }
        anyhow::bail!("{message}");
    }
    written?;
    ensure!(
        Path::new(RULES_PATH).is_file(),
        "The FFF udev rules were not installed"
    );
    Ok(vec![Step::new(
        "linux-permissions",
        "configured",
        "Reconnect the device and start a new login or SSH session to load group membership.",
    )])
}

/// A fresh supplementary-group set is needed in headless sessions. Replace the
/// CLI process only after setup, then drop privileges before running its command.
pub(super) fn resume_with_groups(device: &crate::devices::Device, interactive: bool) -> Result<()> {
    use std::os::unix::process::CommandExt;
    if unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    let configured = groups(Some(&account(&Options::default())?))?;
    let effective = groups(None)?;
    if configured
        .split_whitespace()
        .all(|group| effective.split_whitespace().any(|current| current == group))
    {
        return Ok(());
    }
    ensure!(
        interactive,
        "Group membership changed. Start a new login session and repeat this command."
    );
    ensure!(
        std::env::args_os().len() > 1,
        "Device permissions were configured. Restart FFF from a fresh login session to load group membership."
    );
    let executable = std::env::current_exe()?;
    let mut command = Command::new("/usr/bin/sudo");
    command
        .arg("--")
        .arg(executable)
        .arg("--fff-refresh-groups")
        .arg(unsafe { libc::getuid() }.to_string())
        .arg(&device.id)
        .arg(&device.attachment)
        .arg(
            device
                .ports
                .first()
                .filter(|_| device.ports.len() == 1)
                .map(|path| path.as_os_str())
                .unwrap_or_default(),
        )
        .arg("--")
        .args(std::env::args_os().skip(1));
    Err(command.exec())
        .context("Could not resume FFF with refreshed groups; start a new login session")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_scoped_and_allow_headless_access() {
        let rules = rules();
        assert!(
            rules
                .contains("ATTR{idVendor}==\"03eb\", ATTR{idProduct}==\"2fef\", GROUP=\"fff-usb\"")
        );
        assert!(rules.contains(
            "ATTR{idVendor}==\"2e8a\", ATTR{idProduct}==\"0003\", GROUP=\"fff-usb\", MODE=\"0660\""
        ));
        assert!(rules.contains(
            "SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"2e8a\", ATTRS{idProduct}==\"000c\""
        ));
        assert!(!rules.contains("0666"));
        assert!(
            rules
                .lines()
                .filter(|line| line.contains("\"1209\""))
                .all(|line| line.contains("ATTR{product}") || line.contains("ATTRS{bcdDevice}"))
        );
    }

    #[test]
    fn pico_ssr_rule_is_limited_to_its_usb_product() {
        let rules = rules();
        let matching_rules: Vec<_> = rules
            .lines()
            .filter(|line| line.contains("\"2e8a\"") && line.contains("\"000a\""))
            .collect();
        assert_eq!(
            matching_rules,
            [concat!(
                "SUBSYSTEM==\"usb\", ENV{DEVTYPE}==\"usb_device\", ",
                "ATTR{idVendor}==\"2e8a\", ATTR{idProduct}==\"000a\", ",
                "ATTR{product}==\"Pico SSR Control\", GROUP=\"fff-usb\", MODE=\"0660\", TAG+=\"uaccess\""
            )]
        );
    }
}
