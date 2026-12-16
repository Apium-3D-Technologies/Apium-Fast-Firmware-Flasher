use super::*;
use flash::planner::{Action, Profiles};

impl App {
    pub(super) fn identification_protocol(&self) -> Option<Protocol> {
        if !matches!(
            self.purpose,
            Purpose::Flash | Purpose::Extract | Purpose::Erase
        ) {
            return None;
        }
        let target = self.device.as_ref()?;
        let board = self.profiles.get(self.list_search.index(self.index)?)?;
        let protocol = self.profile_protocol(board);
        flash::can_identify(target, protocol).then_some(protocol)
    }

    pub(super) fn identify_profile(&mut self) {
        let Some(protocol) = self.identification_protocol() else {
            return;
        };
        let Some(target) = self.device.clone() else {
            return;
        };
        let id = self.begin_operation();
        let cancel = self.cancel.clone();
        self.status = format!("Identifying controller over {}…", protocol.name());
        self.spawn_operation(
            id,
            move || flash::identify_protocol(&target, protocol, None, &cancel),
            Message::ProfileIdentified,
        );
    }

    pub(super) fn finish_identification(&mut self, result: Result<flash::IdentityReport>) {
        self.finish_operation();
        self.set_screen(Screen::Profiles);
        if self.cancel.requested() {
            self.status = "Identification cancelled.".into();
            return;
        }
        let identity = match result {
            Ok(report) => report,
            Err(error) => {
                self.status = format!("Identification failed. {error:#}");
                return;
            }
        };
        let Some(target) = self.device.as_ref() else {
            return;
        };
        let Some(action) = Action::for_operation(self.detection_operation()) else {
            return;
        };
        let candidates = Profiles::identified(target, action, &identity);
        if let Some(board) = candidates.automatic {
            self.select_board(board);
            self.status = format!(
                "{} · {} · Profile {}",
                board.mcu,
                identity.protocol.name(),
                board.id
            );
        } else if candidates.choices.is_empty() {
            self.status = "No matching profile. Check the connection and transport.".into();
        } else {
            self.profiles = candidates.choices;
            self.status = "Check the exact board and flash layout before selecting a match.".into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esp_usb_filters_profiles_and_a_read_only_advances_to_file_selection() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.select_device(Some(Device {
            id: "native".into(),
            vid: Some(0x303a),
            pid: Some(0x1001),
            ports: vec!["mock".into()],
            ..Default::default()
        }));
        assert!(app.screen == Screen::Profiles && !app.operation_active());
        assert!(app.profiles.iter().all(|b| b.protocol == Protocol::Esp));
        assert_eq!(app.identification_protocol(), Some(Protocol::Esp));
        assert!(
            app.shortcuts()
                .iter()
                .any(|s| s.contains("F5") && s.contains("reset"))
        );
        let id = app.begin_operation();
        app.message(Message::ProfileIdentified(
            id,
            Ok(flash::IdentityReport {
                device: "native".into(),
                protocol: Protocol::Esp,
                source: "silicon",
                controller_candidates: vec!["esp32c3".into()],
                board_candidates: vec!["esp32-c3".into()],
                silicon_id: None,
                flash_capacity: None,
            }),
        ));
        assert!(app.screen == Screen::Files && !app.operation_active());
        assert_eq!(app.board.unwrap().id, "esp32-c3");
        assert_eq!(app.settings.protocol, Some(Protocol::Esp));
        assert!(app.prepared.is_none());
    }

    #[test]
    fn dfu_geometry_requires_a_layout_even_with_one_catalog_match() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.purpose = Purpose::Erase;
        app.select_device(Some(Device {
            id: "rom".into(),
            boot_protocol: Some(Protocol::Stm32Dfu),
            ..Default::default()
        }));
        assert_eq!(app.identification_protocol(), Some(Protocol::Stm32Dfu));
        let id = app.begin_operation();
        app.message(Message::ProfileIdentified(
            id,
            Ok(flash::IdentityReport {
                device: "rom".into(),
                protocol: Protocol::Stm32Dfu,
                source: "dfu_geometry",
                controller_candidates: vec!["stm32f401cc".into()],
                board_candidates: vec!["stm32f401cc".into()],
                silicon_id: None,
                flash_capacity: None,
            }),
        ));
        assert!(app.screen == Screen::Profiles && app.board.is_none());
        assert_eq!(app.profiles.len(), 1);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::EraseReview && !app.operation_active());
        assert_eq!(app.settings.protocol, Some(Protocol::Stm32Dfu));
    }
}
