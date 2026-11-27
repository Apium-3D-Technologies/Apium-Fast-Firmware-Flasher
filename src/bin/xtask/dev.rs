use std::{
    env,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};

pub(super) fn executable(messages: &[u8]) -> Result<PathBuf> {
    String::from_utf8_lossy(messages)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|message| {
            (message["reason"] == "compiler-artifact" && message["target"]["name"] == "afk")
                .then(|| message["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .ok_or_else(|| anyhow!("Cargo did not report the afk executable."))
}

pub(super) fn install(executable: &Path) -> Result<()> {
    let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .context("Cannot determine the user home directory for the afk command.")?;
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"));
    let candidates = [home.join(".local/bin"), cargo_home.join("bin")];
    let path = env::var_os("PATH").unwrap_or_default();
    let on_path = bin_on_path(&path, &candidates);
    let directory = on_path.clone().unwrap_or_else(|| {
        if cfg!(windows) {
            candidates[1].clone()
        } else {
            candidates[0].clone()
        }
    });
    fs::create_dir_all(&directory)
        .with_context(|| format!("Could not create {}.", directory.display()))?;
    let command = directory.join(if cfg!(windows) { "afk.exe" } else { "afk" });
    link(executable, &command).with_context(|| {
        format!(
            "Could not install the development command at {}.",
            command.display()
        )
    })?;
    eprintln!(
        "Development command: {} -> {}",
        command.display(),
        executable.display()
    );
    if on_path.is_none() {
        eprintln!("Add it to this shell session's PATH:");
        let directory = directory.to_string_lossy();
        if cfg!(windows) {
            eprintln!(
                "  $env:PATH = '{}' + ';' + $env:PATH",
                directory.replace('\'', "''")
            );
        } else {
            eprintln!(
                "  export PATH='{}':\"$PATH\"",
                directory.replace('\'', "'\\''")
            );
        }
    }
    Ok(())
}

fn bin_on_path(path: &OsStr, candidates: &[PathBuf]) -> Option<PathBuf> {
    env::split_paths(path)
        .find(|entry| entry.is_absolute() && candidates.iter().any(|candidate| entry == candidate))
}

#[cfg(unix)]
fn link(executable: &Path, command: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;

    if let Ok(metadata) = fs::symlink_metadata(command) {
        anyhow::ensure!(
            metadata.file_type().is_symlink(),
            "{} already exists and is not a symlink. Move it aside to use the development binary.",
            command.display()
        );
    }
    // Rename a staged link so rebuilding never leaves a partially written command.
    let staging = tempfile::tempdir_in(command.parent().unwrap())?;
    let staged = staging.path().join("afk");
    symlink(executable, &staged)?;
    fs::rename(staged, command)?;
    Ok(())
}

#[cfg(windows)]
fn link(executable: &Path, command: &Path) -> Result<()> {
    // Copying an exe works without Windows' symlink privileges and preserves argv.
    let staged = tempfile::NamedTempFile::new_in(command.parent().unwrap())?;
    fs::copy(executable, staged.path())?;
    staged.persist(command)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cargo_artifact_including_custom_target_paths() {
        let messages = br#"{"reason":"compiler-artifact","target":{"name":"dependency"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"afk"},"executable":"/custom build/aarch64/debug/afk"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(
            executable(messages).unwrap(),
            Path::new("/custom build/aarch64/debug/afk")
        );
        assert!(executable(b"{\"reason\":\"build-finished\",\"success\":true}").is_err());
    }

    #[test]
    fn selects_user_bin_in_path_order() {
        let root = env::temp_dir().join("afk-path-test");
        let local = root.join(".local/bin");
        let cargo = root.join(".cargo/bin");
        let path =
            env::join_paths([root.join("system/bin"), cargo.clone(), local.clone()]).unwrap();
        assert_eq!(
            bin_on_path(&path, &[local.clone(), cargo.clone()]),
            Some(cargo)
        );
        assert_eq!(bin_on_path(OsStr::new(""), &[local]), None);
    }

    #[cfg(unix)]
    #[test]
    fn refreshes_links_and_preserves_unrelated_files() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first binary");
        let second = temp.path().join("second binary");
        let command = temp.path().join("afk");
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        link(&first, &command).unwrap();
        link(&second, &command).unwrap();
        assert_eq!(fs::read_to_string(&command).unwrap(), "second");
        fs::write(&second, "rebuilt").unwrap();
        assert_eq!(fs::read_to_string(&command).unwrap(), "rebuilt");
        fs::remove_file(&command).unwrap();
        fs::write(&command, "existing installation").unwrap();
        assert!(link(&second, &command).is_err());
        assert_eq!(
            fs::read_to_string(&command).unwrap(),
            "existing installation"
        );
    }
}
