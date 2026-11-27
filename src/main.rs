fn main() -> std::process::ExitCode {
    if std::env::args_os().len() == 2
        && std::env::args_os().nth(1).as_deref()
            == Some(std::ffi::OsStr::new(afk::manpages::WORKER_ARGUMENT))
    {
        return match afk::manpages::update_local() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(_) => std::process::ExitCode::FAILURE,
        };
    }
    #[cfg(target_os = "macos")]
    match launch_from_app_bundle() {
        Ok(true) => return std::process::ExitCode::SUCCESS,
        Ok(false) => {}
        Err(error) => {
            eprintln!("afk: {error:#}");
            return std::process::ExitCode::FAILURE;
        }
    }
    afk::manpages::start_background_update();
    afk::cli::run(std::env::args_os()).into()
}

#[cfg(target_os = "macos")]
fn launch_from_app_bundle() -> anyhow::Result<bool> {
    use std::{ffi::OsStr, io::IsTerminal, process::Command};

    use anyhow::{Context, ensure};

    if std::env::args_os().len() != 1
        || std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
    {
        return Ok(false);
    }
    let executable = std::env::current_exe()?;
    let mut parents = executable.ancestors().skip(1);
    if parents.next().and_then(std::path::Path::file_name) != Some(OsStr::new("MacOS"))
        || parents.next().and_then(std::path::Path::file_name) != Some(OsStr::new("Contents"))
        || parents.next().and_then(std::path::Path::extension) != Some(OsStr::new("app"))
    {
        return Ok(false);
    }

    let status = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(
            r#"on run arguments
    set commandLine to quoted form of (item 1 of arguments)
    tell application "/System/Applications/Utilities/Terminal.app"
        activate
        do script commandLine
    end tell
end run"#,
        )
        .arg("--")
        .arg(executable)
        .status()
        .context("Could not open Terminal for afk")?;
    ensure!(status.success(), "Terminal could not start the afk TUI.");
    Ok(true)
}
