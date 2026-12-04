use super::{MAX_FILE_BYTES, extension, read};
use crate::boards::{self, Board, Protocol};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) const MAGIC: &[u8] = b"FFF BACKUP\n";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct Backup {
    pub(crate) path: PathBuf,
    pub(crate) manifest: Manifest,
    pub(crate) data: Arc<[u8]>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    schema_version: u32,
    pub(crate) board: String,
    pub(crate) mcu: String,
    pub(crate) protocol: Protocol,
    pub(crate) offset: u32,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
}

impl Manifest {
    pub(crate) fn new(board: &Board, protocol: Protocol, offset: u32, data: &[u8]) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            board: board.id.clone(),
            mcu: board.mcu.clone(),
            protocol,
            offset,
            bytes: data.len() as u64,
            sha256: format!("{:x}", Sha256::digest(data)),
        }
    }

    fn parse(json: &[u8]) -> Result<Self> {
        ensure!(
            json.len() as u64 <= MAX_MANIFEST_BYTES,
            "FFF manifest is too large"
        );
        let manifest: Self = serde_json::from_slice(json).context("Invalid FFF manifest JSON")?;
        ensure!(
            manifest.schema_version == SCHEMA_VERSION,
            "Unsupported FFF manifest version {}",
            manifest.schema_version
        );
        Ok(manifest)
    }

    pub(crate) fn validate_board(&self, board: &Board) -> Result<()> {
        ensure!(
            self.board.eq_ignore_ascii_case(&board.id) && self.mcu == board.mcu,
            "FFF manifest targets {} ({}), but selected profile {} uses {}",
            self.board,
            self.mcu,
            board.id,
            board.mcu
        );
        ensure!(
            board.supports(self.protocol) && self.protocol != Protocol::Uf2,
            "FFF manifest has an invalid readback protocol for this board"
        );
        let end = u64::from(self.offset)
            .checked_add(self.bytes)
            .context("FFF manifest address overflows")?;
        ensure!(
            self.offset >= board.flash_start && end <= u64::from(board.flash_end),
            "FFF manifest range is outside the writable range for {}",
            board.id
        );
        Ok(())
    }

    pub(crate) fn write_json(&self, mut writer: impl Write) -> Result<()> {
        serde_json::to_writer_pretty(&mut writer, self)?;
        writer.write_all(b"\n")?;
        Ok(())
    }

    pub(crate) fn write_backup(&self, mut writer: impl Write, data: &[u8]) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        writer.write_all(MAGIC)?;
        writeln!(writer, "{}", json.len())?;
        writer.write_all(&json)?;
        writer.write_all(b"\n")?;
        writer.write_all(data)?;
        Ok(())
    }
}

pub(crate) fn is_container(path: &Path) -> bool {
    extension(path) == "fff"
}

pub(crate) fn load(path: &Path, sidecar: Option<&Path>) -> Result<Backup> {
    let external = sidecar.map(read_manifest).transpose()?;
    from_bytes(path, read(path)?, external)
}

pub(super) fn from_bytes(
    path: &Path,
    mut bytes: Vec<u8>,
    external: Option<Manifest>,
) -> Result<Backup> {
    let container = is_container(path) || (external.is_none() && bytes.starts_with(MAGIC));
    let (manifest, data): (Manifest, Arc<[u8]>) = if container {
        let (embedded, payload) = parse_container(&bytes)?;
        ensure!(
            external.is_none_or(|manifest| manifest == embedded),
            "External manifest differs from the embedded FFF manifest"
        );
        let payload_start = bytes.len() - payload.len();
        (embedded, Arc::from(bytes.split_off(payload_start)))
    } else {
        (
            external.context("A raw backup requires --manifest")?,
            Arc::from(bytes),
        )
    };
    let board = boards::get(&manifest.board)?;
    manifest.validate_board(board)?;
    ensure!(
        manifest.bytes > 0
            && manifest.bytes <= MAX_FILE_BYTES
            && data.len() as u64 == manifest.bytes,
        "FFF backup size differs from the manifest"
    );
    ensure!(
        format!("{:x}", Sha256::digest(&data)) == manifest.sha256,
        "FFF backup SHA-256 does not match the manifest"
    );
    Ok(Backup {
        path: path.to_owned(),
        manifest,
        data,
    })
}

fn read_manifest(path: &Path) -> Result<Manifest> {
    ensure!(
        path.metadata()?.is_file(),
        "FFF manifest must be a regular file"
    );
    let file = File::open(path).with_context(|| format!("Could not open {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "FFF manifest must be a regular file"
    );
    let mut json = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut json)?;
    Manifest::parse(&json).with_context(|| format!("Could not read {}", path.display()))
}

fn parse_container(bytes: &[u8]) -> Result<(Manifest, &[u8])> {
    let header = bytes
        .strip_prefix(MAGIC)
        .context("Invalid FFF backup signature")?;
    let length_end = header
        .iter()
        .take(7)
        .position(|&byte| byte == b'\n')
        .context("Missing FFF manifest length")?;
    let length = std::str::from_utf8(&header[..length_end])?.parse::<usize>()?;
    ensure!(
        length as u64 <= MAX_MANIFEST_BYTES,
        "FFF manifest is too large"
    );
    let contents = &header[length_end + 1..];
    let (json, payload) = contents
        .split_at_checked(length)
        .context("Truncated FFF manifest")?;
    let payload = payload
        .strip_prefix(b"\n")
        .context("Missing FFF payload separator")?;
    Ok((Manifest::parse(json)?, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_round_trip_preserves_the_address_and_exact_raw_payload() -> Result<()> {
        let board = boards::get("pico")?;
        // A raw read can begin with bytes that normally identify a structured image.
        let data = b"\x7fELF\r\n\0\xff\xfe";
        let offset = board.flash_start + 0x100;
        let manifest = Manifest::new(board, Protocol::Picoboot, offset, data);
        let mut bytes = Vec::new();
        manifest.write_backup(&mut bytes, data)?;
        assert!(bytes.starts_with(MAGIC));
        assert_eq!(
            parse_container(&bytes)?,
            (manifest.clone(), data.as_slice())
        );
        let mut json = Vec::new();
        manifest.write_json(&mut json)?;
        assert_eq!(Manifest::parse(&json)?, manifest);
        let backup = from_bytes(Path::new("backup.fff"), bytes.clone(), Some(manifest))?;
        let firmware = super::super::load(
            &super::super::Source::Backup(backup),
            board,
            Protocol::Picoboot,
        )?;
        assert_eq!(firmware.segments[0].address, offset);
        assert_eq!(firmware.segments[0].data, data);

        bytes.pop();
        assert!(from_bytes(Path::new("backup.fff"), bytes, None).is_err());
        Ok(())
    }
}
