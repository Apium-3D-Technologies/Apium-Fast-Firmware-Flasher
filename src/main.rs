fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let entry = args.next();
    let katapult = match entry.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some(fff::katapult::remote::AGENT_ARGUMENT) if args.next().is_none() => {
            Some(fff::katapult::remote::agent())
        }
        Some(fff::katapult::remote::WORKER_ARGUMENT) => Some(
            match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                Some(id) if args.next().is_none() => fff::katapult::remote::worker(id),
                _ => Err(anyhow::anyhow!("Expected one Katapult job ID")),
            },
        ),
        _ => None,
    };
    if let Some(result) = katapult {
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("fff: {error:#}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    if entry.as_deref()
        == Some(std::ffi::OsStr::new(
            fff::access::PORT_USAGE_WORKER_ARGUMENT,
        ))
    {
        return match fff::access::port_usage_worker(std::env::args_os().skip(2)) {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(_) => std::process::ExitCode::FAILURE,
        };
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--fff-refresh-groups")) {
        if let Err(error) = fff::access::resume_group_worker() {
            eprintln!("fff: {error:#}");
        }
        return std::process::ExitCode::FAILURE;
    }
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            fff::flash::SERIAL_TOUCH_WORKER_ARGUMENT,
        ))
    {
        return match std::env::args_os().nth(2) {
            Some(path) if std::env::args_os().len() == 3 => {
                match fff::flash::serial_touch_worker(std::path::Path::new(&path)) {
                    Ok(()) => std::process::ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("{error:#}");
                        std::process::ExitCode::FAILURE
                    }
                }
            }
            _ => std::process::ExitCode::FAILURE,
        };
    }
    if std::env::args_os().len() == 2
        && std::env::args_os().nth(1).as_deref()
            == Some(std::ffi::OsStr::new(fff::manpages::WORKER_ARGUMENT))
    {
        return match fff::manpages::update_local() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(_) => std::process::ExitCode::FAILURE,
        };
    }
    #[cfg(target_os = "macos")]
    match launch_from_app_bundle() {
        Ok(true) => return std::process::ExitCode::SUCCESS,
        Ok(false) => {}
        Err(error) => {
            eprintln!("fff: {error:#}");
            return std::process::ExitCode::FAILURE;
        }
    }
    fff::manpages::start_background_update();
    fff::cli::run(std::env::args_os()).into()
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
        .context("Could not open Terminal for fff")?;
    ensure!(status.success(), "Terminal could not start the fff TUI.");
    Ok(true)
}
