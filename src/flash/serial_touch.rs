//! Isolate Windows serial control calls from the foreground cancellation loop.
use std::{
    fs,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use super::Job;

/// Private entry point, handled before CLI parsing and background maintenance.
pub const WORKER_ARGUMENT: &str = "--__fff-touch-nano-every";
const TIMEOUT: Duration = Duration::from_secs(5);

pub fn worker(path: &Path) -> Result<()> {
    super::touch_1200(path)
}

pub(super) fn execute(path: &Path, job: &Job<'_>) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(WORKER_ARGUMENT).arg(path);
    supervise(&mut command, path, TIMEOUT, job)
}

fn supervise(command: &mut Command, path: &Path, timeout: Duration, job: &Job<'_>) -> Result<()> {
    job.check()?;
    // A file keeps diagnostics available without blocking on pipe EOF if a
    // terminated process remains stuck inside driver cleanup.
    let diagnostics = tempfile::NamedTempFile::new()?;
    let child = command
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(diagnostics.reopen()?))
        .spawn()
        .context("Could not start the Nano Every serial reset worker")?;
    let mut worker = Worker(child);
    let deadline = Instant::now() + timeout;
    loop {
        job.check()?;
        if let Some(status) = worker.0.try_wait()? {
            let detail = fs::read_to_string(diagnostics.path())?;
            ensure!(
                status.success(),
                "Could not switch Nano Every on {} to UPDI mode: {}",
                path.display(),
                detail.trim()
            );
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "Nano Every serial reset on {} timed out. The Windows serial driver did not respond; reconnect the board before retrying.",
                path.display()
            );
        }
        job.wait()?;
    }
}

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|status| status.is_some()) {
            return;
        }
        let _ = self.0.kill();
        // Windows process termination is asynchronous and may wait on a driver.
        // Give normal termination time to release the port, with a firm bound.
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.0.try_wait().is_ok_and(|status| status.is_none()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(25));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::{Cancel, Cancelled, Evidence};

    // Run this test in a child test process, with no board or serial driver.
    #[test]
    #[ignore]
    fn blocked_driver_worker() {
        match std::env::var("FFF_TEST_SERIAL_TOUCH").as_deref() {
            Ok("block") => loop {
                thread::park();
            },
            Ok("fail") => panic!("simulated serial control failure"),
            _ => {}
        }
    }

    fn blocked_worker() -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--ignored",
            "--nocapture",
            "--exact",
            "flash::serial_touch::tests::blocked_driver_worker",
        ]);
        command.env("FFF_TEST_SERIAL_TOUCH", "block");
        command
    }

    #[test]
    fn serial_reset_preserves_worker_success_and_errors() {
        let job = Job {
            cancel: &Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let mut command = blocked_worker();
        command.env("FFF_TEST_SERIAL_TOUCH", "success");
        supervise(&mut command, Path::new("COM25"), TIMEOUT, &job).unwrap();
        command.env("FFF_TEST_SERIAL_TOUCH", "fail");
        let error = supervise(&mut command, Path::new("COM25"), TIMEOUT, &job).unwrap_err();
        assert!(error.to_string().contains("COM25"), "{error:#}");
        assert!(
            error
                .to_string()
                .contains("simulated serial control failure"),
            "{error:#}"
        );
    }

    #[test]
    fn blocked_serial_reset_times_out() {
        let job = Job {
            cancel: &Cancel::default(),
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let start = Instant::now();
        let error = supervise(
            &mut blocked_worker(),
            Path::new("COM25"),
            Duration::from_millis(100),
            &job,
        )
        .unwrap_err();
        assert!(error.to_string().contains("COM25 timed out"), "{error:#}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn blocked_serial_reset_can_be_cancelled() {
        let cancel = Cancel::default();
        let signal = cancel.clone();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            signal.request();
        });
        let job = Job {
            cancel: &cancel,
            progress: &mut |_| {},
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let start = Instant::now();
        let error =
            supervise(&mut blocked_worker(), Path::new("COM25"), TIMEOUT, &job).unwrap_err();
        sender.join().unwrap();
        assert!(error.is::<Cancelled>(), "{error:#}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
