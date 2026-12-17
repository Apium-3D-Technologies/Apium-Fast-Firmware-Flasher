use super::*;
use crate::katapult::{self, Connection, Install, Inventory, Request, Target, Uuid, remote};
use anyhow::Context;

impl CanArgs {
    pub(super) fn enabled(&self) -> bool {
        self.can
            || self.host.is_some()
            || self.can_interface.is_some()
            || self.can_bitrate.is_some()
            || self.maintenance
    }

    fn connection(&self) -> Connection {
        Connection {
            interface: self.can_interface.clone(),
            bitrate: self.can_bitrate,
            maintenance: self.maintenance,
        }
    }

    fn discover(&self, scan: bool) -> Result<Inventory> {
        let connection = self.connection();
        if let Some(host) = &self.host {
            remote::discover(host, &connection, scan)
        } else {
            katapult::discover(&connection, scan)
        }
    }
}

pub(super) fn list(args: &CanArgs) -> Result<Output, Error> {
    let inventory = args
        .discover(true)
        .map_err(|error| Error::from_anyhow(3, error))?;
    let mut lines = inventory
        .targets
        .iter()
        .map(|target| format!("{} · {}", target.id(), target.label()))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        lines.push("No Klipper CAN targets were identified.".into());
    }
    for interface in &inventory.interfaces {
        lines.push(format!(
            "{}{}",
            interface.label,
            if interface.up {
                ""
            } else {
                " (interface down)"
            }
        ));
    }
    if inventory.interfaces.is_empty() {
        lines.push(
            "Connect a USB-CAN adapter or configure SocketCAN on the Linux printer host.".into(),
        );
    }
    lines.extend(inventory.warnings.iter().cloned());
    Ok(Output::new(inventory, lines.join("\n")))
}

pub(super) fn status(host: &str, id: &str) -> Result<Output, Error> {
    let status = remote::status(host, id).map_err(|error| Error::from_anyhow(3, error))?;
    let text = if let Some(report) = &status.report {
        report.summary()
    } else if let Some(message) = &status.error {
        message.clone()
    } else if let Some(progress) = &status.progress {
        progress.message.clone()
    } else {
        "Waiting for the remote Katapult job".into()
    };
    if status.error.is_some()
        || status
            .report
            .as_ref()
            .is_some_and(|report| report.error.is_some())
    {
        return Err(Error {
            code: 4,
            message: text,
            details: Some(json!(status)),
        });
    }
    Ok(Output::new(status, text))
}

pub(super) fn restore(
    path: &std::path::Path,
    device: Option<&str>,
    yes: bool,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    if !yes && !options.can_prompt() {
        return Err(Error::new(
            2,
            "Stopping Klipper and restoring the original bootloader requires explicit --yes",
        ));
    }
    if !yes {
        confirm(
            options,
            progress,
            "Stop Klipper and disconnect heaters and motors. Restoring the backup overwrites the boot region of the original board.",
            "Restore boot region",
        )?;
    }
    let cancel = interruptible()?;
    let (uuid, prior) =
        katapult::restore_boot_backup(path, device, &cancel, |p| progress.update(p))
            .map_err(|error| Error::from_anyhow(if cancel.requested() { 130 } else { 4 }, error))?;
    Ok(Output::new(
        json!({"uuid": uuid, "previous_boot_region": prior}),
        format!(
            "Restored and verified the boot region on {uuid}.\nPrevious boot region: {}",
            prior.display()
        ),
    ))
}

fn id_parts(id: &str) -> Result<(&str, Uuid)> {
    let (interface, uuid) = id
        .strip_prefix("can:")
        .and_then(|id| id.rsplit_once(':'))
        .filter(|(interface, _)| !interface.is_empty())
        .context("Use the full CAN device ID shown by fff list --can")?;
    Ok((interface, uuid.parse()?))
}

pub(super) fn save_alias(name: &str, id: &str, host: Option<String>) -> Result<Output> {
    let (interface, uuid) = id_parts(id)?;
    let endpoint = CanArgs {
        can_interface: Some(interface.into()),
        host: host.clone(),
        ..Default::default()
    };
    let target = katapult::explicit_target(&endpoint.discover(false)?, uuid)?;
    aliases::set_can(name, host.clone(), &target)?;
    Ok(Output::new(
        json!({"name": name, "host": host, "device": target.id()}),
        format!("Saved {name} for {}", target.label()),
    ))
}

