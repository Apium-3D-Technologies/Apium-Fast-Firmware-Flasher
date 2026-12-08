//! Read the selected firmware range and publish the binary once it is complete.
use super::*;
use crate::firmware::backup::{self, Manifest};
use std::{io::Write, ops::Range, path::PathBuf};

pub(crate) fn supports_endpoint(board: &Board, device: &Device, protocol: Protocol) -> bool {
    // Both Due USB profiles have the same flash layout. Offer one of them for the debug path.
    if protocol == Protocol::Swd
        && board.reset == crate::boards::Reset::DueProgramming
        && device.id.starts_with("probe:")
    {
        return true;
    }
    device.compatible_protocol(board, protocol)
        && match protocol {
            Protocol::Uf2 => false,
            Protocol::Picoboot => device.boot_ready(protocol) || device.can_restart_into_uf2(board),
            Protocol::Stm32Dfu | Protocol::ArduinoDfu => device.boot_ready(protocol),
            Protocol::SamBa => {
                device.boot_ready(protocol)
                    || board.reset == crate::boards::Reset::DueProgramming
                    || crate::detection::due_read_transition(device)
            }
            _ => true,
        }
}

pub(crate) fn transport(
    board: &Board,
    device: &Device,
    requested: Option<Protocol>,
) -> Option<Protocol> {
    planner::OperationPlan::resolve(
        planner::Action::Extract,
        board,
        Some(device),
        requested,
        EraseMode::Application,
    )
    .ok()
    .map(|plan| plan.protocol)
}

pub(crate) struct Plan {
    pub board: &'static Board,
    pub target: Device,
    pub protocol: Protocol,
    pub programmer: Option<String>,
    pub baud: Option<u32>,
    pub output: PathBuf,
    pub manifest: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub output: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest: Option<PathBuf>,
    pub board: &'static str,
    pub protocol: Protocol,
    pub address: u32,
    pub bytes: u64,
    pub sha256: String,
    pub evidence: Evidence,
}

