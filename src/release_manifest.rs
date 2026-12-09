use std::{collections::HashSet, fs, path::Path};

use anyhow::{Context, Result, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::checksum;

pub const REPOSITORY: &str = "https://github.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher";
pub const FILENAME: &str = "checksum.json";
pub const SCHEMA_VERSION: u32 = 1;

pub const BINARY: &str = "binary";
pub const MSI: &str = "msi";
pub const MACOS_APP_ZIP: &str = "macos-app-zip";
pub const TAR_GZ: &str = "tar-gz";

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub version: String,
    pub artifacts: Vec<Artifact>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Artifact {
    pub os: String,
    pub arch: String,
    #[serde(rename = "type")]
    pub package_type: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

impl ReleaseManifest {
    pub fn parse(json: &[u8], tag: &str, download_base: &str) -> Result<Self> {
        // Inspect the version before asking serde to decode the v1 fields.
        #[derive(Deserialize)]
        struct Header {
            schema_version: Option<u32>,
        }
        let header: Header = serde_json::from_slice(json).context("Invalid release manifest")?;
        match header.schema_version {
            Some(SCHEMA_VERSION) => (),
            Some(version) => anyhow::bail!("Unsupported release manifest schema {version}"),
            None => anyhow::bail!("This release has no update manifest. Use the Quick Installer."),
        }
        let manifest: Self = serde_json::from_slice(json).context("Invalid release manifest")?;
        manifest.validate(tag, download_base)?;
        Ok(manifest)
    }

    pub fn validate(&self, tag: &str, download_base: &str) -> Result<()> {
        ensure!(
            self.schema_version == SCHEMA_VERSION,
            "Invalid manifest schema"
        );
        let version = Version::parse(&self.version).context("Invalid manifest version")?;
        ensure!(
            tag == format!("v{version}"),
            "Manifest version does not match release tag {tag}"
        );
        ensure!(
            !self.artifacts.is_empty(),
            "Release manifest has no artifacts"
        );
        let mut selectors = HashSet::new();
        let mut names = HashSet::new();
        for artifact in &self.artifacts {
            let selector = (&artifact.os, &artifact.arch, &artifact.package_type);
            ensure!(
                selectors.insert(selector),
                "Duplicate release artifact for {selector:?}"
            );
            let name = artifact.filename(download_base)?;
            ensure!(names.insert(name), "Duplicate release filename {name}");
            ensure!(artifact.size_bytes > 0, "Invalid download size for {name}");
            ensure!(
                artifact.sha256.len() == 64
                    && artifact
                        .sha256
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
                "Invalid SHA-256 for {name}"
            );
        }
        Ok(())
    }

    pub fn select(&self, os: &str, arch: &str, package_type: &str) -> Result<&Artifact> {
        self.artifacts
            .iter()
            .find(|asset| {
                asset.os == os && asset.arch == arch && asset.package_type == package_type
            })
            .with_context(|| format!("No {package_type} release download for {os}/{arch}"))
    }
}

impl Artifact {
    pub fn filename(&self, download_base: &str) -> Result<&str> {
        let name = self
            .url
            .strip_prefix(download_base)
            .and_then(|path| path.strip_prefix('/'));
        name.filter(|name| {
            name.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        })
        .with_context(|| format!("Invalid asset URL for this release: {}", self.url))
    }

    pub fn verify(&self, path: &Path) -> Result<()> {
        ensure!(
            fs::metadata(path)?.len() == self.size_bytes,
            "Release download size mismatch"
        );
        ensure!(
            checksum::sha256_file(path)? == self.sha256,
            "Release download SHA-256 mismatch"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(base: &str) -> ReleaseManifest {
        ReleaseManifest {
            schema_version: 1,
            version: "2.0.0".into(),
            artifacts: vec![Artifact {
                os: "linux".into(),
                arch: "arm64".into(),
                package_type: BINARY.into(),
                url: format!("{base}/renamed-release-file"),
                sha256: checksum::sha256(b"test payload"),
                size_bytes: 12,
            }],
        }
    }

    #[test]
    fn manifest_selects_and_verifies_a_renamed_asset() -> Result<()> {
        let tag = "v2.0.0";
        let base = format!("{REPOSITORY}/releases/download/{tag}");
        let encoded = serde_json::to_value(manifest(&base))?;
        assert_eq!(encoded["artifacts"][0]["type"], BINARY);
        let parsed = ReleaseManifest::parse(&serde_json::to_vec(&encoded)?, tag, &base)?;
        let artifact = parsed.select("linux", "arm64", BINARY)?;
        assert_eq!(artifact.filename(&base)?, "renamed-release-file");
        let payload = tempfile::NamedTempFile::new()?;
        fs::write(payload.path(), b"test payload")?;
        artifact.verify(payload.path())?;
        fs::write(payload.path(), b"bad  payload")?;
        assert!(
            artifact
                .verify(payload.path())
                .unwrap_err()
                .to_string()
                .contains("SHA-256")
        );
        fs::write(payload.path(), b"short")?;
        assert!(
            artifact
                .verify(payload.path())
                .unwrap_err()
                .to_string()
                .contains("size")
        );
        Ok(())
    }

    #[test]
    fn manifest_rejects_mismatched_release_and_ambiguous_selection() -> Result<()> {
        let tag = "v2.0.0";
        let base = format!("{REPOSITORY}/releases/download/{tag}");
        let valid = manifest(&base);
        let mut invalid = manifest(&base);
        invalid.artifacts[0].url = format!("{base}/../wrong.bin");
        assert!(invalid.validate(tag, &base).is_err());
        invalid = manifest(&base);
        invalid.artifacts.extend(manifest(&base).artifacts);
        assert!(invalid.validate(tag, &base).is_err());
        assert!(valid.validate("v1.0.0", &base).is_err());
        let error = ReleaseManifest::parse(br#"{"schema_version":2}"#, tag, &base).unwrap_err();
        assert_eq!(error.to_string(), "Unsupported release manifest schema 2");
        Ok(())
    }
}
