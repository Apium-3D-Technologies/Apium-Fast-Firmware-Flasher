//! Passive operation planning shared by the CLI, TUI and offline previews.
use super::*;
use crate::{boards, detection::Operation, firmware::ImageHint};

/// Transport evidence common to active identification and MCU information.
pub(crate) fn identity_transport(target: &Device) -> Option<Protocol> {
    if target.id.starts_with("probe:") {
        Some(Protocol::Swd)
    } else if target.boot_ready(Protocol::Picoboot) {
        Some(Protocol::Picoboot)
    } else {
        target.boot_protocol.or_else(|| {
            (target.esp_serial_jtag() && target.ports.len() == 1).then_some(Protocol::Esp)
        })
    }
}

pub(crate) fn identification_protocols(
    target: &Device,
    hint: &ImageHint,
    requested: Option<Protocol>,
) -> Vec<Protocol> {
    let explicit = requested.or_else(|| identity_transport(target));
    let possible = |p| {
        if !super::can_identify(target, p) {
            return false;
        }
        boards::all()
            .iter()
            .any(|b| target.compatible_protocol(b, p) && hint.matches(b, p))
    };
    if let Some(protocol) = explicit {
        return possible(protocol).then_some(protocol).into_iter().collect();
    }
    if target.ports.len() != 1 || crate::detection::firmware_reported_controller(target).is_some() {
        return Vec::new();
    }
    // Never send a UART handshake just because the port exists. An addressed
    // image can rule out all serial protocols except STM32 ROM.
    let mut serial: Vec<_> = [Protocol::Esp, Protocol::Stk500v1, Protocol::Stk500v2]
        .into_iter()
        .filter(|&p| possible(p))
        .collect();
    if serial.is_empty() && matches!(hint, ImageHint::Hex(_)) && possible(Protocol::Stm32Uart) {
        serial.push(Protocol::Stm32Uart);
    }
    serial
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Flash,
    Erase,
    Extract,
    Info,
    Reset,
}

impl Action {
    pub(crate) fn protocols(self, board: &Board) -> Vec<Protocol> {
        let mut protocols = board.available_protocols();
        // The Due supports SWD readback only, through the programming layout.
        if self == Self::Extract && board.reset == crate::boards::Reset::DueProgramming {
            protocols.push(Protocol::Swd);
        }
        protocols
    }

    pub(crate) fn for_operation(operation: Operation) -> Option<Self> {
        Some(match operation {
            Operation::Flash => Self::Flash,
            Operation::Erase => Self::Erase,
            Operation::Extract => Self::Extract,
            Operation::Reset => Self::Reset,
            Operation::McuInfo => Self::Info,
            _ => return None,
        })
    }

    /// The same predicate drives discovery, profile menus and execution plans.
    /// Access issues are handled separately so setup can repair an explicit selection.
    pub(crate) fn supports(
        self,
        board: &Board,
        device: Option<&Device>,
        protocol: Protocol,
        mode: EraseMode,
    ) -> bool {
        let compatible = || {
            board.supports(protocol)
                && device.is_none_or(|d| d.compatible_protocol(board, protocol))
        };
        match self {
            Self::Flash => compatible(),
            Self::Extract => device.map_or_else(
                || board.supports(protocol) && protocol != Protocol::Uf2,
                |d| extract::supports_endpoint(board, d, protocol),
            ),
            Self::Erase => compatible() && erase_supported(board, protocol, mode).is_ok(),
            Self::Reset => device.map_or_else(
                || reset::available_offline(board, protocol),
                |d| {
                    protocol == crate::detection::transport(board, Some(d), None)
                        && reset::available(board, d)
                },
            ),
            Self::Info => protocol != Protocol::Uf2 && compatible(),
        }
    }

    pub(crate) fn selectable(self, board: &Board, device: &Device, protocol: Protocol) -> bool {
        device.protocol_access_issue(protocol).is_none()
            && (self.supports(board, Some(device), protocol, board.erase_default)
                || (self == Self::Erase
                    && [EraseMode::Application, EraseMode::Full]
                        .into_iter()
                        .any(|mode| self.supports(board, Some(device), protocol, mode))))
    }
}

