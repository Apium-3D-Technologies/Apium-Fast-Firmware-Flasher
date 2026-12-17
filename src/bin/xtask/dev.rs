use std::{
    env,
    ffi::OsStr,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail};

const COMMAND: &str = if cfg!(windows) { "fff.exe" } else { "fff" };
const MARKER: &str = ".fff-installation";
const LOCAL: &str = "local-v1 ";

pub(super) fn executable(messages: &[u8]) -> Result<PathBuf> {
    String::from_utf8_lossy(messages)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|message| {
            (message["reason"] == "compiler-artifact" && message["target"]["name"] == "fff")
                .then(|| message["executable"].as_str().map(PathBuf::from))
                .flatten()
        })
        .ok_or_else(|| anyhow!("Cargo did not report the fff executable."))
}

pub(super) fn install(executable: &Path) -> Result<()> {
    let candidates = user_bins(&user_home()?);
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
    let command = directory.join(COMMAND);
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

fn install_directories() -> Result<Vec<PathBuf>> {
    let home = user_home()?;
    let mut candidates = user_bins(&home).to_vec();
    // Cargo can set CARGO_HOME when it launches xtask. A default installation
    // may still precede that directory in the caller's PATH.
    candidates.push(home.join(".cargo").join("bin"));
    #[cfg(windows)]
    {
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("FFF"));
        }
        candidates.push(home.join("AppData").join("Local").join("FFF"));
    }
    Ok(candidates)
}

pub(super) fn release_destination(name: &str) -> Result<Option<PathBuf>> {
    let candidates = install_directories()?;
    let path = release_path()?;
    select_release_destination(
        &path,
        &candidates,
        name,
        &command_names(name),
        &env::current_dir()?,
    )
}

pub(super) fn installer_destination() -> Result<PathBuf> {
    #[cfg(windows)]
    let directory =
        PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?).join("FFF");
    #[cfg(unix)]
    let directory = user_home()?.join(".local/bin");
    Ok(directory.join(COMMAND))
}

// Treat unknown markers and non-regular files as managed, including broken links.
fn marker(directory: &Path) -> Result<Option<String>> {
    let path = directory.join(MARKER);
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
        Ok(meta) if meta.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Ok(_) => Ok(Some(String::new())),
    }
}

pub(super) fn record_copy(source: &Path, command: &Path) -> Result<()> {
    let digest = super::sha(source)?;
    anyhow::ensure!(
        super::sha(command)? == digest,
        "The installed executable at {} differs from the local build.",
        command.display()
    );
    let directory = command.parent().unwrap();
    if marker(directory)?.is_some_and(|value| !value.starts_with(LOCAL))
        || package_managed(directory)?
    {
        return Ok(());
    }
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    writeln!(staged, "{LOCAL}{digest}")?;
    staged.persist(directory.join(MARKER))?;
    Ok(())
}

