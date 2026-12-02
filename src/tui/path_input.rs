use std::{
    env, fs,
    path::{self, Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;

#[derive(Default)]
pub(super) struct PathInput {
    pub value: String,
    cursor: usize,
    pub selected: bool,
}

impl PathInput {
    pub fn new(value: String) -> Self {
        Self {
            selected: true,
            ..Self::at_end(value)
        }
    }

    pub fn at_end(value: String) -> Self {
        Self {
            cursor: value.len(),
            value,
            selected: false,
        }
    }

    pub fn insert(&mut self, text: &str) {
        if self.selected {
            self.value.clear();
            self.cursor = 0;
            self.selected = false;
        }
        self.value.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    pub fn edit(&mut self, key: KeyEvent) {
        // Windows reports AltGr input as Ctrl+Alt, including backslashes on some layouts.
        let control = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        let previous = self.value[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        let next = self.cursor
            + self.value[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match key.code {
            KeyCode::Char('a') if control => self.selected = true,
            KeyCode::Home => self.move_to(0),
            KeyCode::End => self.move_to(self.value.len()),
            KeyCode::Left => self.move_to(if self.selected { 0 } else { previous }),
            KeyCode::Right => self.move_to(if self.selected {
                self.value.len()
            } else {
                next
            }),
            KeyCode::Backspace | KeyCode::Delete if self.selected => self.insert(""),
            KeyCode::Backspace => {
                self.value.drain(previous..self.cursor);
                self.cursor = previous;
            }
            KeyCode::Delete => {
                self.value.drain(self.cursor..next);
            }
            KeyCode::Char(character) if !control && !character.is_control() => {
                self.insert(character.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }

    fn move_to(&mut self, cursor: usize) {
        self.cursor = cursor;
        self.selected = false;
    }

    pub fn complete(
        &mut self,
        directory: Option<&Path>,
        eligible: impl Fn(&Path) -> bool,
    ) -> Result<String> {
        self.selected = false;
        let before = &self.value[..self.cursor];
        if before == "~" || is_drive_letter(before) {
            self.insert(path::MAIN_SEPARATOR_STR);
            return Ok(String::new());
        }

        let start = before
            .rfind(path::is_separator)
            .map_or(0, |index| index + 1);
        let end = self.value[self.cursor..]
            .find(path::is_separator)
            .map_or(self.value.len(), |index| self.cursor + index);
        let separator = before[..start]
            .chars()
            .next_back()
            .unwrap_or(path::MAIN_SEPARATOR);
        let prefix = &before[start..];
        if self.cursor == self.value.len() && matches!(prefix, "." | "..") {
            self.insert(separator.encode_utf8(&mut [0; 4]));
            return Ok(String::new());
        }
        let base = resolve_path(directory, &before[..start])?;
        let mut matches = Vec::new();
        for entry in fs::read_dir(&base)
            .with_context(|| format!("Could not read {}", base.display()))?
            .flatten()
        {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if (!prefix.starts_with('.') && name.starts_with('.')) || !starts_with(&name, prefix) {
                continue;
            }
            let path = entry.path();
            let is_dir = path.is_dir();
            if is_dir || (end == self.value.len() && path.is_file() && eligible(&path)) {
                matches.push((name, is_dir));
            }
        }
        matches.sort_unstable();
        let Some((first, is_dir)) = matches.first() else {
            return Ok("No matching paths.".into());
        };
        if matches.len() == 1 {
            let mut completion = first.clone();
            if *is_dir && end == self.value.len() {
                completion.push(separator);
            }
            self.replace(start, end, &completion);
            return Ok(String::new());
        }

        let shared = matches
            .iter()
            .skip(1)
            .fold(first.as_str(), |shared, (name, _)| {
                let count = shared
                    .chars()
                    .zip(name.chars())
                    .take_while(|(left, right)| left == right)
                    .map(|(ch, _)| ch.len_utf8())
                    .sum::<usize>();
                &shared[..count]
            });
        if shared.len() > prefix.len() && (self.cursor == end || shared.len() >= end - start) {
            self.replace(start, end, shared);
        }
        let suggestions = matches
            .iter()
            .take(5)
            .map(|(name, is_dir)| {
                let name = clean_path_label(name);
                if *is_dir {
                    format!("{name}{separator}")
                } else {
                    name
                }
            })
            .collect::<Vec<_>>();
        let remainder = matches.len() - suggestions.len();
        let mut status = format!("Matches: {}", suggestions.join("  "));
        if remainder > 0 {
            status.push_str(&format!("  (+{remainder} more)"));
        }
        Ok(status)
    }

    fn replace(&mut self, start: usize, end: usize, text: &str) {
        self.value.replace_range(start..end, text);
        self.move_to(start + text.len());
    }

    pub fn visible(&self, width: u16) -> (&str, u16) {
        visible_path(&self.value, self.cursor, width.saturating_sub(1))
    }
}

pub(super) fn resolve_path(directory: Option<&Path>, input: &str) -> Result<PathBuf> {
    let mut absolute = if let Some(rest) = input.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(path::is_separator))
    {
        env::home_dir()
            .context("Could not determine your home directory")?
            .join(rest.trim_start_matches(path::is_separator))
    } else if is_drive_letter(input) {
        PathBuf::from(format!("{input}\\"))
    } else if let Some(directory) = directory {
        directory.join(input)
    } else {
        PathBuf::from(input)
    };
    if !absolute.is_absolute() {
        absolute = path::absolute(absolute).context("Could not resolve the absolute path")?;
    }

    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    Ok(normalized)
}

pub(super) fn explorer_directory() -> Option<PathBuf> {
    let home = env::home_dir();
    desktop_directory(home.as_deref())
        .filter(|path| path.is_dir())
        .or_else(|| home.filter(|path| path.is_dir()))
        .or_else(|| env::current_dir().ok())
        .or_else(|| cfg!(unix).then(|| PathBuf::from("/")))
}

#[cfg(windows)]
fn desktop_directory(home: Option<&Path>) -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath},
    };

    let mut raw = ptr::null_mut();
    // The shell allocates and null-terminates the path for the current user.
    unsafe {
        let status = SHGetKnownFolderPath(&FOLDERID_Desktop, 0, ptr::null_mut(), &mut raw);
        let path = if status >= 0 && !raw.is_null() {
            let length = (0..).take_while(|&index| *raw.add(index) != 0).count();
            Some(PathBuf::from(OsString::from_wide(
                std::slice::from_raw_parts(raw, length),
            )))
        } else {
            None
        };
        CoTaskMemFree(raw.cast());
        path.or_else(|| home.map(|home| home.join("Desktop")))
    }
}

#[cfg(not(windows))]
fn desktop_directory(home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    #[cfg(target_os = "linux")]
    {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        if let Ok(dirs) = fs::read_to_string(config.join("user-dirs.dirs"))
            && let Some(value) = dirs.lines().find_map(|line| {
                line.trim()
                    .strip_prefix("XDG_DESKTOP_DIR=")?
                    .strip_prefix('"')?
                    .strip_suffix('"')
            })
        {
            let value = value.replace("\\\\", "\\").replace("\\\"", "\"");
            if value == "$HOME" {
                return Some(home.to_owned());
            }
            if let Some(relative) = value.strip_prefix("$HOME/") {
                return Some(home.join(relative));
            }
            let path = PathBuf::from(value);
            if path.is_absolute() {
                return Some(path);
            }
        }
    }
    Some(home.join("Desktop"))
}

fn is_drive_letter(input: &str) -> bool {
    cfg!(windows) && matches!(input.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

fn starts_with(name: &str, prefix: &str) -> bool {
    if cfg!(windows) {
        name.to_lowercase().starts_with(&prefix.to_lowercase())
    } else {
        name.starts_with(prefix)
    }
}

pub(super) fn visible_path(value: &str, cursor: usize, width: u16) -> (&str, u16) {
    let before = &value[..cursor];
    let mut column = 0;
    let mut start = cursor;
    for (index, _) in before.char_indices().rev() {
        let span = Line::raw(&value[index..cursor]).width();
        if span > usize::from(width) {
            break;
        }
        column = span as u16;
        start = index;
    }
    (&value[start..], column)
}

pub(super) fn clean_path_label(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}
