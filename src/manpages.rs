use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::CommandFactory;

use crate::{VERSION, cli::Cli};

/// Private process entry point; deliberately excluded from the CLI and manuals.
pub const WORKER_ARGUMENT: &str = "--__fff-update-man-pages";

/// Register manuals at startup and install the first Unix manuals before returning.
/// The worker owns its lifetime and never holds the caller's terminal or pipes.
pub fn refresh_local() {
    #[cfg(unix)]
    if prepare_unix_manpages().unwrap_or(false) {
        return;
    }
    if let Ok(executable) = env::current_exe() {
        spawn_worker(&executable);
    }
}

#[cfg(unix)]
fn prepare_unix_manpages() -> Result<bool> {
    let out = user_directory()?;
    #[cfg(target_os = "linux")]
    if let Some(home) = env::home_dir() {
        // Check the user configuration even when the manuals are up to date.
        let _ = register_manpath(&home, out.parent().context("Missing manual search root")?);
    }
    if fs::read(out.join(".fff-version")).is_ok_and(|version| version == VERSION.as_bytes())
        && out.join("fff.1").is_file()
    {
        return Ok(false);
    }
    let lock = open_lock(&out)?;
    // Keep the CLI responsive if another process is already installing manuals.
    if lock.try_lock().is_err() {
        return Ok(false);
    }
    update_locked(&out)?;
    Ok(true)
}

#[cfg(not(windows))]
fn spawn_worker(executable: &Path) {
    use std::{
        process::{Command, Stdio},
        thread,
    };

    let mut command = Command::new(executable);
    command
        .arg(WORKER_ARGUMENT)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    if let Ok(mut child) = command.spawn() {
        // Reap the worker while the TUI runs, without delaying short CLI calls.
        let _ = thread::Builder::new()
            .name("fff-manpages".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(windows)]
fn spawn_worker(executable: &Path) {
    use std::{ffi::OsString, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW},
    };

    let executable = executable.as_os_str();
    let application: Vec<_> = executable.encode_wide().chain([0]).collect();
    let mut arguments = OsString::from("\"");
    arguments.push(executable);
    arguments.push("\" ");
    arguments.push(WORKER_ARGUMENT);
    let mut command_line: Vec<_> = arguments.encode_wide().chain([0]).collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();

    // Command can pass on inheritable pipe handles even with Stdio::null().
    // The worker may wait for the lock while the caller waits for pipe EOF.
    // SAFETY: Both strings are NUL-terminated, the command line is writable,
    // and the startup and process structures have the required layout.
    let started = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0, // Do not inherit handles.
            CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &startup,
            &mut process,
        )
    };
    if started != 0 {
        // SAFETY: On success CreateProcessW returns two owned handles.
        // Closing them leaves the worker running independently.
        unsafe {
            CloseHandle(process.hThread);
            CloseHandle(process.hProcess);
        }
    }
}

pub fn update_local() -> Result<()> {
    let out = user_directory()?;
    let lock = open_lock(&out)?;
    lock.lock()?;
    update_locked(&out)
}

fn open_lock(out: &Path) -> Result<fs::File> {
    fs::create_dir_all(out)?;
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(out.join(".fff.lock"))?)
}

