//! Reset a selected target without entering an erase/upload sequence.
use std::{thread, time::Duration};

use anyhow::{Context, Result, bail, ensure};

use super::{Cancel, Job, Progress, Stage};
use crate::{
    boards::{Board, Protocol, Reset},
    devices::{self, AccessTransport, Device},
};

#[derive(Debug, PartialEq, Eq)]
enum Method {
    Dtr,
    Esp,
    Probe,
    SamBootloader,
    Bossac,
    AvrProgrammer,
    Caterina,
    Picoboot,
    PicoUsbReset,
    PicoKlipperReset,
}

fn method(board: &Board, target: &Device) -> Result<Method> {
    if target.id.starts_with("probe:") && board.supports(Protocol::Swd) {
        if let Some(issue) = target.protocol_access_issue(Protocol::Swd) {
            return Err(issue.clone().into());
        }
        return Ok(Method::Probe);
    }
    ensure!(
        target.compatible(board),
        "The selected controller does not match the board profile"
    );
    if board.supports(Protocol::Picoboot) && target.boot_ready(Protocol::Picoboot) {
        if let Some(issue) = target.protocol_access_issue(Protocol::Picoboot) {
            return Err(issue.clone().into());
        }
        return Ok(Method::Picoboot);
    }
    if target.can_pico_reset(board) {
        if let Some(issue) = target.protocol_access_issue(Protocol::Picoboot) {
            return Err(issue.clone().into());
        }
        return Ok(Method::PicoUsbReset);
    }
    if let Some(issue) = target.access_issue(AccessTransport::Serial) {
        return Err(issue.clone().into());
    }
    if target.can_klipper_bootsel(board) {
        return Ok(Method::PicoKlipperReset);
    }
    if board.protocol == Protocol::AvrProgrammer
        && target.programmer().is_some_and(|p| {
            matches!(
                p,
                "usbasp" | "usbtiny" | "atmelice_isp" | "avrisp2" | "arduinoasisp"
            )
        })
    {
        return Ok(Method::AvrProgrammer);
    }
    serial_method(board, target.boot_protocol)
}

fn serial_method(board: &Board, boot_protocol: Option<Protocol>) -> Result<Method> {
    match board.reset {
        Reset::Avr | Reset::DueProgramming => Ok(Method::Dtr),
        // MuxTO asserts and releases UPDI reset when DTR rises at a non-1200 baud rate.
        Reset::Touch1200 if board.protocol == Protocol::Jtag2Updi => Ok(Method::Dtr),
        Reset::Manual | Reset::Touch1200 if board.protocol == Protocol::Bossac => {
            Ok(Method::Bossac)
        }
        Reset::Esp => Ok(Method::Esp),
        Reset::DueNative if boot_protocol == Some(Protocol::SamBa) => Ok(Method::SamBootloader),
        Reset::Touch1200 if board.protocol == Protocol::Avr109 => Ok(Method::Caterina),
        Reset::DueNative => bail!(
            "Native USB has no firmware-independent application reset; use Programming USB or the RESET button."
        ),
        _ => bail!("Use RESET button or a compatible debug probe."),
    }
}

pub(super) fn available_offline(board: &Board, protocol: Protocol) -> bool {
    if !board.supports(protocol) {
        return false;
    }
    match protocol {
        Protocol::Swd | Protocol::Picoboot => true,
        Protocol::AvrProgrammer => false, // Reset depends on the selected programmer.
        _ => protocol == board.protocol && serial_method(board, Some(protocol)).is_ok(),
    }
}

pub(crate) fn available(board: &Board, target: &Device) -> bool {
    method(board, target).is_ok()
}

pub(crate) fn execute(
    board: &Board,
    target: &Device,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<()> {
    let plan = super::planner::OperationPlan::resolve(
        super::planner::Action::Reset,
        board,
        Some(target),
        None,
        super::EraseMode::Application,
    )?;
    let _lock = super::lock_target(target, plan.protocol)?;
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Default::default(),
    };
    execute_locked(board, target, &mut job)
}

