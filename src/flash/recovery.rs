use super::{Job, Stage, touch_1200};

pub(super) fn boot_candidate(
    snapshot: &[Device],
    target: &Device,
    board: &crate::boards::Board,
    protocol: Protocol,
) -> Result<Option<Device>> {
    ensure!(
        target.location.is_some(),
        "A bootloader port change requires a known physical USB location"
    );
    let candidates: Vec<_> = snapshot
        .iter()
        .filter(|device| {
            matches_bootloader(device, target, board, protocol)
                && (matches!(
                    protocol,
                    Protocol::Picoboot | Protocol::Uf2 | Protocol::Stm32Dfu
                ) || device.ports.len() == 1)
        })
        .collect();
    match candidates.as_slice() {
        [device] => Ok(Some((*device).clone())),
        [] => Ok(None),
        _ => bail!(
            "Several bootloader endpoints appeared on the selected connection; identify the board again"
        ),
    }
}

pub(super) fn matches_bootloader(
    device: &Device,
    target: &Device,
    board: &crate::boards::Board,
    protocol: Protocol,
) -> bool {
    target.location.is_some()
        && device.location == target.location
        && device.boot_ready(protocol)
        && device.compatible_protocol(board, protocol)
        // Different firmware and ROM USB modes can legitimately report different serials.
        && (device.vid != target.vid || device.pid != target.pid
            || target.serial.is_none() || device.serial == target.serial)
}
use crate::{
    boards::Protocol,
    devices::{self, Device},
};
use anyhow::{Result, bail, ensure};
use std::time::{Duration, Instant};

pub(super) fn caterina(
    board: &crate::boards::Board,
    wait: Option<Duration>,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<Device> {
    if target.boot_ready(Protocol::Avr109) {
        return Ok(target.clone());
    }
    ensure!(
        target.location.is_some(),
        "Caterina port switching requires a known USB location. Select a detected device or enter the bootloader manually."
    );
    job.check()?;
    job.emit(
        Stage::WaitingForBootloader,
        "Requesting Caterina bootloader",
        None,
    );
    let touch_error = touch_1200(target.serial_path()?).err();
    let deadline = Instant::now() + wait.unwrap_or(Duration::from_secs(15));
    while Instant::now() < deadline {
        job.wait()?;
        if let Some(device) = boot_candidate(&devices::scan()?, target, board, Protocol::Avr109)? {
            return Ok(device);
        }
    }
    bail!(
        "Caterina bootloader did not appear. {}{}",
        board.instructions,
        touch_error.map_or(String::new(), |e| format!(" Reset request: {e}"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bootloader_transition_rejects_wrong_ports_and_ambiguity() {
        let board = crate::boards::get("arduino-leonardo").unwrap();
        let target = Device {
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let mut boot = Device {
            location: Some("usb:1:3".into()),
            boot_protocol: Some(Protocol::Avr109),
            board_candidates: vec![board.id.clone()],
            ports: vec!["new-port".into()],
            ..Device::default()
        };
        assert!(
            boot_candidate(&[boot.clone()], &target, board, Protocol::Avr109)
                .unwrap()
                .is_none()
        );
        boot.location = target.location.clone();
        assert!(
            boot_candidate(&[boot.clone()], &target, board, Protocol::Avr109)
                .unwrap()
                .is_some()
        );
        assert!(boot_candidate(&[boot.clone(), boot], &target, board, Protocol::Avr109).is_err());
        assert!(boot_candidate(&[], &Device::default(), board, Protocol::Avr109).is_err());
    }

    #[test]
    fn picoboot_transition_requires_the_same_usb_location_without_a_serial_port() -> Result<()> {
        let board = crate::boards::get("pico")?;
        let target = Device {
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let unrelated = Device {
            location: Some("usb:1:3".into()),
            boot_protocol: Some(Protocol::Uf2),
            board_candidates: vec![board.id.clone()],
            vid: Some(0x2e8a),
            pid: Some(0x0003),
            ..Device::default()
        };
        let selected = Device {
            location: target.location.clone(),
            ..unrelated.clone()
        };
        assert_eq!(
            boot_candidate(
                &[unrelated, selected.clone()],
                &target,
                board,
                Protocol::Picoboot
            )?,
            Some(selected.clone())
        );
        assert!(
            boot_candidate(
                &[selected.clone(), selected],
                &target,
                board,
                Protocol::Picoboot
            )
            .is_err()
        );
        Ok(())
    }
}