fn package_managed(directory: &Path) -> Result<bool> {
    if directory.join("fff-installation-msi").try_exists()? {
        return Ok(true);
    }
    // Cargo records installed binary names in both its legacy and current index.
    if directory.ends_with("bin") {
        for index in [".crates.toml", ".crates2.json"] {
            match fs::read_to_string(directory.parent().unwrap().join(index)) {
                Ok(contents) if contents.contains(&format!("\"{COMMAND}\"")) => return Ok(true),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(false)
}

pub(super) fn uninstall(release: &Path, dev_dir: &Path, dry_run: bool) -> Result<()> {
    let development = ["debug", "nodebug"].map(|profile| dev_dir.join(profile).join(COMMAND));
    let mut directories = install_directories()?;
    directories.sort();
    directories.dedup();
    let mut found = false;
    for directory in directories.into_iter().filter(|path| path.is_absolute()) {
        found |= uninstall_from(&directory, release, &development, dry_run)
            .with_context(|| format!("Checking {}.", directory.display()))?;
    }
    if !found {
        println!("No verified local FFF installation found.");
    }
    Ok(())
}

fn uninstall_from(
    directory: &Path,
    release: &Path,
    development: &[PathBuf],
    dry_run: bool,
) -> Result<bool> {
    let command = directory.join(COMMAND);
    let meta = match command.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let receipt = marker(directory)?;
    if receipt
        .as_ref()
        .is_some_and(|value| !value.starts_with(LOCAL))
        || package_managed(directory)?
    {
        println!("Keeping managed installation at {}.", command.display());
        return Ok(false);
    }
    let local = if meta.is_symlink() && cfg!(unix) {
        // Compare the link itself so a cleaned development build can still be unlinked.
        let target = fs::read_link(&command)?;
        development.contains(&target)
    } else if meta.is_file() {
        let digest = super::sha(&command)?;
        if let Some(value) = &receipt {
            *value == format!("{LOCAL}{digest}\n")
        } else {
            // Older task installs have no receipt. Require a matching local build.
            std::iter::once(release)
                .chain(development.iter().map(PathBuf::as_path))
                .any(|build| build.is_file() && super::sha(build).is_ok_and(|hash| hash == digest))
        }
    } else {
        false
    };
    if !local {
        println!("Keeping unverified command at {}.", command.display());
        return Ok(false);
    }
    if dry_run {
        println!("Would remove {}.", command.display());
    } else {
        fs::remove_file(&command).with_context(|| format!("Removing {}.", command.display()))?;
        if receipt.is_some() {
            fs::remove_file(directory.join(MARKER))?;
        }
        println!("Removed {}.", command.display());
    }
    Ok(true)
}

fn release_path() -> Result<std::ffi::OsString> {
    if let Some(path) = env::var_os("FFF_INSTALL_PATH") {
        return Ok(path);
    }

    // A direct `cargo xtask install` has no caller snapshot. Skip Cargo's
    // runtime search paths beside xtask, which can contain development builds.
    let path = env::var_os("PATH").unwrap_or_default();
    let runner = env::current_exe()?;
    let Some(directory) = runner.parent() else {
        return Ok(path);
    };
    let dependencies = directory.join("deps");
    Ok(env::join_paths(env::split_paths(&path).filter(|entry| {
        !same_directory(entry, directory) && !same_directory(entry, &dependencies)
    }))?)
}

fn select_release_destination(
    path: &OsStr,
    managed: &[PathBuf],
    name: &str,
    command_names: &[String],
    current_dir: &Path,
) -> Result<Option<PathBuf>> {
    let mut earlier_managed = None;
    for entry in env::split_paths(path) {
        if cfg!(windows) && entry.as_os_str().is_empty() {
            continue;
        }
        let directory = current_dir.join(entry);
        let managed = managed
            .iter()
            .any(|candidate| same_directory(&current_dir.join(candidate), &directory));
        if let Some(command) = command_names
            .iter()
            .map(|name| directory.join(name))
            .find(|path| is_command(path))
        {
            if managed
                && command
                    .file_name()
                    .is_some_and(|file| same_path(Path::new(file), Path::new(name)))
            {
                return Ok(Some(command));
            }
            if earlier_managed.is_some() {
                return Ok(earlier_managed);
            }
            bail!(
                "{} resolves first in PATH. Move it after a user installation directory or remove the conflicting PATH entry, then rerun task install.",
                command.display()
            );
        }
        if managed && earlier_managed.is_none() {
            earlier_managed = Some(directory.join(name));
        }
    }
    Ok(earlier_managed)
}

fn same_directory(first: &Path, second: &Path) -> bool {
    same_path(first, second)
        || first
            .canonicalize()
            .ok()
            .zip(second.canonicalize().ok())
            .is_some_and(|(first, second)| same_path(&first, &second))
}

fn same_path(first: &Path, second: &Path) -> bool {
    #[cfg(windows)]
    return first
        .as_os_str()
        .as_encoded_bytes()
        .eq_ignore_ascii_case(second.as_os_str().as_encoded_bytes());
    #[cfg(not(windows))]
    return first == second;
}

fn is_command(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

fn command_names(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let stem = name.strip_suffix(".exe").unwrap_or(name);
        let extensions = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        std::iter::once(format!("{stem}.ps1"))
            .chain(
                extensions
                    .split(';')
                    .filter(|extension| {
                        extension.strip_prefix('.').is_some_and(|part| {
                            !part.is_empty()
                                && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                        })
                    })
                    .map(|extension| format!("{stem}{}", extension.to_ascii_lowercase())),
            )
            .collect()
    }
    #[cfg(not(windows))]
    vec![name.to_owned()]
}

fn user_home() -> Result<PathBuf> {
    env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .context("Cannot determine the user home directory for the fff command.")
}

fn user_bins(home: &Path) -> [PathBuf; 2] {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cargo"));
    [home.join(".local/bin"), cargo_home.join("bin")]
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
    let staged = staging.path().join("fff");
    symlink(executable, &staged)?;
    fs::rename(staged, command)?;
    Ok(())
}

#[cfg(windows)]
fn link(executable: &Path, command: &Path) -> Result<()> {
    // Copying an exe works without Windows' symlink privileges and preserves argv.
    super::copy_executable(executable, command)?;
    record_copy(executable, command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_command(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "existing installation").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn uninstall_previews_then_removes_only_the_recorded_copy() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path();
        let source = directory.join("build");
        let command = directory.join(COMMAND);
        write_command(&source);
        fs::copy(&source, &command)?;
        record_copy(&source, &command)?;
        fs::write(&source, "next build")?;
        let remove = |preview| uninstall_from(directory, &source, &[], preview);
        assert!(remove(true)?);
        assert!(command.exists() && directory.join(MARKER).exists());
        assert!(remove(false)?);
        assert!(!command.exists() && !directory.join(MARKER).exists());
        assert_eq!(fs::read_to_string(&source)?, "next build");
        assert!(!remove(false)?);
        Ok(())
    }

    #[test]
    fn uninstall_preserves_replaced_and_unverified_commands() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path();
        let source = directory.join("build");
        let command = directory.join(COMMAND);
        write_command(&source);
        write_command(&command);
        record_copy(&source, &command)?;
        fs::write(&command, "replacement")?;
        assert!(!uninstall_from(directory, &source, &[], false)?);
        fs::remove_file(directory.join(MARKER))?;
        assert!(!uninstall_from(directory, &source, &[], false)?);
        assert_eq!(fs::read_to_string(command)?, "replacement");
        Ok(())
    }

    #[test]
    fn managed_installations_take_precedence_over_matching_builds() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path().join("bin");
        let source = temp.path().join("build");
        let command = directory.join(COMMAND);
        write_command(&source);
        write_command(&command);
        for (marker, value) in [
            (directory.join(MARKER), "quick-install-v1\n".into()),
            (directory.join(MARKER), "unknown\n".into()),
            (directory.join("fff-installation-msi"), "msi-v1\n".into()),
            (
                temp.path().join(".crates.toml"),
                format!("[v1]\n'fff 1.0' = [\"{COMMAND}\"]"),
            ),
            (
                temp.path().join(".crates2.json"),
                format!(r#"{{"installs":{{"fff 1.0":{{"bins":["{COMMAND}"]}}}}}}"#),
            ),
        ] {
            fs::write(&marker, &value)?;
            assert!(!uninstall_from(&directory, &source, &[], false)?);
            assert!(command.exists());
            assert_eq!(fs::read_to_string(&marker)?, value);
            fs::remove_file(marker)?;
        }
        // Legacy copies without a marker can still be matched to the local release.
        assert!(uninstall_from(&directory, &source, &[], false)?);
        assert!(source.exists() && !command.exists());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_only_unlinks_known_development_targets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = temp.path();
        let command = directory.join(COMMAND);
        let release = directory.join("release");
        let development = [directory.join("debug/fff")];
        write_command(&release);
        link(&release, &command)?;
        assert!(!uninstall_from(directory, &release, &development, false)?);
        assert_eq!(fs::read_link(&command)?, release);
        link(&development[0], &command)?;
        assert!(uninstall_from(directory, &release, &development, false)?);
        assert!(!command.is_symlink() && release.exists());
        Ok(())
    }

    #[test]
    fn release_updates_the_first_managed_command_even_with_a_cargo_home_override() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let default_cargo = home.join(".cargo").join("bin");
        let custom_cargo = home.join("custom cargo").join("bin");
        let installer = home.join("installer");
        let name = "fff.exe";
        for directory in [&default_cargo, &custom_cargo, &installer] {
            write_command(&directory.join(name));
        }
        let path = env::join_paths([&default_cargo, &installer, &custom_cargo]).unwrap();
        assert_eq!(
            select_release_destination(
                &path,
                &[custom_cargo, installer, default_cargo.clone()],
                name,
                &[name.into()],
                home
            )
            .unwrap(),
            Some(default_cargo.join(name))
        );
    }

    #[test]
    fn release_uses_an_earlier_managed_directory_or_reports_a_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let managed = home.join("managed");
        let foreign = home.join("foreign");
        let name = "fff.exe";
        let names = ["fff.ps1".to_owned(), name.to_owned()];
        let wrapper = foreign.join("fff.ps1");
        write_command(&wrapper);
        let choose = |directories: [&PathBuf; 2]| {
            select_release_destination(
                &env::join_paths(directories).unwrap(),
                std::slice::from_ref(&managed),
                name,
                &names,
                home,
            )
        };
        assert_eq!(
            choose([&managed, &foreign]).unwrap(),
            Some(managed.join(name))
        );
        assert!(
            choose([&foreign, &managed])
                .unwrap_err()
                .to_string()
                .contains(&wrapper.display().to_string())
        );
        assert!(
            select_release_destination(OsStr::new(""), &[], name, &names, home)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn reads_cargo_artifact_including_custom_target_paths() {
        let messages = br#"{"reason":"compiler-artifact","target":{"name":"dependency"},"executable":null}
{"reason":"compiler-artifact","target":{"name":"fff"},"executable":"/custom build/aarch64/debug/fff"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(
            executable(messages).unwrap(),
            Path::new("/custom build/aarch64/debug/fff")
        );
        assert!(executable(b"{\"reason\":\"build-finished\",\"success\":true}").is_err());
    }

    #[test]
    fn selects_user_bin_in_path_order() {
        let root = env::temp_dir().join("fff-path-test");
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
        let command = temp.path().join("fff");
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
