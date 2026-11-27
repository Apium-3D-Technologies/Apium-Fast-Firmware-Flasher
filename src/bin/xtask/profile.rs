use std::{fs, io::Write, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

const CONFIG: &str = ".cargo/afk-local.toml";

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Preferences {
    nodebug: bool,
}

pub(super) fn current(root: &Path) -> Result<&'static str> {
    let path = root.join(CONFIG);
    let preferences: Preferences = match fs::read_to_string(&path) {
        Ok(contents) => toml::from_str(&contents)
            .with_context(|| format!("Invalid build preferences in {}.", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Preferences::default(),
        Err(error) => {
            return Err(error).with_context(|| format!("Could not read {}.", path.display()));
        }
    };
    Ok(if preferences.nodebug {
        "nodebug"
    } else {
        "dev"
    })
}

pub(super) fn save(root: &Path, nodebug: bool) -> Result<()> {
    let path = root.join(CONFIG);
    let parent = path.parent().context("Missing preferences directory")?;
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(toml::to_string(&Preferences { nodebug })?.as_bytes())?;
    staged
        .persist(&path)
        .with_context(|| format!("Could not save build preferences in {}.", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_selection_persists_and_can_be_restored() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(current(root.path())?, "dev");
        save(root.path(), true)?;
        assert_eq!(current(root.path())?, "nodebug");
        save(root.path(), false)?;
        assert_eq!(current(root.path())?, "dev");
        Ok(())
    }

    #[test]
    fn corrupt_preferences_are_reported_instead_of_silently_using_debug() -> Result<()> {
        let root = tempfile::tempdir()?;
        save(root.path(), true)?;
        fs::write(root.path().join(CONFIG), "nodebug = 'yes'")?;
        assert!(current(root.path()).is_err());
        Ok(())
    }
}