/// Caller holds the selected target's operation lock.
pub(super) fn execute_locked(board: &Board, target: &Device, job: &mut Job<'_>) -> Result<()> {
    job.check()?;
    let target = &crate::setup::prepare_active(target)?;
    let method = method(board, target)?;
    if method == Method::AvrProgrammer {
        if target.vid.is_some() {
            target.revalidate(&devices::scan()?)?;
        }
        crate::access::release_port(target)?;
        return super::avr::release_reset(board, target);
    }
    let target = &if target.id.starts_with("explicit:") {
        target.clone()
    } else {
        target.revalidate(&devices::scan()?)?
    };
    if !matches!(
        method,
        Method::Probe | Method::Picoboot | Method::PicoUsbReset | Method::PicoKlipperReset
    ) {
        crate::access::release_port(target)?;
    }
    match method {
        Method::Bossac => super::bossac::reset(board, target),
        Method::AvrProgrammer => unreachable!(),
        Method::Probe => super::probe::reset(board, target),
        Method::Picoboot => super::pico::reset(target),
        Method::PicoUsbReset => super::pico::request_flash_boot(target),
        Method::PicoKlipperReset => {
            let boot =
                super::pico::enter_bootsel(target, board, false, Duration::from_secs(30), job)?;
            job.emit(Stage::Restarting, "Restarting the installed firmware", None);
            super::pico::reset(&boot)
        }
        Method::SamBootloader => super::sam::reset(target),
        Method::Caterina => super::avr::reset_caterina(board, target),
        Method::Esp => super::esp::reset(target),
        Method::Dtr => {
            let path = target
                .serial_path()?
                .to_str()
                .context("Unsupported serial port name")?;
            // In particular, never use 1200 baud here: that erases a Due.
            let mut port = serialport::new(path, 115200)
                .timeout(Duration::from_secs(2))
                .dtr_on_open(false)
                .open()
                .context("Could not open the selected serial port")?;
            port.write_data_terminal_ready(false)?;
            thread::sleep(Duration::from_millis(100));
            port.write_data_terminal_ready(true)?;
            thread::sleep(Duration::from_millis(100));
            port.write_data_terminal_ready(false)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(board: &Board) -> Device {
        Device {
            board_candidates: vec![board.id.clone()],
            ports: vec!["selected-port".into()],
            ..Device::default()
        }
    }

    #[test]
    fn due_reset_never_uses_the_erase_trigger() {
        let programming = crate::boards::get("arduino-due-programming").unwrap();
        assert_eq!(
            method(programming, &target(programming)).unwrap(),
            Method::Dtr
        );
        let native = crate::boards::get("arduino-due-native").unwrap();
        let mut device = target(native);
        assert!(method(native, &device).is_err());
        device.vid = Some(0x1209);
        device.pid = Some(0x0001);
        device.name = "FFF Arduino Due Blink".into();
        device.usb_revision = Some(0x0010);
        assert!(method(native, &device).is_err());
        device.usb_revision = Some(0x0101);
        device.location = Some("usb:1:2".into());
        device.serial = Some("chip-unique-id".into());
        assert!(method(native, &device).is_err());
        device.boot_protocol = Some(Protocol::SamBa);
        assert_eq!(method(native, &device).unwrap(), Method::SamBootloader);
    }

    #[test]
    fn reset_requires_a_matching_profile_and_supported_transport() {
        let uno = crate::boards::get("arduino-uno-r3").unwrap();
        let esp = crate::boards::get("esp32").unwrap();
        assert_eq!(method(uno, &target(uno)).unwrap(), Method::Dtr);
        let every = crate::boards::get("arduino-nano-every").unwrap();
        assert_eq!(method(every, &target(every)).unwrap(), Method::Dtr);
        assert_eq!(method(esp, &target(esp)).unwrap(), Method::Esp);
        assert!(method(uno, &target(esp)).is_err());
        let pico = crate::boards::get("pico").unwrap();
        assert!(method(pico, &target(pico)).is_err());
    }
}
