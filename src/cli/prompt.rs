use std::io::{self, IsTerminal, Write};

use anyhow::Result;
use crossterm::{
    cursor::{Hide, MoveToColumn, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, Clear, ClearType},
};

use crate::access::PortConflict;

use super::{
    reports,
    terminal::{self as style, HEADING, KEY, TITLE},
};

pub(super) fn ask_port_release(conflict: &PortConflict) -> Result<bool> {
    let action = "Terminate the listed processes and continue";
    let description = if interactive() && terminal::size().is_ok_and(|(width, _)| width >= 24) {
        reports::panel(&format!("Serial port in use\n{conflict}"))
    } else {
        conflict.to_string()
    };
    ask(&description, action)
}

fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stderr().is_terminal()
        // Native Windows console input works independently of the TERM variable.
        && (cfg!(windows) || std::env::var_os("TERM").as_deref() != Some("dumb".as_ref()))
}

pub(crate) fn ask(description: &str, action: &str) -> Result<bool> {
    if !interactive() {
        return ask_line(description, action);
    }
    let styled = style::styled_stderr();
    let mut output = io::stderr().lock();
    writeln!(output, "{description}\n")?;
    writeln!(
        output,
        "{} {}?",
        style::highlight("?", KEY, styled),
        style::highlight(action, TITLE, styled)
    )?;
    output.flush()?;

    let _input = PromptInput::start(&mut output)?;
    let mut selection = Selection::default();
    loop {
        execute!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
        let width = terminal::size().map_or(80, |(width, _)| usize::from(width));
        write!(output, "{}", choices(selection.yes, styled, width))?;
        output.flush()?;
        match event::read()? {
            Event::Key(key) => {
                if let Some(accepted) = selection.handle(key) {
                    execute!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
                    // Raw mode requires an explicit carriage return with the newline.
                    writeln!(output, "  {}\r", if accepted { "Yes" } else { "No" })?;
                    output.flush()?;
                    return Ok(accepted);
                }
            }
            // Pasted text must not confirm a destructive operation.
            Event::Paste(_) | Event::Resize(_, _) => {}
            _ => {}
        }
    }
}

/// Terminal-only target/profile picker. No fallback to stdin in scripted output.
pub(crate) fn select(description: &str, choices: &[String]) -> Result<usize> {
    anyhow::ensure!(!choices.is_empty(), "No choices available");
    let mut output = io::stderr().lock();
    writeln!(output, "{description}")?;
    for (index, choice) in choices.iter().enumerate() {
        writeln!(output, "  {}. {choice}", index + 1)?;
    }
    let _input = PromptInput::start(&mut output)?;
    let mut selected = 0;
    loop {
        execute!(output, MoveToColumn(0), Clear(ClearType::CurrentLine))?;
        write!(
            output,
            "› {}  (↑/↓ select, Enter continue, Esc cancel)",
            choices[selected]
        )?;
        output.flush()?;
        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match key.code {
                KeyCode::Up => selected = (selected + choices.len() - 1) % choices.len(),
                KeyCode::Down | KeyCode::Tab => selected = (selected + 1) % choices.len(),
                KeyCode::Enter => {
                    writeln!(output, "\r")?;
                    return Ok(selected);
                }
                KeyCode::Esc => anyhow::bail!("Selection cancelled"),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    anyhow::bail!("Selection cancelled")
                }
                _ => {}
            }
        }
    }
}

fn ask_line(description: &str, action: &str) -> Result<bool> {
    let mut output = io::stderr().lock();
    writeln!(output, "{description}\n{action}? [y/N] ")?;
    output.flush()?;
    drop(output);
    let mut reply = String::new();
    io::stdin().read_line(&mut reply)?;
    Ok(matches!(
        reply.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "j" | "ja"
    ))
}

#[derive(Default)]
pub(crate) struct Selection {
    pub(crate) yes: bool,
}

impl Selection {
    pub(crate) fn handle(&mut self, key: KeyEvent) -> Option<bool> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D'))
        {
            return Some(false);
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return None;
        }
        match key.code {
            KeyCode::Enter => return Some(self.yes),
            KeyCode::Esc => return Some(false),
            KeyCode::Left | KeyCode::Up | KeyCode::Char('n' | 'N') => self.yes = false,
            KeyCode::Right | KeyCode::Down | KeyCode::Char('y' | 'Y' | 'j' | 'J') => {
                self.yes = true
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char(' ') => self.yes = !self.yes,
            _ => {}
        }
        None
    }
}

fn choices(yes: bool, styled: bool, width: usize) -> String {
    if width < 18 {
        return if yes { " N  ›Y" } else { "›N   Y" }.into();
    }
    let no = if yes { "  No " } else { "› No " };
    let accept = if yes { "› Yes " } else { "  Yes " };
    let mut text = format!(
        "  {}  {}",
        style::highlight(no, if yes { TITLE } else { KEY.bold().invert() }, styled),
        style::highlight(accept, if yes { HEADING.invert() } else { TITLE }, styled),
    );
    if width >= 64 {
        text.push_str("   ←/→ Select · Enter Confirm · Esc Cancel");
    }
    text
}

struct PromptInput {
    was_raw: bool,
}

impl PromptInput {
    fn start(output: &mut impl Write) -> io::Result<Self> {
        let was_raw = terminal::is_raw_mode_enabled()?;
        terminal::enable_raw_mode()?;
        let input = Self { was_raw };
        execute!(output, Hide, EnableBracketedPaste)?;
        Ok(input)
    }
}

impl Drop for PromptInput {
    fn drop(&mut self) {
        let _ = execute!(io::stderr(), DisableBracketedPaste, Show);
        if !self.was_raw {
            let _ = terminal::disable_raw_mode();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn enter_defaults_to_no_and_yes_requires_selection_then_confirmation() {
        let mut selection = Selection::default();
        assert_eq!(selection.handle(press(KeyCode::Enter)), Some(false));
        assert_eq!(selection.handle(press(KeyCode::Right)), None);
        assert!(selection.yes);
        assert_eq!(selection.handle(press(KeyCode::Enter)), Some(true));
        assert_eq!(selection.handle(press(KeyCode::Left)), None);
        assert_eq!(selection.handle(press(KeyCode::Enter)), Some(false));
    }

    #[test]
    fn escape_and_ctrl_c_cancel_even_when_yes_is_selected() {
        for key in [
            press(KeyCode::Esc),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut selection = Selection { yes: true };
            assert_eq!(selection.handle(key), Some(false));
        }
    }

    #[test]
    fn shortcuts_select_and_repeated_or_released_enter_never_confirms() {
        for shortcut in ['y', 'Y', 'j', 'J'] {
            let mut selection = Selection::default();
            assert_eq!(selection.handle(press(KeyCode::Char(shortcut))), None);
            assert!(selection.yes);
            for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
                let mut key = press(KeyCode::Enter);
                key.kind = kind;
                assert_eq!(selection.handle(key), None);
            }
            assert_eq!(selection.handle(press(KeyCode::Char('n'))), None);
            assert!(!selection.yes);
        }
    }

    #[test]
    fn selection_is_visible_without_color_and_hints_fit_narrow_terminals() {
        assert!(choices(false, false, 80).contains("› No"));
        assert!(choices(true, false, 80).contains("› Yes"));
        assert!(!choices(false, false, 80).contains('\x1b'));
        for width in [8, 12, 24] {
            let narrow = choices(false, false, width);
            assert!(narrow.chars().count() < width);
            assert!(!narrow.contains("Enter"));
        }
    }
}
