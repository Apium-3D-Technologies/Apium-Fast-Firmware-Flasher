use std::{fs::OpenOptions, io::Write};

use anyhow::{Context, Result, anyhow, ensure};

use super::{Job, Prepared, Stage, Verification};
use crate::devices::{self, Device};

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
    let bytes = plan
        .firmware
        .uf2
        .as_deref()
        .expect("UF2 plan has validated bytes");
    let destination = mount.join("afk-upload.uf2");
    job.mutate()?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&destination)
        .with_context(|| format!("Could not create {}", destination.display()))?;
    let mut written = 0;
    for chunk in bytes.chunks(16 * 1024) {
        job.check()?;
        file.write_all(chunk).context("Could not write UF2 data")?;
        written += chunk.len();
        job.emit(
            Stage::Writing,
            "Copying UF2",
            Some(written as f64 / bytes.len() as f64),
        );
    }
    if let Err(error) = file.sync_all()
        && devices::volume_mcu(mount).is_some()
    {
        return Err(error).context("Could not flush the UF2 upload");
    }
    job.emit(
        Stage::Restarting,
        "UF2 copy finished. The bootloader controls restart.",
        Some(1.0),
    );
    Ok(Verification::Unverified)
}