fn update_locked(out: &Path) -> Result<()> {
    generate(out)?;
    #[cfg(unix)]
    {
        let stamp = out.join(".fff-version");
        if !fs::read(&stamp).is_ok_and(|version| version == VERSION.as_bytes()) {
            let mut staged = tempfile::NamedTempFile::new_in(out)?;
            staged.write_all(VERSION.as_bytes())?;
            staged.persist(stamp)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn register_manpath(home: &Path, root: &Path) -> Result<()> {
    use std::{
        io::Read,
        os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    };

    let root = root.as_os_str().as_bytes();
    // man-db reads this directive as one whitespace-delimited path.
    if root.contains(&b':') || root.iter().any(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let mut config = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join(".manpath"))?;
    if !config.metadata()?.is_file() || config.try_lock().is_err() {
        return Ok(());
    }

    let mut existing = Vec::new();
    config.read_to_end(&mut existing)?;
    let registered = existing.split(|byte| *byte == b'\n').any(|line| {
        let mut fields = line
            .split(u8::is_ascii_whitespace)
            .filter(|field| !field.is_empty());
        fields.next() == Some(b"MANDATORY_MANPATH") && fields.next() == Some(root)
    });
    if !registered {
        let mut entry = b"\n# FFF manual pages\nMANDATORY_MANPATH ".to_vec();
        entry.extend_from_slice(root);
        entry.push(b'\n');
        config.write_all(&entry)?;
    }
    Ok(())
}

fn user_directory() -> Result<PathBuf> {
    #[cfg(windows)]
    let directory = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join("AppData/Local")))
        .map(|directory| directory.join("fff/man/man1"));
    #[cfg(not(windows))]
    let directory = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
        .map(|directory| directory.join("man/man1"));
    directory.context("Could not find the user manpage directory.")
}

/// Generate manuals for the running build.
pub fn generate(out: &Path) -> Result<()> {
    generate_from(Cli::command(), out)
}

#[cfg(feature = "maintainer")]
pub fn generate_for_package(out: &Path, windows: bool) -> Result<()> {
    use clap::Subcommand;

    let cli = Cli::command();
    let cli = match (cfg!(windows), windows) {
        (false, true) => crate::cli::WindowsCommand::augment_subcommands(cli),
        (true, false) => cli.mut_subcommand("wsl-bridge", |command| command.hide(true)),
        _ => cli,
    };
    generate_from(cli, out)
}

fn generate_from(cli: clap::Command, out: &Path) -> Result<()> {
    fs::create_dir_all(out)?;
    let mut cli = cli.disable_help_subcommand(true);
    cli.build();
    let stale_bridge_page = cli
        .find_subcommand("wsl-bridge")
        .is_none_or(clap::Command::is_hide_set)
        .then_some("fff-wsl-bridge.1");
    render_command(cli, "fff".into(), out)?;
    for obsolete in ["fff-mcu-info.1", "fff-doctor.1"]
        .into_iter()
        .chain(stale_bridge_page)
    {
        match fs::remove_file(out.join(obsolete)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn render_command(mut command: clap::Command, name: String, out: &Path) -> Result<()> {
    let children: Vec<_> = command
        .get_subcommands()
        .filter(|child| !child.is_hide_set() && child.get_name() != "help")
        .cloned()
        .collect();
    let examples = command
        .get_after_long_help()
        .or_else(|| command.get_after_help())
        .and_then(|help| {
            help.to_string()
                .strip_prefix("Examples\n")
                .map(str::to_owned)
        });
    if examples.is_some() {
        command = command
            .after_long_help(clap::builder::Resettable::Reset)
            .after_help(clap::builder::Resettable::Reset);
    }
    // clap_mangen omits visible aliases from its option descriptions.
    let aliases = command
        .get_arguments()
        .filter(|arg| !arg.is_hide_set())
        .filter_map(|arg| {
            let name = arg.get_long()?;
            let aliases = arg.get_visible_aliases()?;
            Some(format!("--{name}  --{}", aliases.join(", --")))
        })
        .collect::<Vec<_>>();
    let usage = command.render_usage().to_string();
    let mut generated = Vec::new();
    clap_mangen::Man::new(command.display_name(&name))
        .title(&name)
        .source(format!("fff {VERSION}"))
        .manual("User Commands")
        .render(&mut generated)?;
    let generated = String::from_utf8(generated)?;
    let mut page = Vec::with_capacity(generated.len());
    // Use the CLI grammar, including required option operands and usage overrides.
    if let Some((header, body)) = generated.split_once(".SH SYNOPSIS\n")
        && let Some((_, description)) = body.split_once(".SH DESCRIPTION\n")
        && let Some(usage) = usage.strip_prefix("Usage: ")
    {
        page.write_all(header.as_bytes())?;
        writeln!(page, ".SH SYNOPSIS")?;
        write_command_lines(&mut page, usage)?;
        writeln!(page, ".SH DESCRIPTION")?;
        page.write_all(description.as_bytes())?;
    } else {
        page.extend_from_slice(generated.as_bytes());
    }
    if !aliases.is_empty() {
        writeln!(page, ".SH ALIASES")?;
        write_command_lines(&mut page, &aliases.join("\n"))?;
    }
    if let Some(examples) = examples {
        writeln!(page, ".SH EXAMPLES\n.RS")?;
        write_command_lines(&mut page, &examples)?;
        writeln!(page, ".RE")?;
    }
    let related: &[&str] = match name.as_str() {
        "fff" => &[
            "fff-list",
            "fff-detect",
            "fff-info",
            "fff-flash",
            "fff-erase",
            "fff-reset",
            "fff-extract",
            "fff-rename",
            "fff-setup",
            "fff-guide",
        ],
        "fff-list" => &["fff", "fff-detect", "fff-boards", "fff-info"],
        "fff-detect" => &["fff", "fff-list", "fff-info", "fff-setup"],
        "fff-info" => &["fff", "fff-list", "fff-boards", "fff-setup"],
        "fff-flash" | "fff-erase" | "fff-reset" | "fff-extract" => &[
            "fff",
            "fff-list",
            "fff-detect",
            "fff-boards",
            "fff-info",
            "fff-guide",
        ],
        "fff-rename" => &["fff", "fff-list", "fff-alias-set"],
        "fff-setup" => &["fff", "fff-list", "fff-guide"],
        _ => &["fff", "fff-guide"],
    };
    writeln!(page, ".SH SEE ALSO")?;
    for (index, related_name) in related.iter().enumerate() {
        let separator = if index + 1 == related.len() { "" } else { "," };
        writeln!(page, ".BR {related_name} (1){separator}")?;
    }
    let destination = out.join(format!("{name}.1"));
    if fs::read(&destination).ok().as_deref() != Some(page.as_slice()) {
        let mut staged = tempfile::NamedTempFile::new_in(out)?;
        staged.write_all(&page)?;
        staged.persist(destination)?;
    }
    for child in children {
        let child_name = format!("{name}-{}", child.get_name());
        render_command(child, child_name, out)?;
    }
    Ok(())
}

fn write_command_lines(out: &mut impl Write, commands: &str) -> std::io::Result<()> {
    writeln!(out, ".nf")?;
    for line in commands.lines() {
        let line = line.trim_start().replace('\\', r"\e").replace('-', r"\-");
        writeln!(out, r"\&{line}")?;
    }
    writeln!(out, ".fi")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_stale_pages_and_preserves_unchanged_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("fff.1");
        fs::write(&root, "outdated manual")?;
        for obsolete in ["fff-mcu-info.1", "fff-doctor.1"] {
            fs::write(directory.path().join(obsolete), "outdated manual")?;
        }
        let bridge = directory.path().join("fff-wsl-bridge.1");
        fs::write(&bridge, "outdated bridge manual")?;
        generate(directory.path())?;
        let page = fs::read_to_string(&root)?;
        assert!(page.contains(&format!("fff {VERSION}")));
        assert!(!page.contains("outdated manual"));
        assert!(directory.path().join("fff-alias-rename.1").is_file());
        assert!(!directory.path().join("fff-__helper-smoke-test.1").exists());
        assert!(!directory.path().join("fff-mcu-info.1").exists());
        assert!(!directory.path().join("fff-doctor.1").exists());
        assert_eq!(bridge.exists(), cfg!(windows));
        assert_eq!(page.contains(r"wsl\-bridge"), cfg!(windows));
        if cfg!(windows) {
            assert!(fs::read_to_string(bridge)?.contains("usbipd"));
        }
        let modified = fs::metadata(&root)?.modified()?;
        generate(directory.path())?;
        assert_eq!(fs::metadata(&root)?.modified()?, modified);
        Ok(())
    }

    #[cfg(feature = "maintainer")]
    #[test]
    fn packaged_manuals_follow_the_target_platform() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("fff.1");
        let bridge = directory.path().join("fff-wsl-bridge.1");
        generate_for_package(directory.path(), true)?;
        assert!(bridge.is_file());
        assert!(fs::read_to_string(&root)?.contains(r"wsl\-bridge"));
        generate_for_package(directory.path(), false)?;
        assert!(!bridge.exists());
        assert!(!fs::read_to_string(root)?.contains(r"wsl\-bridge"));
        Ok(())
    }

    #[test]
    fn manuals_show_current_command_forms_and_keep_examples_on_separate_lines() -> Result<()> {
        let directory = tempfile::tempdir()?;
        generate(directory.path())?;
        let read = |name| fs::read_to_string(directory.path().join(format!("{name}.1")));

        let root = read("fff")?;
        assert!(!root.contains('\x1b'));
        assert!(read("fff-version")?.contains("installed FFF version"));
        assert!(root.contains(".BR fff-list (1)") && root.contains(".BR fff-detect (1)"));
        let list = read("fff-list")?;
        assert!(list.contains(r"\&fff list \-\-json"));
        assert!(list.contains(".BR fff-detect (1)"));
        let detect = read("fff-detect")?;
        assert!(!detect.contains('\x1b'));
        assert!(detect.contains("unplug") && detect.contains("Ctrl+C"));
        assert!(detect.contains(r"\&fff detect \-\-raw\-output \-\-timeout 10000"));
        assert!(detect.contains("124"));
        assert!(detect.contains(".BR fff-list (1)"));
        assert!(root.contains(".BR fff-info (1)"));
        assert!(!root.contains("fff-help"));
        assert!(!root.contains(r"fff\-help"));

        let info = read("fff-info")?;
        assert!(info.contains(r"\&fff info [OPTIONS] [TARGET]"));
        let examples = info.split_once(".SH EXAMPLES\n.RS\n.nf\n").unwrap().1;
        assert!(
            examples
                .lines()
                .any(|line| line == r"\&fff info ARDUINO\-UNO\-R3")
        );
        assert!(
            examples
                .lines()
                .any(|line| line == r"\&fff info \-\-auto \-\-no\-reset")
        );
        assert!(!info.contains(r"\-\-allow\-reset"));

        let flash = read("fff-flash")?;
        assert!(flash.contains(r"\-\-show\-device\-path  \-\-sdp"));
        assert!(flash.contains(r"\-\-concise  \-\-c, \-\-compact"));
        assert!(flash.contains(r"\-\-nqa  \-\-no\-questions\-asked, \-\-force"));
        assert!(flash.contains(".SH SYNOPSIS\n.nf\n\\&fff flash [OPTIONS] <TARGET> <FIRMWARE>\n"));
        assert!(flash.contains(r"\&fff flash [OPTIONS] [TARGET] \-\-segment <ADDRESS=FILE>..."));
        assert!(flash.contains(r"\&fff flash pico blink.uf2 \-\-dry\-run"));
        let alias = read("fff-alias-set")?;
        assert!(alias.contains(r"\&fff alias set [OPTIONS] \-\-device <DEVICE> <NAME>"));
        Ok(())
    }
}
