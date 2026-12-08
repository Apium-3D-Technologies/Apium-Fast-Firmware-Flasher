use super::{Job, Stage, touch_1200};

pub(super) fn boot_candidate(
    snapshot: &[Device],
    target: &Device,
    board: &crate::boards::Board,
    protocol: Protocol,
) -> Result<Option<Device>> {
    ensure!(
        target.location.is_some(),
        "A bootloader port change requires a known physical USB location"
    );
    let candidates: Vec<_> = snapshot
        .iter()
        .filter(|device| {
            matches_bootloader(device, target, board, protocol)
                && (matches!(
                    protocol,
                    Protocol::Picoboot | Protocol::Uf2 | Protocol::Stm32Dfu
                ) || device.ports.len() == 1)
        })
        .collect();
    match candidates.as_slice() {
        [device] => {
            #[cfg(target_os = "linux")]
            if let Some(issue) = device.protocol_access_issue(protocol) {
                let issue = if let Some(port) = issue.port.as_deref() {
                    // The TTY node can appear just before udev applies its permissions.
                    std::thread::sleep(devices::POLL_INTERVAL);
                    devices::linux_path_access_issue(port, issue.transport)
                } else {
                    Some(issue.clone())
                };
                if let Some(issue) = issue {
                    return Err(
                        anyhow::Error::from(issue).context("The selected bootloader appeared")
                    );
                }
            }
            crate::access::release_for_protocol(device, protocol)?;
            Ok(Some((*device).clone()))
        }
        [] => Ok(None),
        _ => bail!(
            "Several bootloader endpoints appeared on the selected connection; identify the board again"
        ),
    }
}

pub(super) fn matches_bootloader(
    device: &Device,
    target: &Device,
    board: &crate::boards::Board,
    protocol: Protocol,
) -> bool {
    target.location.is_some()
        && device.location == target.location
        && device.boot_ready(protocol)
        && device.compatible_protocol(board, protocol)
        // Different firmware and ROM USB modes can legitimately report different serials.
        && (device.vid != target.vid || device.pid != target.pid
            || target.serial.is_none() || device.serial == target.serial)
}
use crate::{
    boards::Protocol,
    devices::{self, Device},
};
use anyhow::{Context, Result, bail, ensure};
use std::time::{Duration, Instant};

pub(super) fn caterina(
    board: &crate::boards::Board,
    wait: Option<Duration>,
    target: &Device,
    job: &mut Job<'_>,
) -> Result<Device> {
    if target.boot_ready(Protocol::Avr109) {
        return Ok(target.clone());
    }
    ensure!(
        target.location.is_some(),
        "Caterina port switching requires a known USB location. Select a detected device or enter the bootloader manually."
    );
    job.check()?;
    job.emit(
        Stage::WaitingForBootloader,
        "Requesting Caterina bootloader",
        None,
    );
    let touch_error = serial_bootloader_request(touch_1200(target.serial_path()?))?;
    let deadline = Instant::now() + wait.unwrap_or(Duration::from_secs(30));
    while Instant::now() < deadline {
        job.wait()?;
        if let Some(device) = boot_candidate(&devices::scan()?, target, board, Protocol::Avr109)? {
            return Ok(device);
        }
    }
    bail!(
        "Caterina bootloader did not appear. {}{}",
        board.instructions,
        touch_error.map_or(String::new(), |e| format!(" Reset request: {e}"))
    )
}

