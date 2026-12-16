//! Klipper maintenance over SocketCAN, a desktop gs_usb adapter or Katapult USB.

mod can;
#[cfg(not(target_os = "linux"))]
mod gs_usb;
mod images;
mod protocol;
pub mod remote;
mod services;
mod usb_identity;

use std::{
    collections::BTreeSet,
    fs::File,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    boards::{Board, Protocol},
    checksum::sha256,
    devices::{self, Device},
    flash::{self, Cancel, Progress, Stage},
};

pub use can::{Application, Interface, Uuid};
use images::{AppImage, BootImage};
pub use images::{EBB, Install, OCTOPUS};
use protocol::{Link, Session, emit};
use services::Services;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Connection {
    pub interface: Option<String>,
    pub bitrate: Option<u32>,
    pub maintenance: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub interface: String,
    pub uuid: Uuid,
    pub name: Option<String>,
    pub application: Application,
    pub bridge: bool,
}

impl Target {
    pub fn id(&self) -> String {
        format!("can:{}:{}", self.interface, self.uuid)
    }

    pub fn label(&self) -> String {
        let name = self.name.as_deref().unwrap_or(if self.bridge {
            "Klipper bridge"
        } else {
            "CAN MCU"
        });
        let state = match self.application {
            Application::Configured => "configured",
            Application::Klipper => "Klipper",
            Application::Katapult => "Katapult",
            Application::Unknown => "unknown application",
        };
        format!("{name} · {} · {} · {state}", self.uuid, self.interface)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Inventory {
    pub interfaces: Vec<Interface>,
    pub targets: Vec<Target>,
    pub warnings: Vec<String>,
}

pub fn discover(connection: &Connection, scan: bool) -> Result<Inventory> {
    let services = Services::discover();
    let mut inventory = Inventory {
        interfaces: can::enumerate()?,
        targets: services.targets(),
        warnings: services.warnings.clone(),
    };
    for (device, uuid) in usb_identity::serial_bridge_targets()? {
        let id = device.location.context("Missing Katapult USB location")?;
        if inventory
            .interfaces
            .iter()
            .any(|interface| interface.id == id)
        {
            continue;
        }
        inventory.interfaces.push(Interface {
            id: id.clone(),
            label: format!("Katapult USB · {id}"),
            up: true,
            bridge_uuid: Some(uuid),
            location: Some(id.clone()),
        });
        merge_target(
            &mut inventory.targets,
            Target {
                interface: id,
                uuid,
                name: None,
                application: Application::Katapult,
                bridge: true,
            },
        );
    }
    if let Some(selected) = &connection.interface {
        inventory
            .interfaces
            .retain(|interface| interface.id == *selected);
        inventory
            .targets
            .retain(|target| target.interface == *selected);
    }
    for interface in &inventory.interfaces {
        if let Some(uuid) = interface.bridge_uuid
            && !inventory.targets.iter().any(|target| {
                target.interface == interface.id && target.uuid == uuid && target.bridge
            })
        {
            merge_target(
                &mut inventory.targets,
                Target {
                    interface: interface.id.clone(),
                    uuid,
                    name: None,
                    application: Application::Klipper,
                    bridge: true,
                },
            );
        }
        if !scan
            || !interface.up
            || inventory
                .targets
                .iter()
                .any(|target| serial_target(target) && target.interface == interface.id)
        {
            continue;
        }
        if !can_scan(&services, interface, connection.maintenance) {
            inventory.warnings.push(format!(
                "{}: active CAN discovery is available in maintenance mode with Klipper stopped",
                interface.label
            ));
            continue;
        }
        let active = (|| -> Result<_> {
            let _lock = lock_bus(interface)?;
            let mut bus = can::open(interface, connection.bitrate)?;
            can::query(bus.as_mut(), Duration::from_secs(2))
        })();
        match active {
            Ok(found) => {
                for (uuid, application) in found {
                    merge_target(
                        &mut inventory.targets,
                        Target {
                            interface: interface.id.clone(),
                            uuid,
                            name: None,
                            application,
                            bridge: interface.bridge_uuid == Some(uuid),
                        },
                    );
                }
            }
            Err(error) => inventory
                .warnings
                .push(format!("{}: {error:#}", interface.label)),
        }
    }
    inventory
        .targets
        .sort_by(|a, b| (&a.interface, a.uuid).cmp(&(&b.interface, b.uuid)));
    Ok(inventory)
}

fn can_scan(services: &Services, interface: &Interface, maintenance: bool) -> bool {
    services.warnings.is_empty()
        && services.active_on(&interface.id).is_empty()
        && (cfg!(target_os = "linux") || maintenance)
}

fn merge_target(targets: &mut Vec<Target>, target: Target) {
    if let Some(existing) = targets
        .iter_mut()
        .find(|old| old.interface == target.interface && old.uuid == target.uuid)
    {
        if existing.name.is_none() {
            existing.name = target.name;
        }
        existing.bridge |= target.bridge;
        existing.application = match (existing.application, target.application) {
            (Application::Configured, new) => new,
            (previous, Application::Configured) => previous,
            (previous, new) if previous == new => previous,
            _ => Application::Unknown,
        };
    } else {
        targets.push(target);
    }
}

pub fn explicit_target(inventory: &Inventory, uuid: Uuid) -> Result<Target> {
    let found = inventory
        .targets
        .iter()
        .filter(|target| target.uuid == uuid)
        .collect::<Vec<_>>();
    match (found.as_slice(), inventory.interfaces.as_slice()) {
        ([target], _) => Ok((*target).clone()),
        ([], [interface]) => Ok(Target {
            interface: interface.id.clone(),
            uuid,
            name: None,
            application: Application::Configured,
            bridge: interface.bridge_uuid == Some(uuid),
        }),
        _ => bail!(
            "Select the exact interface with --can-interface. The CAN UUID must identify one target on that bus"
        ),
    }
}

pub fn suggested_profile(target: &Target) -> Result<&'static Board> {
    images::profile(None, target.bridge)
}

pub fn service_units(request: &Request) -> Result<Vec<String>> {
    let services = Services::discover();
    if let Some(target) = &request.target {
        return Ok(affected(&services, target));
    }
    if request.install.is_some() && request.board == EBB {
        return Ok(services.active_on(&select_interface(&request.connection)?.id));
    }
    Ok(Vec::new())
}

fn affected(services: &Services, target: &Target) -> Vec<String> {
    let mut units = services.active_on(&target.interface);
    if target.bridge {
        let candidates = services
            .targets()
            .into_iter()
            .filter(|entry| entry.uuid == target.uuid);
        for entry in candidates {
            units.extend(services.active_on(&entry.interface));
        }
    }
    units.sort();
    units.dedup();
    units
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub firmware: PathBuf,
    pub offset: Option<u32>,
    pub board: String,
    pub connection: Connection,
    pub target: Option<Target>,
    pub allow_stop: bool,
    pub approved_units: Option<Vec<String>>,
    pub install: Option<Install>,
    pub wait_seconds: u64,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub board: String,
    pub application_start: u32,
    pub application_bytes: usize,
    pub source_sha256: Option<String>,
    pub can_bitrate: Option<u32>,
    pub build_mcu: Option<String>,
    pub build_version: Option<String>,
    pub katapult_build_config: Option<bool>,
    pub checks_pending: Vec<&'static str>,
    pub warnings: Vec<String>,
}

pub fn preview(request: &Request) -> Result<Preview> {
    let board = images::profile_by_id(&request.board)?;
    let image = AppImage::load(
        &request.firmware,
        request.offset,
        board,
        request.connection.bitrate,
    )?;
    let rate = image.metadata.bitrate.or(request.connection.bitrate);
    let boot = request
        .install
        .as_ref()
        .map(|install| BootImage::load(install, board, rate))
        .transpose()?;
    let mut warnings = Vec::new();
    if image.metadata.mcu.is_none() {
        warnings.push("Klipper build metadata is unavailable. FFF will check the vectors and live application start, but the firmware build settings are unconfirmed".into());
    }
    if boot.as_ref().is_some_and(|boot| !boot.has_config) {
        warnings.push("The Katapult build configuration is unconfirmed. Verify the MCU, clock, pins, transport and application offset before replacing the bootloader".into());
    }
    Ok(Preview {
        board: board.id.clone(),
        application_start: board.flash_start,
        application_bytes: image.segment().data.len(),
        source_sha256: image.firmware.source_sha256,
        can_bitrate: rate.or(boot.as_ref().and_then(|boot| boot.bitrate)),
        build_mcu: image.metadata.mcu,
        build_version: image.metadata.version,
        katapult_build_config: boot.as_ref().map(|boot| boot.has_config),
        checks_pending: vec![
            "Selected device identity",
            "Katapult application start and block size",
            "Full flash readback",
            "Klipper restart",
        ],
        warnings,
    })
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub board: String,
    pub interface: Option<String>,
    pub uuid: Option<Uuid>,
    pub bootloader: Option<serde_json::Value>,
    pub boot_region_backup: Option<PathBuf>,
    pub bootloader_installed: bool,
    pub klipper_verified: bool,
    pub bytes_verified: usize,
    pub source_sha256: Option<String>,
    pub restart_requested: bool,
    pub application_observed: bool,
    pub klipper_ready: Option<bool>,
    pub services_stopped: Vec<String>,
    pub service_restore_errors: Vec<String>,
    pub services_left_stopped: bool,
    pub may_have_changed: bool,
    pub error: Option<String>,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut lines = vec![match &self.error {
            Some(error) => error.clone(),
            None if self.klipper_verified => {
                format!("Klipper verified ({} bytes)", self.bytes_verified)
            }
            None => "Klipper update did not reach verification".into(),
        }];
        if self.klipper_verified {
            if self.error.is_some() {
                lines.push(format!(
                    "Klipper verified ({} bytes) before the reported failure",
                    self.bytes_verified
                ));
            }
            lines.push(if self.application_observed {
                "The target is back in Klipper".into()
            } else {
                "The target's return to Klipper is unconfirmed".into()
            });
        }
        if let Some(ready) = self.klipper_ready {
            lines.push(if ready {
                "Klipper is ready".into()
            } else {
                "Klipper did not report Ready. Check its status on the printer host".into()
            });
        }
        if self.services_left_stopped {
            lines.push(format!(
                "Left stopped for recovery: {}",
                self.services_stopped.join(", ")
            ));
        }
        if let Some(path) = &self.boot_region_backup {
            lines.push(format!("Original boot region: {}", path.display()));
        }
        lines.extend(self.service_restore_errors.iter().cloned());
        lines.join("\n")
    }
}

