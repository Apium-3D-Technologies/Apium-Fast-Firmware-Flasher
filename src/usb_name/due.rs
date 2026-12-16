use super::{Device, due_application, fff, flash};
use crate::{checksum::sha256, firmware};
use anyhow::{Context, Result, ensure};
use std::path::Path;
use std::path::PathBuf;

// Upper 4 KiB only, ArduinoCore-avr Arduino-COMBINED-dfu-usbserial-atmega16u2-Uno-Rev3.hex.
// The Uno application must never be copied to the Due.
const DFU_HASH: &str = "e441d3c0dd295997e75dc11bafdad061bc22281a143aa086fb6df6a587b6aa06";

pub(crate) enum Change {
    Install(&'static str),
    Backup,
    Rename(String),
    Update(Vec<u8>, Option<Vec<u8>>),
}

fn image(path: &Path, boot: bool) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("hex"))
    {
        return Ok(bytes);
    }
    let mut flash = vec![0xff; 16384];
    for segment in firmware::intel_hex(&bytes)? {
        let start = segment.address as usize;
        ensure!(
            start < flash.len() && segment.data.len() <= flash.len() - start,
            "Address outside 16U2 flash"
        );
        flash[start..start + segment.data.len()].copy_from_slice(&segment.data);
    }
    if boot {
        return Ok(flash.split_off(0x3000));
    }
    ensure!(
        flash[0x3000..].iter().all(|&b| b == 0xff),
        "Application HEX overlaps the 16U2 bootloader"
    );
    flash.truncate(0x3000);
    Ok(flash)
}

impl Change {
    pub(crate) fn update(file: &Path, bootloader: Option<&Path>) -> Result<Self> {
        let app = image(file, false)?;
        ensure!(
            matches!(app.len(), 12288 | 16384),
            "Expected a supported 12 KiB application, Due HEX or a 16 KiB ISP backup"
        );
        due_application(&app[..0x3000], None)?;
        let loader = bootloader.map(|p| image(p, true)).transpose()?;
        if let Some(loader) = &loader {
            ensure!(
                (loader == fff::LOADER || sha256(loader) == DFU_HASH),
                "Expected the verified Arduino ATmega16U2 DFU boot section (4 KiB BIN or Arduino combined HEX)"
            );
        }
        Ok(Self::Update(app, loader))
    }

    pub(crate) fn prepare(&self, original: &[u8]) -> Result<Option<Vec<u8>>> {
        ensure!(
            matches!(original.len(), 12288 | 16384),
            "Unexpected bridge flash size"
        );
        if matches!(self, Self::Backup) {
            return Ok(None);
        }
        let (app, boot) = original.split_at(0x3000);
        if let Self::Install(id) = self {
            let model = fff::recognized(app).context(
                "Unknown 16U2 application. Cannot verify board wiring, refusing to write",
            )?;
            ensure!(
                model.board == *id,
                "Selected profile does not match installed {} firmware",
                model.name
            );
            let mut next = model.image.to_vec();
            if !boot.is_empty() {
                next.extend_from_slice(fff::LOADER)
            }
            return Ok(Some(next));
        }
        // The DFU VID/PID and the ISP signature are shared with other boards.
        due_application(app, None)
            .context("Cannot establish that this is a supported Due bridge")?;
        let mut next = match self {
            Self::Rename(name) => due_application(app, Some(name))?,
            Self::Update(image, loader) => {
                let mut next = due_application(&image[..0x3000], None)?;
                if image.len() == 16384 && loader.is_none() {
                    ensure!(
                        boot == &image[0x3000..],
                        "Backup boot section differs. Supply a separate --bootloader explicitly over wired ISP"
                    );
                }
                if let Some(loader) = loader {
                    ensure!(
                        boot.len() == 4096 && (loader == fff::LOADER || sha256(loader) == DFU_HASH),
                        "Bootloader updates require wired ISP and the supported DFU image"
                    );
                    next.extend_from_slice(loader);
                    return Ok(Some(next));
                }
                if !boot.is_empty()
                    && (next == fff::MODELS[0].image || sha256(&next) == super::DUE_BRIDGE_HASH)
                {
                    ensure!(
                        boot == fff::LOADER || sha256(boot) == DFU_HASH,
                        "Install the verified DFU bootloader with --bootloader before using the FFF bridge"
                    );
                }
                next
            }
            Self::Install(_) | Self::Backup => unreachable!(),
        };
        next.extend_from_slice(boot);
        Ok(Some(next))
    }
}

pub(crate) struct Receipt {
    pub backup: PathBuf,
    pub hash: String,
    pub recognized: bool,
    pub written: bool,
}

pub(crate) fn service(
    target: &Device,
    wired: bool,
    change: Change,
    cancel: &flash::Cancel,
) -> Result<Receipt> {
    let _guard = flash::lock_connection(target, None)?;
    let d = target.revalidate(&crate::devices::scan()?)?;
    ensure!(!cancel.requested(), "Cancelled before reading the bridge");
    let mut saved = None;
    let operation = |original: &[u8]| {
        let path = super::backup("atmega16u2", original)?;
        ensure!(
            std::fs::read(&path)? == original,
            "Backup verification failed"
        );
        saved = Some(Receipt {
            backup: path,
            hash: sha256(original),
            recognized: fff::recognized(&original[..0x3000]).is_some(),
            written: !matches!(change, Change::Backup),
        });
        let next = change.prepare(original)?;
        ensure!(!cancel.requested(), "Cancelled before changing the bridge");
        Ok(next)
    };
    let result = if wired {
        flash::isp::service(&d, true, operation)
    } else {
        super::service_due_dfu(&d, operation)
    };
    if let Some(receipt) = saved {
        result.with_context(|| format!("Bridge backup saved to {}", receipt.backup.display()))?;
        Ok(receipt)
    } else {
        result?;
        anyhow::bail!("No 16U2 backup created")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_installs_check_board_and_transport() -> Result<()> {
        for m in &fff::MODELS {
            let change = Change::Install(m.board);
            assert_eq!(change.prepare(m.image)?.unwrap(), m.image);
            let mut whole = m.image.to_vec();
            whole.extend_from_slice(&[0xff; 4096]);
            assert_eq!(&change.prepare(&whole)?.unwrap()[12288..], fff::LOADER);
            assert!(
                change
                    .prepare(fff::MODELS[usize::from(m.id) % 3].image)
                    .is_err()
            );
            assert!(change.prepare(&[0xff; 16384]).is_err());
        }
        Ok(())
    }

    #[test]
    fn unrelated_16u2_can_be_backed_up_but_never_updated() {
        for size in [12288, 16384] {
            let unknown = vec![0xff; size];
            assert!(Change::Backup.prepare(&unknown).unwrap().is_none());
            assert!(Change::Rename("Test".into()).prepare(&unknown).is_err());
            assert!(
                Change::Update(unknown.clone(), None)
                    .prepare(&unknown)
                    .is_err()
            );
        }
    }

    #[test]
    fn combined_hex_extracts_only_the_boot_section() -> Result<()> {
        let mut file = tempfile::Builder::new().suffix(".hex").tempfile()?;
        let segments = [0, 0x3000].map(|address| firmware::Segment {
            address,
            data: vec![0x42; 2],
        });
        firmware::write_hex(&mut file, &segments)?;
        let loader = image(file.path(), true)?;
        assert_eq!(loader.len(), 4096);
        assert_eq!(&loader[..3], &[0x42, 0x42, 0xff]);
        assert!(image(file.path(), false).is_err());
        Ok(())
    }
}