pub(super) fn serial_bootloader_request(request: Result<()>) -> Result<Option<anyhow::Error>> {
    match request {
        Err(error) if crate::diagnostics::linux_access_denied(&error) => Err(error),
        request => Ok(request.err()),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Flash readback checksum mismatch")]
pub(super) struct ChecksumMismatch;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct AvrFailure(pub String);

impl AvrFailure {
    fn transient(&self) -> bool {
        // Successful signature/identity reads remain in AVRDUDE's transcript.
        // Only actual diagnostics can veto or establish a transport retry.
        let errors = self
            .0
            .lines()
            .map(|line| line.trim().to_ascii_lowercase())
            .filter(|line| line.starts_with("error:") || line.starts_with("avrdude error:"))
            .collect::<Vec<_>>()
            .join("\n");
        if [
            "signature",
            "identity",
            "protected",
            "protection",
            "permission",
            "denied",
            "capacity",
            "inconsistent",
            "ambiguous",
            "device mismatch",
        ]
        .iter()
        .any(|needle| errors.contains(needle))
        {
            return false;
        }
        [
            "unable to read",
            "unable to write",
            "read error",
            "write error",
            "programmer is not responding",
            "timeout",
            "timed out",
            "verification error",
        ]
        .iter()
        .any(|needle| errors.contains(needle))
    }
}

/// Retries retain the job's original preservation buffers. Discovery is scoped
/// to the selected attachment and never silently switches to another board.
pub(super) fn retry<T>(
    board: &crate::boards::Board,
    protocol: Protocol,
    selected: &Device,
    job: &mut Job<'_>,
    mut operation: impl FnMut(&Device, &mut Job<'_>) -> Result<T>,
) -> Result<T> {
    retry_with(selected, job, &mut operation, |job| {
        reconnect(selected, board, protocol, job)
    })
}

fn retry_with<T>(
    selected: &Device,
    job: &mut Job<'_>,
    mut operation: impl FnMut(&Device, &mut Job<'_>) -> Result<T>,
    mut reconnect_target: impl FnMut(&Job<'_>) -> Result<Device>,
) -> Result<T> {
    let mut target = selected.clone();
    loop {
        job.check()?;
        match operation(&target, job) {
            Ok(value) => return Ok(value),
            Err(error) => {
                job.check()?;
                if job.evidence.recovery_attempts >= 2
                    || job.evidence.verification_method.is_some()
                    || !transient(&error, job.stage)
                    || (selected.location.is_none() && selected.serial.is_none())
                {
                    return Err(error);
                }
                job.evidence.recovery_attempts += 1;
                job.evidence.recovery.push(super::RecoveryEvent {
                    attempt: job.evidence.recovery_attempts,
                    stage: job.stage,
                    cause: format!("{error:#}"),
                });
                job.evidence.bytes_verified = 0;
                job.emit(
                    Stage::Connecting,
                    format!(
                        "Recovering selected target (attempt {}/2): {error}",
                        job.evidence.recovery_attempts
                    ),
                    None,
                );
                target = reconnect_target(job)
                    .with_context(|| format!("Automatic recovery stopped after: {error:#}"))?;
            }
        }
    }
}

fn link_io_kind(kind: std::io::ErrorKind) -> bool {
    matches!(
        kind,
        std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::NotConnected
    )
}

fn detached_device_message(message: &str) -> bool {
    matches!(
        message.trim().to_ascii_lowercase().as_str(),
        "no such device" | "no such device or address" | "input/output error"
    )
}

fn transient(error: &anyhow::Error, stage: Option<Stage>) -> bool {
    // Never reinterpret a safety/protection/identity error as a link failure.
    if let Some(remedy) = crate::diagnostics::Remedy::for_error(error)
        && !matches!(
            remedy.reason,
            "bootloader_required" | "usb_enumeration_failed"
        )
    {
        return false;
    }
    if error.is::<super::Cancelled>() {
        return false;
    }
    for cause in error.chain() {
        if let Some(avr) = cause.downcast_ref::<AvrFailure>() {
            return avr.transient();
        }
        if cause.is::<ChecksumMismatch>() {
            return true;
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            #[cfg(unix)]
            if io
                .raw_os_error()
                .is_some_and(|code| matches!(code, libc::ENODEV | libc::ENXIO | libc::EIO))
            {
                return true;
            }
            return link_io_kind(io.kind())
                || (io.kind() == std::io::ErrorKind::Other
                    && detached_device_message(&io.to_string()));
        }
        if let Some(serial) = cause.downcast_ref::<serialport::Error>() {
            return match serial.kind() {
                serialport::ErrorKind::NoDevice => true,
                serialport::ErrorKind::Io(kind) => {
                    link_io_kind(kind) || kind == std::io::ErrorKind::NotFound
                }
                // serialport maps POSIX ENODEV/ENXIO/EIO to Unknown and loses errno.
                serialport::ErrorKind::Unknown => detached_device_message(&serial.to_string()),
                _ => false,
            };
        }
        if let Some(esp) = cause.downcast_ref::<espflash::Error>() {
            match esp {
                espflash::Error::DigestMismatch(..)
                | espflash::Error::CorruptData(..)
                | espflash::Error::IncorrectResponse
                | espflash::Error::IncorrectDigestLength(_)
                | espflash::Error::VerifyFailed => return true,
                // espflash's ConnectionError type is private. Match its bounded
                // link-error vocabulary without reclassifying other ESP errors.
                espflash::Error::Connection(inner) | espflash::Error::Flashing(inner) => {
                    let text = inner.to_string().to_ascii_lowercase();
                    if [
                        "timeout",
                        "serial port not found",
                        "slip framing",
                        "read bytes",
                        "stub handshake",
                        "no sync reply",
                        "wrong boot mode",
                        "failed to connect",
                    ]
                    .iter()
                    .any(|needle| text.contains(needle))
                    {
                        return true;
                    }
                }
                _ => return false,
            }
        }
    }
    // Backends that do not expose typed verification failures still get a
    // bounded retry, but only after preparation/identity checks succeeded.
    let text = format!("{error:#}").to_ascii_lowercase();
    if [
        "signature",
        "chip mismatch",
        "does not match",
        "protected",
        "permission",
        "capacity",
        "identity",
        "inconsistent",
        "ambiguous",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        return false;
    }
    matches!(
        stage,
        Some(Stage::Writing | Stage::Erasing | Stage::Verifying | Stage::Reading)
    ) && [
        "verification failed",
        "verification mismatch",
        "timed out",
        "timeout",
        "disconnected",
        "device disconnected",
        "avrdude failed",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn reconnect(
    selected: &Device,
    board: &crate::boards::Board,
    protocol: Protocol,
    job: &Job<'_>,
) -> Result<Device> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        job.check()?;
        let snapshot = devices::scan()?;
        let candidates: Vec<_> = snapshot
            .iter()
            .filter(|current| {
                if selected.same_attachment(current) {
                    return true;
                }
                // A new OS attachment without a serial or independently checked UID
                // is ambiguous even at the same socket. Do not retry its writes.
                let strong_identity = selected.serial.is_some()
                    || [
                        "esp-identity",
                        "esp8266-identity",
                        "sam-identity",
                        "probe-identity",
                        "uart-identity",
                    ]
                    .iter()
                    .any(|key| job.prepared.contains_key(key));
                strong_identity && matches_bootloader(current, selected, board, protocol)
            })
            .collect();
        match candidates.as_slice() {
            [current] => {
                let mut current = (*current).clone();
                if selected.same_attachment(&current) && selected.ports.len() == 1 {
                    ensure!(
                        current.ports.contains(&selected.ports[0]),
                        "Selected serial interface disappeared"
                    );
                    current.ports.clone_from(&selected.ports);
                }
                crate::access::release_for_protocol(&current, protocol)?;
                return Ok(current);
            }
            [] if Instant::now() < deadline => job.wait()?,
            [] => anyhow::bail!(
                "Selected target did not return within 30 seconds; reconnect it and repeat the command"
            ),
            _ => anyhow::bail!(
                "Selected target became ambiguous; use --device or --port to select it again"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detached_posix_serial_devices_retry_but_access_errors_do_not() {
        for message in [
            "No such device",
            "No such device or address",
            "Input/output error",
        ] {
            let serial = serialport::Error::new(serialport::ErrorKind::Unknown, message);
            assert!(transient(&serial.into(), Some(Stage::Connecting)));
            let wrapped: std::io::Error =
                serialport::Error::new(serialport::ErrorKind::Unknown, message).into();
            assert!(transient(&wrapped.into(), Some(Stage::Reading)));
        }
        assert!(transient(
            &serialport::Error::new(
                serialport::ErrorKind::Io(std::io::ErrorKind::NotFound),
                "No such file or directory"
            )
            .into(),
            Some(Stage::Connecting)
        ));
        assert!(!transient(
            &serialport::Error::new(
                serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied),
                "No such device"
            )
            .into(),
            Some(Stage::Connecting)
        ));
        assert!(!transient(
            &serialport::Error::new(serialport::ErrorKind::Unknown, "Unsupported baud rate").into(),
            Some(Stage::Connecting)
        ));
        #[cfg(unix)]
        assert!(transient(
            &std::io::Error::from_raw_os_error(libc::ENODEV).into(),
            Some(Stage::Connecting)
        ));
    }

    #[test]
    fn avr_disconnect_retries_despite_successful_identity_reads_in_the_transcript() {
        let history = "AVRDUDE failed. avrdude>\n\
            Processing -U signature:r:identity.bin:r\n\
            Reading signature memory ...\n\
            Processing -U signature:r:ready.bin:r\n\
            Reading | ###############################------------------- | 62%\n\
            Error: unable to read: The I/O operation has been aborted because of either a thread exit or an application request.\n\
            Error: programmer is not responding\n\
            Error: cannot set read timeout for serial port\n";
        assert!(transient(
            &AvrFailure(history.into()).into(),
            Some(Stage::Verifying)
        ));
        assert!(transient(
            &AvrFailure(history.into()).into(),
            Some(Stage::Connecting)
        ));
        for fatal in [
            "Error: expected signature for ATmega328P is 1e 95 0f",
            "Error: read protection is enabled",
            "Error: permission denied",
            "Error: chip identity changed",
            "Error: unsupported programmer command",
        ] {
            let diagnostic = if fatal.contains("unsupported") {
                fatal.to_string()
            } else {
                format!("{history}{fatal}")
            };
            assert!(
                !transient(&AvrFailure(diagnostic).into(), Some(Stage::Verifying)),
                "{fatal}"
            );
        }
    }

    #[test]
    fn retry_is_bounded_and_cancel_or_identity_errors_never_reconnect() -> Result<()> {
        let cancel = super::super::Cancel::default();
        let mut events = |_| {};
        let mut job = Job {
            cancel: &cancel,
            progress: &mut events,
            changed: false,
            stage: Some(Stage::Reading),
            evidence: Default::default(),
            prepared: Default::default(),
        };
        let target = Device {
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let mut calls = 0;
        let mut reconnects = 0;
        let result: Result<()> = retry_with(
            &target,
            &mut job,
            |_, _| {
                calls += 1;
                Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
            },
            |_| {
                reconnects += 1;
                Ok(target.clone())
            },
        );
        assert!(result.is_err());
        assert_eq!((calls, reconnects), (3, 2));
        assert_eq!(job.evidence.recovery.len(), 2);
        assert_eq!(job.evidence.recovery_attempts, 2);
        job.evidence = Default::default();
        let result: Result<()> = retry_with(
            &target,
            &mut job,
            |_, _| Err(crate::diagnostics::Remedy::new("chip_mismatch", "Target changed").into()),
            |_| panic!("Identity failures must not reconnect"),
        );
        assert!(result.is_err());
        assert_eq!(job.evidence.recovery_attempts, 0);
        cancel.request();
        let result: Result<()> = retry_with(
            &target,
            &mut job,
            |_, _| panic!("Cancelled job ran"),
            |_| panic!("Cancelled job reconnected"),
        );
        assert!(result.is_err());
        Ok(())
    }

    #[test]
    fn only_link_or_verification_failures_are_retryable() {
        assert!(transient(
            &espflash::Error::VerifyFailed.into(),
            Some(Stage::Verifying)
        ));
        assert!(transient(&ChecksumMismatch.into(), Some(Stage::Reading)));
        assert!(transient(
            &espflash::Error::from(std::io::Error::from(std::io::ErrorKind::TimedOut)).into(),
            Some(Stage::Connecting)
        ));
        assert!(transient(
            &std::io::Error::from(std::io::ErrorKind::TimedOut).into(),
            Some(Stage::Reading)
        ));
        assert!(transient(
            &anyhow::anyhow!("Pico flash verification failed"),
            Some(Stage::Verifying)
        ));
        for (reason, text) in [
            ("read_protected", "timeout"),
            ("chip_mismatch", "verification failed"),
            ("read_inconsistent", "timeout"),
        ] {
            assert!(!transient(
                &crate::diagnostics::Remedy::new(reason, text).into(),
                Some(Stage::Verifying)
            ));
        }
        assert!(!transient(
            &super::super::Cancelled.into(),
            Some(Stage::Writing)
        ));
    }

    #[test]
    fn bootloader_transition_rejects_wrong_ports_and_ambiguity() {
        let board = crate::boards::get("arduino-leonardo").unwrap();
        let target = Device {
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let mut boot = Device {
            location: Some("usb:1:3".into()),
            boot_protocol: Some(Protocol::Avr109),
            board_candidates: vec![board.id.clone()],
            ports: vec!["new-port".into()],
            ..Device::default()
        };
        assert!(
            boot_candidate(&[boot.clone()], &target, board, Protocol::Avr109)
                .unwrap()
                .is_none()
        );
        boot.location = target.location.clone();
        assert!(
            boot_candidate(&[boot.clone()], &target, board, Protocol::Avr109)
                .unwrap()
                .is_some()
        );
        assert!(boot_candidate(&[boot.clone(), boot], &target, board, Protocol::Avr109).is_err());
        assert!(boot_candidate(&[], &Device::default(), board, Protocol::Avr109).is_err());
    }

    #[test]
    fn picoboot_transition_requires_the_same_usb_location_without_a_serial_port() -> Result<()> {
        let board = crate::boards::get("pico")?;
        let target = Device {
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let unrelated = Device {
            location: Some("usb:1:3".into()),
            boot_protocol: Some(Protocol::Uf2),
            board_candidates: vec![board.id.clone()],
            vid: Some(0x2e8a),
            pid: Some(0x0003),
            ..Device::default()
        };
        let selected = Device {
            location: target.location.clone(),
            ..unrelated.clone()
        };
        assert_eq!(
            boot_candidate(
                &[unrelated, selected.clone()],
                &target,
                board,
                Protocol::Picoboot
            )?,
            Some(selected.clone())
        );
        assert!(
            boot_candidate(
                &[selected.clone(), selected],
                &target,
                board,
                Protocol::Picoboot
            )
            .is_err()
        );
        Ok(())
    }
}
