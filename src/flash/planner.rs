//! Passive operation planning shared by the CLI, TUI and offline previews.
use super::*;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Flash,
    Erase,
    Extract,
    Info,
    Reset,
}

#[derive(Clone, Debug, Serialize)]
pub struct OperationPlan {
    pub(crate) operation: Action,
    pub protocol: Protocol,
    pub backend: &'static str,
    pub target_controller: String,
    pub board: String,
    pub endpoint: Option<String>,
    pub profile_range: firmware::Range,
    pub identity_source: &'static str,
}

impl Prepared {
    pub(super) fn operation_plan(&self, action: Action) -> OperationPlan {
        let mut plan =
            OperationPlan::selected(action, self.board, self.device.as_ref(), self.protocol);
        if plan.endpoint.is_none() {
            plan.endpoint = self
                .settings
                .probe
                .as_ref()
                .map(|selector| format!("probe:{selector}"));
        }
        plan
    }
}

impl OperationPlan {
    pub(super) fn selected(
        operation: Action,
        board: &Board,
        device: Option<&Device>,
        protocol: Protocol,
    ) -> Self {
        let backend = match (operation, protocol) {
            (Action::Reset, Protocol::Jtag2Updi | Protocol::Stk500v1 | Protocol::Stk500v2)
            | (Action::Info, Protocol::Avr109 | Protocol::Stk500v1 | Protocol::Stk500v2) => "fff",
            _ => match protocol {
                Protocol::Avr109
                | Protocol::AvrProgrammer
                | Protocol::Stk500v1
                | Protocol::Stk500v2
                | Protocol::Jtag2Updi => "avrdude",
                Protocol::Bossac => "bossac",
                Protocol::Jtag | Protocol::Swd => "probe-rs",
                Protocol::Esp => "espflash",
                _ => "fff",
            },
        };
        Self {
            operation,
            protocol,
            backend,
            target_controller: board.mcu.clone(),
            board: board.id.clone(),
            profile_range: firmware::Range {
                start: board.flash_start,
                end: board.flash_end,
            },
            identity_source: if device.is_some_and(|d| d.board_candidates.contains(&board.id)) {
                "usb_profile"
            } else {
                "selected_profile"
            },
            endpoint: device.map(|device| device.id.clone()),
        }
    }

    pub(crate) fn flash(
        board: &Board,
        device: Option<&Device>,
        settings: &Settings,
        uf2_image: bool,
    ) -> Self {
        let requested = settings
            .protocol
            .or_else(|| drive_upload(board, device, settings, uf2_image))
            .or_else(|| {
                settings
                    .programmer
                    .as_ref()
                    .map(|_| Protocol::AvrProgrammer)
            });
        let protocol = crate::detection::transport(board, device, requested);
        Self::selected(Action::Flash, board, device, protocol)
    }

    pub(crate) fn resolve(
        action: Action,
        board: &Board,
        device: Option<&Device>,
        requested: Option<Protocol>,
        mode: EraseMode,
    ) -> Result<Self> {
        let preferred = crate::detection::transport(board, device, requested);
        let usable = |protocol| match action {
            Action::Extract => device.map_or_else(
                || board.supports(protocol) && protocol != Protocol::Uf2,
                |d| extract::supports_endpoint(board, d, protocol),
            ),
            Action::Erase => {
                erase_supported(board, protocol, mode).is_ok()
                    && device.is_none_or(|d| d.compatible_protocol(board, protocol))
            }
            Action::Reset => {
                protocol == preferred
                    && device.map_or_else(
                        || reset::available_offline(board, protocol),
                        |d| reset::available(board, d),
                    )
            }
            Action::Info => {
                board.supports(protocol)
                    && protocol != Protocol::Uf2
                    && device.is_none_or(|d| d.compatible_protocol(board, protocol))
            }
            Action::Flash => unreachable!(),
        };
        if usable(preferred) {
            return Ok(Self::selected(action, board, device, preferred));
        }
        if requested.is_none()
            && device.is_some()
            && let Some(protocol) = [board.protocol]
                .into_iter()
                .chain(board.protocols.iter().copied())
                .chain([Protocol::Swd, Protocol::Jtag, Protocol::AvrProgrammer])
                .find(|&p| usable(p))
        {
            return Ok(Self::selected(action, board, device, protocol));
        }
        if matches!(action, Action::Erase) {
            erase_supported(board, preferred, mode)?;
        }
        bail!(
            "The selected connection cannot perform {action:?} on {} over {}",
            board.name,
            preferred.name()
        )
    }
}

fn drive_upload(
    board: &Board,
    device: Option<&Device>,
    settings: &Settings,
    uf2_image: bool,
) -> Option<Protocol> {
    if settings.protocol.is_none()
        && !settings.require_verify
        && settings.erase == Erase::Page
        && uf2_image
        && board.supports(Protocol::Picoboot)
        && device.is_some_and(|d| {
            d.boot_ready(Protocol::Uf2)
                && d.protocol_access_issue(Protocol::Uf2).is_none()
                && (!d.boot_ready(Protocol::Picoboot)
                    || (d.protocol_access_issue(Protocol::Picoboot).is_some()
                        && !crate::setup::has_winusb_helper()))
        })
    {
        return Some(Protocol::Uf2);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards;

    #[test]
    fn nano_every_usb_modes_select_distinct_silicon_and_boundaries() -> Result<()> {
        for (profile, pid, boot, protocol, start, end) in [
            (
                "arduino-nano-every",
                0x0058,
                None,
                Protocol::Jtag2Updi,
                0,
                49152,
            ),
            (
                "arduino-nano-every-muxto",
                0x5058,
                Some(Protocol::Bossac),
                Protocol::Bossac,
                4096,
                16384,
            ),
        ] {
            let board = boards::get(profile)?;
            let device = Device {
                vid: Some(0x2341),
                pid: Some(pid),
                board_candidates: vec![board.id.clone()],
                ports: vec!["port".into()],
                boot_protocol: boot,
                ..Default::default()
            };
            for action in [Action::Extract, Action::Info, Action::Reset, Action::Erase] {
                let plan = OperationPlan::resolve(
                    action,
                    board,
                    Some(&device),
                    None,
                    board.erase_default,
                )?;
                assert_eq!(plan.protocol, protocol);
                assert_eq!(
                    (plan.profile_range.start, plan.profile_range.end),
                    (start, end)
                );
            }
            assert_eq!(
                OperationPlan::flash(board, Some(&device), &Settings::default(), false).protocol,
                protocol
            );
            let other = if boot.is_some() {
                "arduino-nano-every"
            } else {
                "arduino-nano-every-muxto"
            };
            assert!(!device.compatible(boards::get(other)?));
            assert!(
                OperationPlan::resolve(
                    Action::Extract,
                    board,
                    Some(&device),
                    Some(Protocol::SamBa),
                    board.erase_default
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn explicit_bootloader_swd_access_stays_within_first_four_kibibytes() -> Result<()> {
        let board = boards::get("arduino-nano-every-muxto-bootloader")?;
        let target = Device {
            id: "probe:selected".into(),
            ..Default::default()
        };
        let plan = OperationPlan::resolve(
            Action::Extract,
            board,
            Some(&target),
            None,
            EraseMode::Application,
        )?;
        assert_eq!(
            (
                plan.protocol,
                plan.profile_range.start,
                plan.profile_range.end
            ),
            (Protocol::Swd, 0, 4096)
        );
        assert!(
            OperationPlan::resolve(Action::Erase, board, Some(&target), None, EraseMode::Full)
                .is_err()
        );
        Ok(())
    }
}