/// A short list is not proof of identity. In particular a generic adapter,
/// file size or DFU geometry alone cannot establish the installed layout.
pub(crate) struct Profiles {
    pub automatic: Option<&'static Board>,
    pub choices: Vec<&'static Board>,
}

impl Profiles {
    pub(crate) fn connected(
        device: &Device,
        operation: Operation,
        requested: Option<Protocol>,
    ) -> Self {
        let action = Action::for_operation(operation);
        let known = crate::detection::board(device).or_else(|| {
            matches!(
                operation,
                Operation::Reset | Operation::Bootloader | Operation::McuInfo
            )
            .then(|| crate::detection::pico_rom_profile(device))
            .flatten()
        });
        let choices: Vec<_> = crate::detection::profiles_for(device, operation)
            .filter(|b| {
                requested.is_none_or(|p| action.is_some_and(|a| a.selectable(b, device, p)))
            })
            .filter(|b| {
                !device.esp_serial_jtag() || requested.is_some() || b.protocol == Protocol::Esp
            })
            .collect();
        Self {
            automatic: known.filter(|b| choices.iter().any(|c| c.id == b.id)),
            choices,
        }
    }

    pub(crate) fn identified(device: &Device, action: Action, identity: &IdentityReport) -> Self {
        let protocol = identity.protocol;
        let choices: Vec<_> = identity
            .board_candidates
            .iter()
            .filter_map(|id| boards::get(id).ok())
            .filter(|b| {
                identity
                    .controller_candidates
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&b.mcu))
            })
            .filter(|b| {
                device.board_candidates.is_empty() || device.board_candidates.contains(&b.id)
            })
            .filter(|b| action.selectable(b, device, protocol))
            .collect();
        let automatic =
            if identity.controller_candidates.len() != 1 || identity.source == "dfu_geometry" {
                None
            } else if let [only] = choices.as_slice() {
                // A transport filter cannot prove that a board has no protected
                // bootloader. Other layouts on the same silicon still matter.
                let conflicting_layout = boards::all().iter().any(|b| {
                    b.mcu == only.mcu
                        && b.protocol != Protocol::AvrProgrammer
                        && (b.flash_start != only.flash_start || b.flash_end != only.flash_end)
                });
                (identity.board_candidates.len() == 1
                    && (!conflicting_layout
                        || crate::detection::board(device).is_some_and(|b| b.id == only.id)))
                .then_some(*only)
            } else if action == Action::Flash {
                choices
                    .iter()
                    .copied()
                    .find(|b| b.auto_flash == Some(protocol))
            } else {
                None
            };
        Self { automatic, choices }
    }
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
            identity_source: if device.is_some_and(|d| {
                d.board_candidates.len() == 1 && d.board_candidates.contains(&board.id)
            }) {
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
        let usable = |protocol| action.supports(board, device, protocol, mode);
        if usable(preferred) {
            return Ok(Self::selected(action, board, device, preferred));
        }
        if requested.is_none()
            && device.is_some()
            && let Some(protocol) = action.protocols(board).into_iter().find(|&p| usable(p))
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
    fn a_single_transport_match_does_not_prove_the_installed_bootloader() {
        let target = Device {
            ports: vec!["mock".into()],
            ..Default::default()
        };
        let identity = IdentityReport {
            device: target.id.clone(),
            protocol: Protocol::Stm32Uart,
            source: "silicon",
            silicon_id: None,
            flash_capacity: Some(512 * 1024),
            controller_candidates: vec!["stm32f446".into()],
            board_candidates: vec!["nucleo-f446re".into()],
        };
        for action in [Action::Flash, Action::Erase, Action::Extract] {
            let profiles = Profiles::identified(&target, action, &identity);
            assert!(profiles.automatic.is_none());
            assert_eq!(profiles.choices.len(), 1);
        }
    }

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