pub(super) fn route(args: &mut FlashArgs) -> Result<bool, Error> {
    let result = (|| -> Result<bool> {
        let selection = args
            .selector
            .device
            .as_deref()
            .or(args.selector.target.as_deref());
        if let Some(id) = selection.filter(|id| id.starts_with("can:")) {
            let (interface, uuid) = id_parts(id)?;
            set_selection(args, None, interface.to_owned(), uuid)?;
            args.selector.device = None;
            args.selector.target = None;
        } else if let Some(name) = args
            .selector
            .alias
            .as_deref()
            // As with local targets, a COM port takes precedence over an alias.
            .or(args
                .selector
                .target
                .as_deref()
                .filter(|name| info_target::com_port(name).is_none()))
            && let Some(aliases::Binding::Can {
                host,
                interface,
                uuid,
            }) = aliases::load()?.aliases.remove(name)
        {
            set_selection(args, Some(host), interface, uuid)?;
            args.selector.alias = None;
            args.selector.target = None;
        }
        Ok(args.can.enabled()
            || args.can_uuid.is_some()
            || args.install_katapult.is_some()
            || args.allow_klipper_stop)
    })();
    result.map_err(|error| Error::from_anyhow(2, error))
}

fn set_selection(
    args: &mut FlashArgs,
    host: Option<Option<String>>,
    interface: String,
    uuid: Uuid,
) -> Result<()> {
    if let Some(host) = host {
        ensure!(
            args.can.host.is_none() || args.can.host == host,
            "The CAN alias belongs to a different host"
        );
        args.can.host = host;
    }
    ensure!(
        args.can
            .can_interface
            .as_ref()
            .is_none_or(|id| id == &interface)
            && args.can_uuid.is_none_or(|id| id == uuid),
        "Conflicting CAN target selectors"
    );
    args.can.can_interface = Some(interface);
    args.can_uuid = Some(uuid);
    Ok(())
}

