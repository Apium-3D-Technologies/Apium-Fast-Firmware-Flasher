//! Picking a connection is passive. Only a verified programming endpoint can write.
use super::*;
use crate::{
    detection,
    usb_name::{self, fff},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Native,
    Programming,
    ManualDfu,
    Wired,
    Dfu,
    Running,
}

impl Route {
    pub(super) fn for_device(d: &Device) -> Option<Self> {
        if fff::wired(d) {
            return Some(Self::Wired);
        }
        if usb_name::due_dfu(d) {
            return Some(Self::Dfu);
        }
        if fff::detected(d).is_some() && d.location.is_some() && d.ports.len() == 1 {
            return Some(Self::Running);
        }
        if d.boot_protocol.is_some() {
            return None;
        }
        if d.board_candidates
            .iter()
            .any(|id| id == "arduino-due-native")
        {
            return Some(Self::Native);
        }
        let m = stock(d)?;
        Some(if m.board == "arduino-due-programming" {
            Self::Programming
        } else {
            Self::ManualDfu
        })
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Native => "Prepare Native USB",
            Self::Programming => "Switch to Native USB",
            Self::ManualDfu => "Enter 16U2 DFU",
            Self::Wired => "Wired ISP via SAM-BA",
            Self::Dfu => "16U2 DFU",
            Self::Running => "FFF Bridge · USB DFU",
        }
    }

    pub(super) fn needs_setup(self) -> bool {
        matches!(self, Self::Native | Self::Programming | Self::ManualDfu)
    }

    fn accepts(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Programming, Self::Native | Self::Wired | Self::Dfu)
                | (Self::ManualDfu, Self::Dfu)
                | (Self::Native, Self::Wired)
        )
    }
}

fn stock(d: &Device) -> Option<&'static fff::Model> {
    if !matches!(d.vid, Some(0x2341 | 0x2a03)) {
        return None;
    }
    let pid = d.pid?;
    fff::MODELS.iter().find(|m| m.stock.contains(&pid))
}

fn replacement(previous: &Device, devices: &[Device]) -> Option<Device> {
    let route = Route::for_device(previous)?;
    let socket = previous.location.as_ref()?;
    let mut candidates = devices
        .iter()
        .filter(|d| d.location.as_ref() == Some(socket));
    let next = candidates.next()?;
    if candidates.next().is_some() || !route.accepts(Route::for_device(next)?) {
        return None;
    }
    Some(next.clone())
}

impl App {
    pub(super) fn bridge_route(&self) -> Option<Route> {
        self.device.as_ref().and_then(Route::for_device)
    }

    pub(super) fn select_bridge(&mut self) {
        let Some(d) = self.device.as_ref() else {
            return;
        };
        let model = match self.bridge_route() {
            Some(Route::Native) => fff::MODELS
                .iter()
                .find(|m| m.board == "arduino-due-programming"),
            Some(Route::Programming | Route::ManualDfu) => stock(d),
            Some(Route::Running) => fff::detected(d),
            Some(Route::Wired | Route::Dfu) => None,
            None => {
                self.status = "Choose a supported ATmega16U2 connection.".into();
                return;
            }
        };
        if let Some(model) = model {
            self.select_board(boards::get(model.board).expect("FFF Bridge profile"));
        } else {
            self.profile_back = Screen::Devices;
            self.profiles = fff::MODELS
                .iter()
                .map(|m| boards::get(m.board).expect("FFF Bridge profile"))
                .collect();
            self.set_screen(Screen::Profiles);
            self.status =
                "Choose the board connected to the 16U2. FFF checks its firmware before writing."
                    .into();
        }
    }

    pub(super) fn native_touch(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(detection::due_read_transition)
    }