// A combined update reserves the first quarter for backup and bootloader DFU.
const BOOT_SHARE: f64 = 0.25;

pub fn flash(request: Request, cancel: &Cancel, progress: impl FnMut(Progress)) -> Report {
    let mut report = Report {
        board: request.board.clone(),
        ..Report::default()
    };
    let result = flash::progress::Scale::Direct.track(progress, |mut send| {
        operation(&request, cancel, &mut send, &mut report)
    });
    if let Err(error) = result {
        report.error = Some(format!("{error:#}"));
    }
    report
}

fn operation(
    request: &Request,
    cancel: &Cancel,
    progress: &mut impl FnMut(Progress),
    report: &mut Report,
) -> Result<()> {
    let board = images::profile_by_id(&request.board)?;
    let image = AppImage::load(
        &request.firmware,
        request.offset,
        board,
        request.connection.bitrate,
    )?;
    report
        .source_sha256
        .clone_from(&image.firmware.source_sha256);
    let mut bitrate = image.metadata.bitrate.or(request.connection.bitrate);
    let boot = request
        .install
        .as_ref()
        .map(|install| BootImage::load(install, board, bitrate))
        .transpose()?;
    if let (Some(install), Some(boot)) = (&request.install, &boot) {
        ensure!(
            install.confirmed,
            "Installing Katapult overwrites the original bootloader and requires confirmation"
        );
        ensure!(
            boot.has_config || install.allow_unconfirmed_build,
            "Katapult build settings are unavailable. Supply --katapult-config or explicitly allow an unconfirmed build"
        );
        bitrate = bitrate.or(boot.bitrate);
    }
    let services = Services::discover();
    let mut target = request.target.clone();
    let mut interface = target
        .as_ref()
        .map(|target| resolve_interface(target, &request.connection))
        .transpose()?;
    if let Some(target) = &target {
        images::profile(Some(&request.board), target.bridge)?;
        report.interface = Some(target.interface.clone());
        report.uuid = Some(target.uuid);
    }
    if request.install.is_none() {
        ensure!(target.is_some(), "Choose one Klipper CAN target");
    } else if board.id == EBB && interface.is_none() {
        interface = Some(select_interface(&request.connection)?);
    }
    // Unknown-to-Klipper and recovery targets still share the selected bus.
    // For a USB bridge in ROM/CDC mode the netdev is absent. Match its known
    // UUID where possible and otherwise require manual maintenance.
    let units = if let Some(target) = &target {
        affected(&services, target)
    } else if let Some(iface) = &interface {
        services.active_on(&iface.id)
    } else {
        let running = services.targets();
        ensure!(
            running.is_empty(),
            "Stop Klipper before installing a bridge that is already in ROM DFU"
        );
        Vec::new()
    };
    if target.as_ref().is_some_and(serial_target) && units.is_empty() {
        ensure!(
            services.targets().is_empty(),
            "Stop Klipper before recovering a bridge in Katapult USB mode"
        );
    }
    if let Some(approved) = &request.approved_units {
        ensure!(
            units.iter().all(|unit| approved.contains(unit)),
            "The Klipper services using this bus changed. Review the update again"
        );
    }
    let _bus_locks = lock_maintenance_buses(interface.as_ref(), &services.buses_for(&units))?;
    if let Some(iface) = &interface {
        can::check_bitrate(iface, bitrate)?;
    }
    ensure!(!cancel.requested(), "Cancelled before changing the device");
    let paused = services.pause(&units, request.allow_stop, request.connection.maintenance)?;
    report.services_stopped.clone_from(&paused.units);
    let mut reset_unverified_target = false;
    let result = (|| {
        if let (Some(install), Some(boot)) = (&request.install, boot) {
            let dfu = wait_dfu(
                install.device.as_deref(),
                request.wait_seconds,
                cancel,
                progress,
            )?;
            let location = dfu
                .location
                .clone()
                .context("The DFU board has no stable USB location")?;
            let backup = backup_path(board)?;
            let plan = flash::Prepared {
                board: boot.board,
                protocol: Protocol::Stm32Dfu,
                device: Some(dfu),
                settings: flash::Settings {
                    protocol: Some(Protocol::Stm32Dfu),
                    require_verify: true,
                    ..Default::default()
                },
                firmware: boot.firmware,
                erase_only: None,
            };
            let installed = flash::install_katapult(
                &plan,
                &backup,
                target.as_ref().map(|t| t.uuid),
                cancel,
                &mut report.may_have_changed,
                |mut update| {
                    if update.stage == Stage::Connecting {
                        update.fraction = None;
                    } else {
                        update.fraction = update.fraction.map(|part| part * BOOT_SHARE);
                    }
                    progress(update);
                },
            );
            if backup.is_file() {
                report.boot_region_backup = Some(backup);
            }
            let uuid = installed?;
            report.bootloader_installed = true;
            report.uuid = Some(uuid);
            emit(
                progress,
                Stage::WaitingForBootloader,
                "Katapult verified. Clear BOOT0, then restart the board. If Klipper starts, double-tap Reset to enter Katapult.",
                None,
            );
            if board.id == OCTOPUS {
                interface = Some(Interface {
                    id: location.clone(),
                    label: location.clone(),
                    up: true,
                    bridge_uuid: Some(uuid),
                    location: Some(location),
                });
            }
            let iface = interface
                .as_ref()
                .context("Select a CAN interface for the newly installed board")?;
            target = Some(Target {
                interface: iface.id.clone(),
                uuid,
                name: None,
                application: Application::Katapult,
                bridge: board.id == OCTOPUS,
            });
        }
        let iface = interface
            .as_ref()
            .context("Selected CAN interface disappeared")?;
        let target = target.as_ref().context("Missing selected CAN target")?;
        report.interface = Some(iface.id.clone());
        report.uuid = Some(target.uuid);
        let deadline = Instant::now() + Duration::from_secs(request.wait_seconds);
        if target.bridge {
            let location = iface
                .location
                .as_deref()
                .context("The selected bridge has no stable USB location")?;
            let usb = Device {
                location: Some(location.to_owned()),
                ..Default::default()
            };
            let _usb_lock = flash::lock_target(&usb, Protocol::Stm32Dfu)?;
            if !serial_target(target) && !report.bootloader_installed {
                ensure!(!cancel.requested(), "Cancelled before entering Katapult");
                let mut bus = can::open(iface, bitrate)?;
                reset_unverified_target = true;
                can::request_bootloader(bus.as_mut(), target.uuid)?;
            }
            emit(
                progress,
                Stage::WaitingForBootloader,
                "Waiting for Katapult on the selected bridge's USB port",
                None,
            );
            let device = usb_identity::wait_for_katapult(
                location,
                target.uuid,
                deadline,
                cancel,
                report.bootloader_installed,
            )?;
            let mut session = Session::new(usb_identity::Serial::open(&device)?);
            let identity = session.connect()?;
            let restart = finish(
                &mut session,
                identity,
                board,
                &image,
                cancel,
                progress,
                report,
                &mut reset_unverified_target,
            );
            drop(session);
            if report.klipper_verified {
                report.application_observed = wait_bridge(location, target.uuid);
            }
            if !report.application_observed {
                restart?;
            }
        } else {
            let mut bus = can::open(iface, bitrate)?;
            if !report.bootloader_installed && target.application != Application::Katapult {
                ensure!(
                    target.application != Application::Unknown,
                    "The selected endpoint's application is ambiguous. Enter Katapult manually and search again"
                );
                ensure!(!cancel.requested(), "Cancelled before entering Katapult");
                emit(
                    progress,
                    Stage::WaitingForBootloader,
                    format!("Requesting Katapult on {}", target.uuid),
                    None,
                );
                reset_unverified_target = true;
                can::request_bootloader(bus.as_mut(), target.uuid)?;
                std::thread::sleep(Duration::from_secs(1));
            }
            if report.bootloader_installed {
                wait_can(bus.as_mut(), target.uuid, deadline, cancel)?;
            }
            let mut session = Session::new(can::attach(bus.as_mut(), target.uuid)?);
            let identity = session.connect().context("No Katapult response. Check board power, CAN bitrate, wiring and termination, or enter Katapult manually")?;
            session.verify_uuid(target.uuid.bytes())?;
            let restart = finish(
                &mut session,
                identity,
                board,
                &image,
                cancel,
                progress,
                report,
                &mut reset_unverified_target,
            );
            drop(session);
            if report.klipper_verified {
                std::thread::sleep(Duration::from_millis(450));
                report.application_observed = can::query(bus.as_mut(), Duration::from_secs(2))
                    .is_ok_and(|found| found.contains(&(target.uuid, Application::Klipper)));
            }
            if !report.application_observed {
                restart?;
            }
        }
        Ok(())
    })();
    if result.is_ok() || (!report.may_have_changed && !reset_unverified_target) {
        if !paused.units.is_empty() {
            emit(
                progress,
                Stage::Restarting,
                "Restoring the Klipper service",
                None,
            );
            report.service_restore_errors = paused.restore();
            report.klipper_ready = if report.service_restore_errors.is_empty() {
                paused.ready()
            } else {
                Some(false)
            };
            report.application_observed |= report.klipper_ready == Some(true);
            if result.is_ok() && !report.service_restore_errors.is_empty() {
                bail!("Klipper flash verified, but a service could not be restarted");
            }
        }
    } else {
        report.services_left_stopped = !paused.units.is_empty();
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn finish<L: Link>(
    session: &mut Session<L>,
    identity: protocol::Identity,
    board: &Board,
    image: &AppImage,
    cancel: &Cancel,
    progress: &mut impl FnMut(Progress),
    report: &mut Report,
    reset_unverified_target: &mut bool,
) -> Result<()> {
    report.bootloader = Some(serde_json::to_value(&identity)?);
    let result = (|| {
        ensure!(
            images::mcu_matches(board, &identity.mcu),
            "Katapult reports {}, expected {}",
            identity.mcu,
            board.mcu
        );
        let segment = image.segment();
        ensure!(
            segment.address == identity.start,
            "Katapult expects application start 0x{:08x}; firmware starts at 0x{:08x}",
            identity.start,
            segment.address
        );
        let padded = segment.data.len().next_multiple_of(identity.block_size);
        ensure!(
            u64::from(segment.address) + padded as u64 <= u64::from(board.flash_end),
            "The padded firmware image crosses the application flash boundary"
        );
        let start = if report.bootloader_installed {
            BOOT_SHARE
        } else {
            0.0
        };
        session.program(
            &identity,
            &segment.data,
            cancel,
            &mut report.may_have_changed,
            &mut |mut update| {
                update.fraction = update.fraction.map(|part| start + part * (1.0 - start));
                progress(update);
            },
        )?;
        report.klipper_verified = true;
        report.bytes_verified = segment.data.len();
        emit(progress, Stage::Restarting, "Restarting into Klipper", None);
        report.restart_requested = true;
        session
            .restart()
            .context("Firmware verified, but the Katapult restart was not acknowledged")
    })();
    if result.is_err()
        && *reset_unverified_target
        && !report.may_have_changed
        && session.restart().is_ok()
    {
        *reset_unverified_target = false;
    }
    result
}

fn serial_target(target: &Target) -> bool {
    target.bridge
        && target.application == Application::Katapult
        && target.interface.starts_with("usb:")
}

fn resolve_interface(target: &Target, connection: &Connection) -> Result<Interface> {
    if serial_target(target) {
        return Ok(Interface {
            id: target.interface.clone(),
            label: target.interface.clone(),
            up: true,
            bridge_uuid: Some(target.uuid),
            location: Some(target.interface.clone()),
        });
    }
    ensure!(
        connection
            .interface
            .as_ref()
            .is_none_or(|id| id == &target.interface),
        "Selected CAN interface changed"
    );
    let interface = can::enumerate()?
        .into_iter()
        .find(|i| i.id == target.interface)
        .context("Selected CAN interface disappeared")?;
    ensure!(
        target.bridge == (interface.bridge_uuid == Some(target.uuid)),
        "Selected CAN adapter or bridge changed"
    );
    Ok(interface)
}

fn select_interface(connection: &Connection) -> Result<Interface> {
    let interfaces = can::enumerate()?
        .into_iter()
        .filter(|interface| {
            interface.up
                && connection
                    .interface
                    .as_ref()
                    .is_none_or(|id| id == &interface.id)
        })
        .collect::<Vec<_>>();
    let [interface] = interfaces.as_slice() else {
        bail!("Connect one active CAN adapter or select it with --can-interface");
    };
    Ok(interface.clone())
}

fn lock_bus(iface: &Interface) -> Result<File> {
    lock_bus_key(iface.location.as_deref().unwrap_or(&iface.id))
}

fn lock_bus_key(key: &str) -> Result<File> {
    let lock = Device {
        id: format!("katapult-can:{key}"),
        ..Default::default()
    };
    flash::lock_target(&lock, Protocol::Stm32Dfu)
}

fn lock_maintenance_buses(interface: Option<&Interface>, ids: &[String]) -> Result<Vec<File>> {
    let mut keys = BTreeSet::new();
    if let Some(iface) = interface {
        keys.insert(iface.location.as_ref().unwrap_or(&iface.id).clone());
    }
    if !ids.is_empty() {
        let current = can::enumerate()?;
        for id in ids {
            let iface = current.iter().find(|iface| iface.id == *id);
            keys.insert(
                iface
                    .and_then(|iface| iface.location.clone())
                    .unwrap_or_else(|| id.clone()),
            );
        }
    }
    keys.into_iter().map(|key| lock_bus_key(&key)).collect()
}

fn wait_dfu(
    id: Option<&str>,
    timeout: u64,
    cancel: &Cancel,
    progress: &mut impl FnMut(Progress),
) -> Result<Device> {
    let deadline = Instant::now() + Duration::from_secs(timeout);
    emit(
        progress,
        Stage::WaitingForBootloader,
        "Disconnect heaters and motors. Connect the selected board by USB, hold BOOT, then press Reset to enter STM32 ROM DFU",
        None,
    );
    loop {
        let devices = devices::scan()?
            .into_iter()
            .filter(|device| {
                device.boot_ready(Protocol::Stm32Dfu) && id.is_none_or(|id| device.id == id)
            })
            .collect::<Vec<_>>();
        match devices.as_slice() {
            [device] => return Ok(device.clone()),
            [] => {}
            _ => bail!(
                "Several STM32 ROM DFU devices are attached. Disconnect the others or use --device with the exact DFU device ID"
            ),
        }
        ensure!(!cancel.requested(), "Cancelled before writing Katapult");
        ensure!(
            Instant::now() < deadline,
            "No selected STM32 ROM DFU device appeared. Check BOOT0, the USB data cable, and board power"
        );
        std::thread::sleep(devices::POLL_INTERVAL);
    }
}

fn wait_can(bus: &mut dyn can::Bus, uuid: Uuid, deadline: Instant, cancel: &Cancel) -> Result<()> {
    loop {
        ensure!(
            !cancel.requested(),
            "Katapult was installed; cancelled before writing Klipper"
        );
        let found = can::query(bus, Duration::from_millis(900))?;
        if found.contains(&(uuid, Application::Katapult)) {
            return Ok(());
        }
        if found.contains(&(uuid, Application::Klipper)) {
            can::request_bootloader(bus, uuid)?;
        }
        ensure!(
            Instant::now() < deadline,
            "Katapult was installed but {uuid} did not respond on CAN. Clear BOOT0, check CAN power and bitrate, then enter Katapult and retry the Klipper update"
        );
    }
}

fn wait_bridge(location: &str, uuid: Uuid) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if can::enumerate().is_ok_and(|interfaces| {
            interfaces.iter().any(|iface| {
                iface.up
                    && iface.bridge_uuid == Some(uuid)
                    && iface.location.as_deref() == Some(location)
            })
        }) {
            return true;
        }
        std::thread::sleep(devices::POLL_INTERVAL);
    }
    false
}