pub(super) fn flash(
    mut args: FlashArgs,
    explicit_yes: bool,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    if args.protocol.is_some()
        || args.probe.is_some()
        || args.programmer.is_some()
        || args.baud.is_some()
        || args.erase.is_some()
        || args.manifest.is_some()
        || !args.segment.is_empty()
        || args.verification() == VerifyMode::Optional
        || args.allow_klipper_takeover
        || args.selector.port.is_some()
        || args.selector.alias.is_some()
        || args.selector.target.is_some()
        || (args.selector.device.is_some() && args.install_katapult.is_none())
    {
        return Err(Error::new(
            2,
            "Use a Katapult firmware image and CAN selectors. --device may also select ROM DFU for --install-katapult",
        ));
    }
    let firmware = args
        .firmware
        .take()
        .ok_or_else(|| Error::new(2, "Select a Klipper firmware file"))?;
    let mut request = Request {
        firmware,
        offset: args.offset,
        connection: args.can.connection(),
        target: None,
        board: args.board.clone().unwrap_or_default(),
        allow_stop: args.allow_klipper_stop,
        approved_units: None,
        install: args.install_katapult.map(|firmware| Install {
            firmware,
            config: args.katapult_config,
            device: args.selector.device,
            confirmed: explicit_yes,
            allow_unconfirmed_build: args.allow_unconfirmed_build,
        }),
        wait_seconds: args.wait_for_bootloader.unwrap_or(35),
    };
    if args.dry_run {
        if request.board.is_empty() {
            return Err(Error::new(
                2,
                "Supply --board for an offline Katapult --dry-run",
            ));
        }
        let plan = checked(&request)?;
        let mut lines = vec![
            format!(
                "{} · {} bytes at 0x{:08x}",
                plan.board, plan.application_bytes, plan.application_start
            ),
            "Live target identity, Katapult offset, flash readback and Klipper status are pending."
                .into(),
        ];
        lines.extend(plan.warnings.iter().cloned());
        return Ok(Output::new(plan, lines.join("\n")));
    }
    if !cfg!(target_os = "linux")
        && args.can.host.is_none()
        && !args.can.maintenance
        && options.can_prompt()
    {
        confirm(
            options,
            progress,
            "Make sure Klipper is stopped on the printer host before connecting directly to its CAN bus.",
            "Begin CAN maintenance",
        )?;
        args.can.maintenance = true;
        request.connection.maintenance = true;
    }
    if args.can.can_bitrate.is_none() && !cfg!(target_os = "linux") && args.can.host.is_none() {
        // A stock Klipper build carries the actual bitrate. Use it when opening
        // the adapter for discovery as well as when flashing.
        let profile = args.board.as_deref().unwrap_or_else(|| {
            if katapult::confirm_bridge_image(&request.firmware) {
                katapult::OCTOPUS
            } else {
                katapult::EBB
            }
        });
        let mut candidate = request.clone();
        candidate.board = profile.into();
        if let Ok(plan) = katapult::preview(&candidate) {
            args.can.can_bitrate = plan.can_bitrate;
        }
    }
    if request.install.is_none() || args.can_uuid.is_some() {
        let scan = args.can_uuid.is_none();
        let inventory = args
            .can
            .discover(scan)
            .map_err(|error| Error::from_anyhow(3, error))?;
        if let Some(uuid) = args.can_uuid {
            request.target = Some(
                katapult::explicit_target(&inventory, uuid)
                    .map_err(|error| Error::from_anyhow(3, error))?,
            );
        } else {
            request.target = Some(select(&inventory, options, progress)?);
        }
    }
    if request.board.is_empty() {
        let target = request.target.as_ref().ok_or_else(|| {
            Error::new(
                2,
                "Select the exact board revision with --board before installing Katapult",
            )
        })?;
        request.board = katapult::suggested_profile(target)
            .map_err(|error| Error::from_anyhow(2, error))?
            .id
            .clone();
        if !options.can_prompt() && args.board.is_none() {
            return Err(Error::new(
                2,
                format!(
                    "Confirm the exact board model with --board {} for unattended CAN flashing",
                    request.board
                ),
            ));
        }
    }
    let plan = checked(&request)?;
    let mut description = vec![format!("Board profile: {}", request.board)];
    if let Some(target) = &request.target {
        description.push(format!("Target: {}", target.label()));
    }
    let units = if let Some(host) = &args.can.host {
        remote::service_units(host, &request)
    } else {
        katapult::service_units(&request)
    }
    .map_err(|error| Error::from_anyhow(3, error))?;
    if !units.is_empty() && !request.allow_stop {
        if !options.can_prompt() {
            return Err(Error::new(
                2,
                format!(
                    "Klipper is using this bus ({}). Supply --allow-klipper-stop or stop it manually",
                    units.join(", ")
                ),
            ));
        }
        description.push(format!(
            "FFF will stop and restore Klipper: {}",
            units.join(", ")
        ));
        request.allow_stop = true;
        request.approved_units = Some(units.clone());
    }
    if let Some(install) = request.install.as_ref() {
        description.push("This replaces the original bootloader. Disconnect heaters and motors before entering ROM DFU.".into());
        if !options.can_prompt() && !install.confirmed {
            return Err(Error::new(
                2,
                "Replacing the bootloader requires explicit --yes",
            ));
        }
        if !options.can_prompt()
            && plan.katapult_build_config == Some(false)
            && !install.allow_unconfirmed_build
        {
            return Err(Error::new(
                2,
                "Supply --katapult-config or use --allow-unconfirmed-build --yes",
            ));
        }
    }
    description.extend(plan.warnings);
    let needs_prompt = !args.yes
        || (!units.is_empty() && !args.allow_klipper_stop)
        || request.install.as_ref().is_some_and(|install| {
            !install.confirmed
                || (plan.katapult_build_config == Some(false) && !install.allow_unconfirmed_build)
        });
    if options.can_prompt() && needs_prompt {
        confirm(
            options,
            progress,
            &description.join("\n"),
            if request.install.is_some() {
                "Install Katapult and flash Klipper"
            } else {
                "Flash Klipper"
            },
        )?;
        if let Some(install) = &mut request.install {
            install.confirmed = true;
            install.allow_unconfirmed_build |= plan.katapult_build_config == Some(false);
        }
    }
    let report_file = args
        .report
        .as_ref()
        .map(|path| -> Result<_> {
            ensure!(!path.exists(), "Report path already exists");
            let parent = path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            Ok(tempfile::NamedTempFile::new_in(parent)?)
        })
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    let cancel = interruptible()?;
    let report = if let Some(host) = &args.can.host {
        remote::flash(host, request, &cancel, |p| progress.update(p))
            .map_err(|error| Error::from_anyhow(4, error))?
    } else {
        katapult::flash(request, &cancel, |p| progress.update(p))
    };
    let message = report.summary();
    if let (Some(mut file), Some(path)) = (report_file, args.report) {
        let result = (|| -> Result<()> {
            serde_json::to_writer_pretty(file.as_file_mut(), &report)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path)?;
            Ok(())
        })();
        if let Err(error) = result {
            return Err(Error {
                code: 4,
                message: format!("{message}\nCould not save report: {error:#}"),
                details: Some(json!(report)),
            });
        }
    }
    if report.error.is_some() {
        let code = if cancel.requested() && !report.may_have_changed {
            130
        } else {
            4
        };
        return Err(Error {
            code,
            message,
            details: Some(json!(report)),
        });
    }
    Ok(Output::new(report, message))
}

fn checked(request: &Request) -> Result<katapult::Preview, Error> {
    katapult::preview(request).map_err(|error| Error::from_anyhow(2, error))
}

fn select(
    inventory: &Inventory,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Target, Error> {
    match inventory.targets.as_slice() {
        [target] => Ok(target.clone()),
        [] => {
            let message = format!(
                "No CAN target was found. Use fff list --can and check the adapter, bitrate and board power. {}",
                inventory.warnings.join(" ")
            );
            Err(Error::new(3, message))
        }
        targets if options.can_prompt() => {
            let labels = targets.iter().map(Target::label).collect::<Vec<_>>();
            let index = progress
                .suspend(|| prompt::select("Choose the Klipper CAN device", &labels))
                .map_err(|error| Error::from_anyhow(130, error))?;
            Ok(targets[index].clone())
        }
        _ => Err(Error::new(
            3,
            "Several CAN targets match. Use --can-interface and --can-uuid or select an exact CAN device ID",
        )),
    }
}
