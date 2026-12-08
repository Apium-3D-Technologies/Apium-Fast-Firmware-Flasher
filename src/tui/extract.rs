use super::*;
use flash::extract::{Plan, destination_parent};

impl App {
    pub(super) fn extract_protocol(&self, board: &Board, target: &Device) -> Option<Protocol> {
        flash::extract::transport(board, target, self.settings.protocol)
    }

    pub(super) fn prompt_extract_name(&mut self, directory: PathBuf) {
        let Some(board) = self.board else { return };
        let stem = format!("{}-0x{:08x}", board.id, board.flash_start);
        let filename = format!("{stem}.bin");
        let filename =
            if !self.is_showcase() && directory.join(&filename).symlink_metadata().is_ok() {
                (2..)
                    .map(|index| format!("{stem}-{index}.bin"))
                    .find(|name| directory.join(name).symlink_metadata().is_err())
                    .unwrap_or(filename)
            } else {
                filename
            };
        self.start_input(Edit::ExtractFilename(directory), filename);
        self.input.selected = true;
    }

    pub(super) fn confirm_extract_name(&mut self, directory: &Path, name: &str) -> Result<()> {
        let path = Path::new(name);
        let mut components = path.components();
        anyhow::ensure!(
            matches!(components.next(), Some(std::path::Component::Normal(_)))
                && components.next().is_none()
                && !name.contains(is_separator),
            "Enter a filename for the selected folder"
        );
        let filename = if path.extension().is_none() {
            format!("{name}.bin")
        } else {
            name.to_owned()
        };
        self.choose_extract_output(directory.join(filename))
    }

    pub(super) fn choose_extract_output(&mut self, output: PathBuf) -> Result<()> {
        if !self.is_showcase() {
            destination_parent(&output)?;
        }
        self.extract_output = Some(output);
        self.set_screen(Screen::Review);
        Ok(())
    }

    pub(super) fn start_extract(&mut self) {
        let (Some(board), Some(target), Some(output)) =
            (self.board, self.device.clone(), self.extract_output.clone())
        else {
            return;
        };
        let Some(protocol) = self.extract_protocol(board, &target) else {
            self.status = "The selected connection cannot read firmware for this profile.".into();
            return;
        };
        let plan = Plan {
            board,
            target,
            protocol,
            programmer: self.settings.programmer.clone(),
            baud: self.settings.baud,
            output,
            manifest: None,
        };
        let operation = self.begin_operation();
        self.status = "Starting firmware extraction…".into();
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::extract::execute(plan, &cancel, |progress| {
                    let _ = sender.send(Message::Progress(operation, progress));
                })
            },
            Message::ExtractFinished,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_can_be_selected_for_readback_through_an_external_probe() -> Result<()> {
        use crate::detection::{Operation, profiles_for};

        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let probe = Device {
            id: "probe:1234:5678".into(),
            ..Device::default()
        };
        assert!(profiles_for(&probe, Operation::Flash).all(|board| board.mcu != "sam3x8e"));
        app.open_home_item(home::EXTRACT);
        app.select_device(Some(probe));
        assert!(app.screen == Screen::Profiles);
        let due = app
            .profiles
            .iter()
            .filter(|board| board.mcu == "sam3x8e")
            .copied()
            .collect::<Vec<_>>();
        let [due] = due.as_slice() else {
            panic!("Expected one Due profile for SWD")
        };
        app.select_board(due);
        assert!(app.screen == Screen::Files);
        assert_eq!(app.settings.protocol, Some(Protocol::Swd));
        assert_eq!(due.flash_start..due.flash_end, 0x0008_0000..0x0010_0000);
        Ok(())
    }

    #[test]
    fn extract_explorer_prompts_for_folders_and_uses_direct_filename() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let subfolder = folder.path().join("subfolder");
        fs::create_dir(&subfolder)?;
        let (sender, _) = mpsc::channel();
        let mut app = App::with_context(
            sender,
            aliases::Aliases::default(),
            String::new(),
            Some(folder.path().into()),
        );
        app.purpose = Purpose::Extract;
        app.board = Some(boards::get("arduino-uno-r3")?);
        app.open_firmware_explorer();
        assert_eq!(app.directory.as_deref(), Some(folder.path()));
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Enter));
        let default = "arduino-uno-r3-0x00000000.bin";
        assert!(matches!(&app.edit, Some(Edit::ExtractFilename(path)) if path == folder.path()));
        assert_eq!(app.input.value, default);
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Review);
        assert_eq!(app.extract_output, Some(folder.path().join(default)));

        fs::write(folder.path().join(default), b"existing dump")?;
        app.key(key(KeyCode::Esc));
        app.key(key(KeyCode::Enter));
        assert_eq!(app.input.value, "arduino-uno-r3-0x00000000-2.bin");

        app.key(key(KeyCode::Esc));
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Right));
        assert_eq!(app.directory.as_deref(), Some(subfolder.as_path()));
        app.key(key(KeyCode::Tab));
        app.path_input.as_mut().unwrap().insert("backup.bin");
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Review && app.edit.is_none());
        assert_eq!(app.extract_output, Some(subfolder.join("backup.bin")));
        app.open_firmware_explorer();
        assert_eq!(app.directory.as_deref(), Some(folder.path()));
        Ok(())
    }
}
