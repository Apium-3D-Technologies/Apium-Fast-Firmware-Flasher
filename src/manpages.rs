use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

use anyhow::{Context, Result};
use clap::CommandFactory;

use crate::{VERSION, cli::Cli};

/// Private process entry point; deliberately excluded from the CLI and manuals.
pub const WORKER_ARGUMENT: &str = "--__afk-update-man-pages";

/// Launch before parsing CLI arguments so even --help and --version update docs.
/// The worker owns its lifetime and never holds the caller's terminal or pipes.
pub fn start_background_update() {
    let Ok(executable) = env::current_exe() else {
        return;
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
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    if let Ok(mut child) = command.spawn() {
        // Reap the worker while the TUI runs, without delaying short CLI calls.
        let _ = thread::Builder::new()
            .name("afk-manpages".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

pub fn update_local() -> Result<()> {
    let out = user_directory()?;
    fs::create_dir_all(&out)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(out.join(".afk.lock"))?;
    // Concurrent launches serialize here, entirely within the background worker.
    lock.lock()?;
    generate(&out)
}

fn user_directory() -> Result<PathBuf> {
    #[cfg(windows)]
    let directory = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join("AppData/Local")))
        .map(|directory| directory.join("afk/man/man1"));
    #[cfg(not(windows))]
    let directory = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
        .map(|directory| directory.join("man/man1"));
    directory.context("Could not find the user manpage directory.")
}

/// Shared by the runtime updater and release packaging.
pub fn generate(out: &Path) -> Result<()> {
    fs::create_dir_all(out)?;
    let mut cli = Cli::command();
    cli.build();
    render_command(cli, "afk".into(), out)
}

fn render_command(command: clap::Command, name: String, out: &Path) -> Result<()> {
    let children: Vec<_> = command
        .get_subcommands()
        .filter(|child| !child.is_hide_set() && child.get_name() != "help")
        .cloned()
        .collect();
    let mut page = Vec::new();
    clap_mangen::Man::new(command.display_name(&name))
        .title(&name)
        .source(format!("afk {VERSION}"))
        .manual("User Commands")
        .render(&mut page)?;
    if name == "afk" {
        writeln!(
            page,
            r".SH SEE ALSO
.BR afk-detect (1),
.BR afk-flash (1),
.BR afk-alias (1),
.BR afk-guide (1)"
        )?;
    } else {
        writeln!(
            page,
            r".SH SEE ALSO
.BR afk (1),
.BR afk-guide (1)"
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_stale_pages_and_preserves_unchanged_pages() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path().join("afk.1");
        fs::write(&root, "outdated manual")?;
        generate(directory.path())?;
        let page = fs::read_to_string(&root)?;
        assert!(page.contains(&format!("afk {VERSION}")));
        assert!(!page.contains("outdated manual"));
        assert!(directory.path().join("afk-alias-rename.1").is_file());
        assert!(!directory.path().join("afk-__helper-smoke-test.1").exists());
        let modified = fs::metadata(&root)?.modified()?;
        generate(directory.path())?;
        assert_eq!(fs::metadata(&root)?.modified()?, modified);
        Ok(())
    }
}
