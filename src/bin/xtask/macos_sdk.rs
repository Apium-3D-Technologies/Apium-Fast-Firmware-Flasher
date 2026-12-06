use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

use super::{Artifact, download, output, replace_directory, run};

// Package, checksum, and extraction path from Mozilla's macOS SDK toolchain configuration.
const SDK_NAME: &str = "MacOSX13.3.sdk";
const SDK_URL: &str = "https://swcdn.apple.com/content/downloads/15/62/032-84673-A_7A1TG1RF8Z/xpc8q44ggn2pkn82iwr0fi1zeb9cxi8ath/CLTools_macOSNMOS_SDK.pkg";
const SDK_SHA512: &str = "8de3306508dca31040b3b49ff370e96c94f4546bcf22cb4069abbb18e2d6bce8e20d40a6903f00ae75558175b624a979ea0444f54bc6d9d67e841f2000b0d863";
const EXTRACTOR_SOURCE: &str = "https://raw.githubusercontent.com/mozilla-firefox/firefox/6cd7e92c3b17e172c3fd49fd38de99b2f04f501a";

pub(super) fn setup(root: &Path) -> Result<PathBuf> {
    if let Some(sdk) = configured_sdk(root) {
        return validate_override(sdk);
    }
    let sdk = managed_sdk()?;
    let directory = sdk
        .parent()
        .expect("managed SDK is inside its data directory");
    fs::create_dir_all(directory)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("macos-sdk.lock"))?;
    lock.lock()?;
    if is_usable(&sdk) {
        return Ok(sdk);
    }

    let staging = tempfile::tempdir_in(directory)?;
    let extracted = staging.path().join(SDK_NAME);
    fs::create_dir(staging.path().join("mozpack"))?;
    let extractor = staging.path().join("unpack-sdk.py");
    download(
        &Artifact {
            url: format!("{EXTRACTOR_SOURCE}/taskcluster/scripts/misc/unpack-sdk.py"),
            sha256: "975bc4fe79b2605bfcc770bad86d68e83b2c2019c04f632a96aed79bc4ee3bc3".into(),
        },
        &extractor,
    )?;
    download(
        &Artifact {
            url: format!("{EXTRACTOR_SOURCE}/python/mozbuild/mozpack/macpkg.py"),
            sha256: "2301c0ba9f84d9428ecd58552d53a27493495dede975c17c6c719741cbc5baa7".into(),
        },
        &staging.path().join("mozpack/macpkg.py"),
    )?;
    let sdk_url = if let Some(package) = env::var_os("FFF_MACOS_SDK_PKG") {
        output(
            Command::new("python3")
                .args([
                    "-c",
                    "from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())",
                ])
                .arg(package),
        )?
    } else {
        SDK_URL.to_owned()
    };
    eprintln!("Preparing and verifying {SDK_NAME} from the Apple package.");
    run(Command::new("python3")
        .arg("-BE")
        .arg(extractor)
        .args([sdk_url.trim(), SDK_SHA512])
        .arg(format!(
            "Library/Developer/CommandLineTools/SDKs/{SDK_NAME}"
        ))
        .arg(&extracted)
        .env_remove("MOZ_AUTOMATION"))
    .context("Could not unpack the Apple SDK package. Ensure Python 3 is available.")?;
    ensure!(is_usable(&extracted), "Extracted {SDK_NAME} is incomplete.");
    replace_directory(&extracted, &sdk, staging.path())?;
    Ok(sdk)
}

pub(super) fn resolve(root: &Path) -> Result<PathBuf> {
    if let Some(sdk) = configured_sdk(root) {
        return validate_override(sdk);
    }
    let sdk = managed_sdk()?;
    ensure!(
        is_usable(&sdk),
        "No usable macOS SDK at {}. Run `task setup -- --app-only` or set SDKROOT.",
        sdk.display()
    );
    Ok(sdk)
}

fn configured_sdk(root: &Path) -> Option<PathBuf> {
    env::var_os("SDKROOT")
        .filter(|value| !value.is_empty())
        .map(|path| root.join(path))
}

fn validate_override(path: PathBuf) -> Result<PathBuf> {
    ensure!(
        is_usable(&path),
        "SDKROOT does not contain a usable macOS SDK: {}",
        path.display()
    );
    Ok(path)
}

fn managed_sdk() -> Result<PathBuf> {
    let directory = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .filter(|path| path.is_absolute())
        .context("Set HOME or XDG_DATA_HOME to locate the local macOS SDK.")?;
    Ok(directory.join("fff").join(SDK_NAME))
}

fn is_usable(path: &Path) -> bool {
    path.join("System/Library/Frameworks/IOKit.framework")
        .is_dir()
        && path.join("usr/lib/libSystem.tbd").is_file()
}