pub(crate) fn destination_parent(output: &Path) -> Result<&Path> {
    let parent = output
        .parent()
        .map(|path| {
            if path.as_os_str().is_empty() {
                std::path::Path::new(".")
            } else {
                path
            }
        })
        .filter(|p| p.is_dir())
        .context("Choose an existing output folder")?;
    ensure!(output.file_name().is_some(), "Enter an output filename");
    match output.symlink_metadata() {
        Ok(_) => bail!(
            "{} already exists. Choose a new filename.",
            output.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(parent),
        Err(error) => Err(error).with_context(|| format!("Could not check {}", output.display())),
    }
}

pub(crate) fn check_destinations(output: &Path, manifest: Option<&Path>) -> Result<()> {
    let output_parent = destination_parent(output)?;
    if let Some(manifest) = manifest {
        let manifest_parent = destination_parent(manifest)?;
        let output_name = output.file_name().unwrap();
        let manifest_name = manifest.file_name().unwrap();
        let same_name = if cfg!(windows) {
            output_name.to_string_lossy().to_lowercase()
                == manifest_name.to_string_lossy().to_lowercase()
        } else {
            output_name == manifest_name
        };
        ensure!(
            !same_name || output_parent.canonicalize()? != manifest_parent.canonicalize()?,
            "Firmware and manifest need different output paths"
        );
    }
    Ok(())
}

pub(crate) fn execute(
    plan: Plan,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<Report> {
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    job.check()?;
    let Plan {
        board,
        target,
        protocol,
        programmer,
        baud,
        output,
        manifest,
    } = plan;
    ensure!(
        baud.is_none()
            || matches!(
                protocol,
                Protocol::Esp
                    | Protocol::Avr109
                    | Protocol::AvrProgrammer
                    | Protocol::Stk500v1
                    | Protocol::Stk500v2
                    | Protocol::Jtag2Updi
                    | Protocol::Stm32Uart
            ),
        "This extraction transport has no baud rate"
    );
    check_destinations(&output, manifest.as_deref())?;
    let mut file = tempfile::NamedTempFile::new_in(destination_parent(&output)?)
        .context("Could not create a temporary firmware file in the selected folder")?;
    let mut manifest_file = manifest
        .as_deref()
        .map(|path| -> Result<_> {
            Ok(tempfile::NamedTempFile::new_in(destination_parent(path)?)?)
        })
        .transpose()
        .context("Could not create a temporary manifest file")?;
    let _lock = lock_target(&target, protocol)?;
    job.emit(Stage::Connecting, "Checking the selected controller", None);
    let mut target = if (target.programmer().is_some() && target.vid.is_none())
        || (protocol == Protocol::AvrProgrammer && target.id.starts_with("explicit:"))
    {
        target
    } else {
        target.revalidate(&devices::scan()?)?
    };
    target = crate::setup::prepare_active(&target)?;
    ensure!(
        supports_endpoint(board, &target, protocol),
        "This connection cannot read firmware for the selected board. Select a readable bootloader or debug connection."
    );
    if let Some(issue) = target.protocol_access_issue(protocol) {
        return Err(issue.clone().into());
    }
    ensure!(
        crate::access::owners(&target).is_empty(),
        crate::diagnostics::Remedy::new(
            "port_busy",
            "The selected interface is in use. Close its monitor or host software before extracting firmware."
        )
    );
    job.check()?;
    if protocol == Protocol::Picoboot && !target.boot_ready(protocol) {
        target = mcu_info::enter_bootsel(&target, board, &mut job)?;
        target = crate::setup::prepare_active(&target)?;
    }
    let data = recovery::retry(
        board,
        protocol,
        &target,
        &mut job,
        |target, job| match protocol {
            Protocol::Stm32Uart => uart::extract(board, target, baud, job),
            Protocol::Stm32Dfu => dfu::extract(board, target, job),
            Protocol::ArduinoDfu => dfu::extract_arduino(board, target, job),
            Protocol::Swd | Protocol::Jtag => probe::extract(board, target, protocol, job),
            Protocol::Picoboot => pico::extract(board, target, job),
            Protocol::Bossac => bossac::extract(board, target, job),
            Protocol::SamBa => sam::extract(board, target, job),
            Protocol::Esp => esp::extract(board, target, baud, job),
            Protocol::Avr109
            | Protocol::AvrProgrammer
            | Protocol::Stk500v1
            | Protocol::Stk500v2
            | Protocol::Jtag2Updi => {
                avr::extract(board, target, protocol, programmer.as_deref(), baud, job)
            }
            Protocol::Uf2 => bail!("The UF2 drive does not provide firmware readback"),
        },
    )?;
    job.check()?;
    job.emit(Stage::Reading, "Saving firmware", Some(1.0));
    let metadata = Manifest::new(board, protocol, board.flash_start, &data);
    if backup::is_container(&output) {
        metadata.write_backup(&mut file, &data)?;
    } else {
        file.write_all(&data)
            .context("Could not save firmware bytes")?;
    }
    if let Some(manifest_file) = &mut manifest_file {
        metadata.write_json(&mut *manifest_file)?;
        manifest_file.as_file().sync_all()?;
    }
    file.as_file()
        .sync_all()
        .context("Could not flush firmware file")?;
    job.check()?;
    file.persist_noclobber(&output)
        .with_context(|| format!("Could not save {}", output.display()))?;
    if let (Some(manifest_file), Some(path)) = (manifest_file, &manifest) {
        manifest_file.persist_noclobber(path).with_context(|| {
            format!(
                "Firmware saved to {}, but could not save manifest {}",
                output.display(),
                path.display()
            )
        })?;
    }
    Ok(Report {
        output,
        manifest,
        board: &board.id,
        protocol,
        address: board.flash_start,
        bytes: data.len() as u64,
        sha256: metadata.sha256,
        evidence: job.evidence,
    })
}

pub(super) fn read_range(
    range: Range<u32>,
    chunk_size: usize,
    job: &mut Job<'_>,
    mut read: impl FnMut(u32, &mut [u8], &Job<'_>) -> Result<()>,
) -> Result<Vec<u8>> {
    let size = (range.end - range.start) as usize;
    let mut bytes = vec![0; size];
    job.emit(Stage::Reading, "Reading firmware", Some(0.0));
    for (index, chunk) in bytes.chunks_mut(chunk_size).enumerate() {
        job.check()?;
        let offset = index * chunk_size;
        let address = range.start + offset as u32;
        read(address, chunk, job)
            .with_context(|| format!("Flash read failed at 0x{address:08x}"))?;
        job.emit(
            Stage::Reading,
            "Reading firmware",
            Some((offset + chunk.len()) as f64 / size as f64),
        );
    }
    Ok(bytes)
}