    pub(super) fn bridge_hint(&self) -> Option<&'static str> {
        Some(match self.bridge_route()? {
            route if route.needs_setup() && self.device.as_ref()?.location.is_none() => {
                "[ESC] Select the new port after reconnecting"
            }
            Route::Programming | Route::ManualDfu => "[ENTER] Check the same USB socket",
            Route::Native if self.native_touch() => "[ENTER] Start SAM-BA without erasing",
            Route::Native => "[ENTER] Check for SAM-BA",
            Route::Wired => "[ENTER] Confirm wiring and flash",
            Route::Dfu | Route::Running => "[ENTER] Install FFF Bridge",
        })
    }

    pub(super) fn check_bridge(&mut self) {
        let Some(target) = self.device.clone() else {
            return;
        };
        let Some(route) = self.bridge_route() else {
            return;
        };
        match route {
            Route::Wired | Route::Dfu | Route::Running => self.start_bootloader(),
            Route::Native | Route::Programming | Route::ManualDfu => {
                if target.location.is_none() {
                    self.status =
                        "USB location unavailable. Press Esc and select the new port manually."
                            .into();
                    return;
                }
                let touch = route == Route::Native && self.native_touch();
                let id = self.begin_operation();
                self.status = if touch {
                    "Starting Native SAM-BA"
                } else {
                    "Checking USB connection"
                }
                .into();
                let cancel = self.cancel.clone();
                let sender = self.sender.clone();
                self.spawn_operation(
                    id,
                    move || {
                        let snapshot = devices::scan()?;
                        if let Some(next) = replacement(&target, &snapshot) {
                            return Ok(next);
                        }
                        if touch {
                            // Only the versioned FFF application promises a non-erasing transition.
                            let current = target.revalidate(&snapshot)?;
                            anyhow::ensure!(
                                detection::due_read_transition(&current) && current.location == target.location,
                                "Native USB identity changed. Select the connection again."
                            );
                            flash::enter_bootloader_for(
                                boards::get("arduino-due-native")?,
                                current,
                                false,
                                false,
                                &cancel,
                                |p| {
                                    let _ = sender.send(Message::Progress(id, p));
                                },
                            )?;
                            if let Some(next) = replacement(&target, &devices::scan()?) {
                                return Ok(next);
                            }
                        }
                        Err(anyhow!(
                            "No matching connection at this USB socket. Retry or press Esc to select a new port."
                        ))
                    },
                    Message::BridgePrepared,
                );
            }
        }
    }

    pub(super) fn finish_bridge_setup(&mut self, result: Result<Device>) {
        self.finish_operation();
        self.set_screen(Screen::Review);
        match result {
            Ok(d) => {
                self.device = Some(d);
                self.status =
                    "Connection changed. Review the board and wiring before proceeding.".into();
            }
            Err(error) => self.status = format!("{error:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn port(pid: u16, location: &str) -> Device {
        Device {
            vid: Some(if pid == 0x6124 || pid == 0x2fef {
                0x03eb
            } else {
                0x2341
            }),
            pid: Some(pid),
            location: Some(location.into()),
            ports: vec!["COM1".into()],
            boot_protocol: (pid == 0x6124).then_some(Protocol::SamBa),
            board_candidates: if pid == 0x003e {
                vec!["arduino-due-native".into()]
            } else {
                vec![]
            },
            ..Default::default()
        }
    }

    #[test]
    fn only_follow_the_selected_socket_and_expected_mode() {
        let stock = port(0x003d, "one");
        let native = port(0x003e, "one");
        let rom = port(0x6124, "one");
        let dfu = port(0x2fef, "one");
        assert!(replacement(&stock, &[port(0x6124, "other")]).is_none());
        assert!(replacement(&stock, &[rom.clone(), dfu.clone()]).is_none());
        assert!(replacement(&stock, std::slice::from_ref(&native)).is_some());
        assert!(replacement(&native, std::slice::from_ref(&rom)).is_some());
        assert!(replacement(&native, std::slice::from_ref(&dfu)).is_none());
        assert!(replacement(&stock, &[dfu]).is_some());
        assert!(replacement(&port(0x0043, "one"), &[rom]).is_none());
        assert!(Route::for_device(&port(0x0123, "one")).is_none());
    }
}
