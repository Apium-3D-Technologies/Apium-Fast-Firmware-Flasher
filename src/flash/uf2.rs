use std::{fs::OpenOptions, io::Write};

use anyhow::{Context, Result, anyhow, ensure};

use super::{Job, Prepared, Stage, Verification};
use crate::devices::{self, Device};

pub(super) fn check_automatic_ranges(plan: &Prepared) -> Result<()> {
    if !plan.board.supports(crate::boards::Protocol::Picoboot) {
        // The general planner already bounds all touched erase units to application flash.
        return Ok(());
    }
    for segment in &plan.firmware.segments {
        let start = segment.address & !4095;
        let end = u64::from(segment.end()?).next_multiple_of(4096);
        ensure!(
            start >= plan.board.flash_start && end <= u64::from(plan.board.flash_end),
            "UF2 would erase flash beyond the writable board range."
        );
        ensure!(
            segment.address == start,
            "This sparse UF2 needs Picoboot to preserve existing pages in a shared erase sector. Run fff setup."
        );
    }
    Ok(())
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let mount = target
        .volume
        .as_ref()
        .ok_or_else(|| anyhow!("The UF2 bootloader volume is not mounted."))?;
    ensure!(
        devices::volume_mcu(mount) == Some(plan.board.mcu.as_str())
            && devices::scan()?.iter().any(|device| {
                target.same_attachment(device)
                    && device.volume.as_ref() == Some(mount)
                    && device.compatible(plan.board)
            }),
        "The mounted UF2 device changed. Select the target again."
    );
    if plan.settings.protocol.is_none() {
        check_automatic_ranges(plan)?;
    }
    let bytes = plan
        .firmware
        .uf2
        .as_deref()
        .expect("UF2 plan has validated bytes");
    let destination = mount.join("fff-upload.uf2");
    job.check()?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&destination)
        .with_context(|| format!("Could not create {}", destination.display()))
        .map_err(|error| {
            crate::diagnostics::device_access_error(
                error,
                devices::AccessTransport::Uf2Drive,
                Some(mount),
            )
        })?;
    let mut written = 0;
    for chunk in bytes.chunks(16 * 1024) {
        job.mutate()?;
        file.write_all(chunk).context("Could not write UF2 data")?;
        written += chunk.len();
        job.emit(
            Stage::Writing,
            "Copying UF2",
            Some(written as f64 / bytes.len() as f64),
        );
    }
    file.sync_all().context("Could not confirm the UF2 flush; upload result is unknown. Re-enter the bootloader before retrying")?;
    job.evidence.restart_requested = true;
    job.emit(
        Stage::Restarting,
        "UF2 copy finished. The bootloader controls restart.",
        Some(1.0),
    );
    Ok(Verification::Unverified)
}