fn backup_path(board: &Board) -> Result<PathBuf> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    Ok(crate::aliases::configuration_root()?
        .join("afk")
        .join("bootloader-backups")
        .join(format!("{}-{timestamp}.bin", board.id)))
}

pub fn confirm_bridge_image(path: &Path) -> bool {
    images::profile_by_id(OCTOPUS)
        .and_then(|board| AppImage::load(path, None, board, None))
        .is_ok_and(|image| image.metadata.bridge == Some(true))
}

#[derive(Debug, Serialize, Deserialize)]
struct BootBackup {
    version: u8,
    board: String,
    uuid: Uuid,
    offset: u32,
    bytes: usize,
    sha256: String,
}

pub(crate) fn save_boot_backup_manifest(
    path: &Path,
    board: &Board,
    uuid: Uuid,
    bytes: &[u8],
) -> Result<()> {
    let data = BootBackup {
        version: 1,
        board: board.id.clone(),
        uuid,
        offset: board.flash_start,
        bytes: bytes.len(),
        sha256: sha256(bytes),
    };
    let manifest = path.with_extension("json");
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing backup directory")?)?;
    serde_json::to_writer_pretty(file.as_file_mut(), &data)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(manifest)?;
    Ok(())
}

pub(crate) fn restore_boot_backup(
    path: &Path,
    device: Option<&str>,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<(Uuid, PathBuf)> {
    use std::io::Read;

    let manifest: BootBackup = serde_json::from_reader(
        File::open(path.with_extension("json"))
            .context("Keep the boot-region backup BIN and its JSON manifest together")?,
    )?;
    let app = images::profile_by_id(&manifest.board)?;
    let board = images::boot_board(app);
    let len = (board.flash_end - board.flash_start) as usize;
    ensure!(
        manifest.version == 1 && manifest.offset == board.flash_start && manifest.bytes == len,
        "Invalid boot-region backup manifest"
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take(len as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() == len && manifest.sha256 == sha256(&bytes),
        "The backup image does not match its saved SHA-256"
    );
    let services = Services::discover();
    ensure!(
        services.targets().is_empty() && services.warnings.is_empty(),
        "Stop Klipper before restoring a bootloader over ROM DFU"
    );
    let target = wait_dfu(device, 45, cancel, &mut progress)?;
    let previous = backup_path(board)?;
    let plan = flash::Prepared {
        board,
        protocol: Protocol::Stm32Dfu,
        device: Some(target),
        settings: flash::Settings {
            protocol: Some(Protocol::Stm32Dfu),
            require_verify: true,
            ..Default::default()
        },
        firmware: crate::firmware::Firmware {
            segments: vec![crate::firmware::Segment {
                address: manifest.offset,
                data: bytes,
            }],
            name: path.display().to_string(),
            source_sha256: Some(manifest.sha256),
            uf2: None,
        },
        erase_only: None,
    };
    let mut changed = false;
    let uuid = flash::install_katapult(
        &plan,
        &previous,
        Some(manifest.uuid),
        cancel,
        &mut changed,
        progress,
    )?;
    Ok((uuid, previous))
}
