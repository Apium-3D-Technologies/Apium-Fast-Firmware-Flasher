use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs, io,
    mem::size_of,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE, WinVerifyTrust,
    },
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
    },
    UI::Shell::{IsUserAnAdmin, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
};

use super::{Options, Step, ask};
use crate::{
    cli::progress::Bar,
    devices::{AccessReason, AccessTransport, Device},
    flash::{Progress, Stage},
};

const WINUSB_HELPER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fff-winusb.exe"));

const WINUSB_INF: &[u8] = include_bytes!("../../resources/windows/fff-winusb.inf");
const WINUSB_CAT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fff-winusb.cat"));

struct Cab {
    url: &'static str,
    hash: &'static str,
    embedded: &'static [u8],
}

struct Driver {
    id: &'static str,
    manufacturer: &'static str,
    version: &'static str,
    inf: &'static str,
    cat: &'static str,
    cab: Option<Cab>,
}

const DRIVERS: &[Driver] = &[
    Driver {
        id: "cp210x",
        manufacturer: "Silicon Labs",
        version: "11.4.0.393",
        inf: "silabser.inf",
        cat: "silabser.cat",
        cab: Some(Cab {
            url: "https://catalog.s.download.windowsupdate.com/d/msdownload/update/driver/drvs/2025/02/c88935e9-3a58-4d62-9f2e-1e57f76f0a18_daa26e176a8b975367075ea24f0dfeeda779ef4c.cab",
            hash: "9fd3f276f7af17e29d2ad29a1f28554c2103b3c944dfd87f6d37db45aa83cd0e",
            embedded: include_bytes!(concat!(env!("OUT_DIR"), "/cp210x.cab")),
        }),
    },
    Driver {
        id: "ch340",
        manufacturer: "WCH",
        version: "3.9.2024.09",
        inf: "CH341SER.INF",
        cat: "CH341SER.CAT",
        cab: Some(Cab {
            url: "https://catalog.s.download.windowsupdate.com/c/msdownload/update/driver/drvs/2024/12/d148221c-a849-4521-adab-75fe4eeaae9f_a88ef9d328c06688d2addaac6e1a501465c88326.cab",
            hash: "e0ad5d1fbca18e20b3a7a6befacabdc7238c95a6adbffa53e1b24614f2674929",
            embedded: include_bytes!(concat!(env!("OUT_DIR"), "/ch340.cab")),
        }),
    },
    Driver {
        id: "winusb",
        manufacturer: "Apium (RP2040 Picoboot and STM32 ROM DFU)",
        version: "1.0.0.0",
        inf: "fff-winusb.inf",
        cat: "fff-winusb.cat",
        cab: None,
    },
];

impl Driver {
    fn affected(&self, devices: &[Device]) -> BTreeSet<String> {
        devices
            .iter()
            .flat_map(|device| {
                device.access.iter().filter_map(|issue| {
                    if issue.reason != AccessReason::DriverMissing {
                        return None;
                    }
                    let matches = match (self.id, device.vid, device.pid, issue.interface) {
                        ("cp210x", Some(0x10c4), Some(0xea60 | 0xea70 | 0xea71), _)
                        | ("ch340", Some(0x1a86), Some(0x7523 | 0x5523), _) => {
                            issue.transport == AccessTransport::Serial
                        }
                        ("winusb", Some(0x2e8a), Some(0x0003 | 0x000f), Some(1)) => {
                            issue.transport == AccessTransport::Picoboot
                        }
                        ("winusb", Some(0x0483), Some(0xdf11), _) => {
                            issue.transport == AccessTransport::DirectUsb
                        }
                        _ => false,
                    };
                    matches.then(|| issue.windows_instance.clone()).flatten()
                })
            })
            .collect()
    }

    fn embedded(&self) -> bool {
        if let Some(cab) = &self.cab {
            !cab.embedded.is_empty()
        } else {
            !WINUSB_CAT.is_empty()
        }
    }
}

fn system_directory() -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        length != 0 && length < buffer.len(),
        "Could not determine the Windows system directory"
    );
    Ok(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length],
    )))
}

fn staged(system: &Path, driver: &Driver) -> bool {
    let prefix = format!("{}_amd64_", driver.inf.to_ascii_lowercase());
    fs::read_dir(system.join("DriverStore/FileRepository"))
        .ok()
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with(&prefix)
        })
        .any(|entry| {
            fs::read(entry.path().join(driver.inf)).is_ok_and(|bytes| {
                let source = if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
                    String::from_utf16_lossy(
                        &bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .copied()
                            .map(u16::from_le_bytes)
                            .collect::<Vec<_>>(),
                    )
                } else {
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                source
                    .lines()
                    .filter_map(|line| line.split_once('='))
                    .any(|(key, value)| {
                        key.trim().eq_ignore_ascii_case("DriverVer")
                            && value
                                .split_once(',')
                                .is_some_and(|(_, version)| version.trim() == driver.version)
                    })
            })
        })
}

fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn powershell(system: &Path) -> PathBuf {
    system.join("WindowsPowerShell/v1.0/powershell.exe")
}

fn encode(script: &str) -> String {
    STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

fn verify_catalog(path: &Path) -> Result<()> {
    let path = wide(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        ..Default::default()
    };
    let mut trust = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_DISABLE_MD2_MD4,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // Both calls use the live path buffer and matching WINTRUST_DATA layout.
    let status =
        unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, (&raw mut trust).cast()) };
    trust.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE, &mut action, (&raw mut trust).cast()) };
    ensure!(
        status == 0,
        "The Windows driver catalog signature is invalid or untrusted (0x{:08x})",
        status as u32
    );
    Ok(())
}

fn prepare(
    system: &Path,
    directory: &Path,
    driver: &Driver,
    local: Option<&Path>,
    download: bool,
) -> Result<PathBuf> {
    let inf = directory.join(driver.inf);
    let cat = directory.join(driver.cat);
    if let Some(cab) = &driver.cab {
        let archive = directory.join("package.cab");
        if let Some(local) = local {
            ensure!(
                fs::metadata(local)?.len() <= 8 * 1024 * 1024,
                "The local CAB exceeds 8 MiB"
            );
            fs::copy(local, &archive).context("Could not copy the local CAB")?;
        } else if !cab.embedded.is_empty() {
            fs::write(&archive, cab.embedded)?;
        } else {
            ensure!(
                download,
                "An official download or a matching local CAB is required"
            );
            let output = Command::new(system.join("curl.exe"))
                .args([
                    "-q",
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--location",
                    "--max-time",
                    "60",
                    "--max-filesize",
                    "8388608",
                    "--output",
                ])
                .arg(&archive)
                .arg(cab.url)
                .stdout(Stdio::null())
                .output()?;
            ensure!(
                output.status.success(),
                "Could not download the official driver package: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let data = fs::read(&archive)?;
        ensure!(
            format!("{:x}", Sha256::digest(&data)) == cab.hash,
            "The driver archive does not match the SHA-256 pin for {} {}",
            driver.manufacturer,
            driver.version
        );
        let output = Command::new(system.join("expand.exe"))
            .arg("-F:*")
            .arg(&archive)
            .arg(directory)
            .stdout(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "Could not extract the verified Windows driver archive ({})",
            output.status
        );
    } else {
        let (inf_bytes, cat_bytes) = if let Some(local) = local {
            ensure!(
                local
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case(driver.inf)),
                "Select the signed FFF INF by its original filename"
            );
            (
                fs::read(local)?,
                fs::read(local.with_file_name(driver.cat))?,
            )
        } else {
            (WINUSB_INF.to_vec(), WINUSB_CAT.to_vec())
        };
        let normalize = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        ensure!(
            normalize(&inf_bytes) == normalize(WINUSB_INF),
            "The WinUSB INF must match the FFF interface allowlist"
        );
        ensure!(
            !cat_bytes.is_empty(),
            "A Windows-trusted catalog matching the FFF WinUSB INF is required"
        );
        fs::write(&inf, inf_bytes)?;
        fs::write(&cat, cat_bytes)?;
    }
    ensure!(
        inf.is_file() && cat.is_file(),
        "The package is missing {} or {}",
        driver.inf,
        driver.cat
    );
    verify_catalog(&cat)?;
    Ok(inf)
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn apply(
    system: &Path,
    infs: &[PathBuf],
    instances: &BTreeSet<String>,
    unattended: bool,
) -> Result<bool> {
    use std::fmt::Write as _;
    let pnp = literal(&system.join("pnputil.exe").to_string_lossy());
    let mut script = String::from("$ErrorActionPreference='Stop'\n$reboot=$false\n");
    for inf in infs {
        writeln!(
            script,
            "& {pnp} '/add-driver' {}\nif ($LASTEXITCODE -eq 3010) {{ $reboot=$true }} elseif ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}",
            literal(&inf.to_string_lossy())
        )?;
    }
    if !instances.is_empty() {
        script.push_str(include_str!("../../resources/windows/setup-bind.ps1"));
        script.push('\n');
    }
    script.push_str("$failed=$false\n");
    for instance in instances {
        // The helper rechecks the exact devnode's problem code before any change.
        writeln!(
            script,
            "try {{ if ([FffDeviceDriver]::InstallIfMissing({})) {{ $reboot=$true }} }} catch {{ $failed=$true }}",
            literal(instance)
        )?;
    }
    script.push_str("if ($failed) { exit 1 }\nif ($reboot) { exit 3010 }\nexit 0");
    let executable = powershell(system);
    let encoded = encode(&script);
    let arguments = ["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded];
    let code = if unattended {
        let output = Command::new(executable)
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .output()?;
        output
            .status
            .code()
            .context("Could not verify the Windows setup result")? as u32
    } else {
        run_elevated(&executable, &arguments.join(" "))?
    };
    ensure!(
        code == 0 || code == 3010,
        "Windows rejected a driver setup step (exit {code}). Run fff setup --check and reconnect the device."
    );
    Ok(code == 3010)
}

fn run_elevated(executable: &Path, arguments: &str) -> Result<u32> {
    let executable = wide(executable.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let parameters = wide(OsStr::new(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: parameters.as_ptr(),
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err(io::Error::last_os_error())
            .context("Windows driver setup could not obtain administrator approval");
    }
    let mut code = 0;
    let wait = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
    let got_code = unsafe { GetExitCodeProcess(info.hProcess, &mut code) };
    unsafe { CloseHandle(info.hProcess) };
    ensure!(
        wait == WAIT_OBJECT_0 && got_code != 0,
        "Could not verify the Windows setup result"
    );
    Ok(code)
}

pub(super) fn configure(
    options: &Options,
    interactive: bool,
    devices: &[Device],
    progress: &Bar,
) -> Result<Vec<Step>> {
    let system = system_directory()?;
    let helper_steps = configure_winusb(options, interactive, devices)?;
    let mut packages = BTreeMap::new();
    for (id, path) in &options.packages {
        ensure!(
            DRIVERS.iter().any(|driver| driver.id == id),
            "Unknown Windows package ID {id}"
        );
        ensure!(
            packages.insert(id.as_str(), path.as_path()).is_none(),
            "Repeated Windows package ID {id}"
        );
    }
    let drivers: Vec<_> = DRIVERS
        .iter()
        .map(|driver| {
            (
                driver,
                staged(&system, driver),
                driver.affected(devices),
                packages.get(driver.id).copied(),
            )
        })
        .filter(|(driver, _, instances, local)| {
            (driver.id != "winusb" || WINUSB_HELPER.is_empty())
                && (!instances.is_empty()
                    || local.is_some()
                    || (options.prepare_all && (driver.cab.is_some() || driver.embedded())))
        })
        .collect();
    let setup_needed = drivers.iter().any(|(driver, in_store, instances, local)| {
        if *in_store {
            !instances.is_empty()
        } else {
            local.is_some() || driver.embedded() || (!options.offline && driver.cab.is_some())
        }
    });
    let description = drivers
        .iter()
        .filter(|(_, in_store, instances, _)| !in_store || !instances.is_empty())
        .map(|(driver, _, _, _)| {
            format!("{} · {} {}", driver.id, driver.manufacturer, driver.version)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let approved = setup_needed
        && !options.check
        && (options.yes
            || (interactive && progress.suspend(|| {
                ask(
                    &description,
                    "Prepare these USB driver packages and request Windows administrator approval",
                )
            })?));
    if approved && options.unattended {
        ensure!(
            unsafe { IsUserAnAdmin() } != 0,
            "Driver setup requires an administrator terminal in this output mode. Run PowerShell as Administrator: fff setup --yes --allow-download. Offline: fff setup --yes --offline. https://zadig.akeo.ie/"
        );
    }
    let needs_download = approved
        && !options.offline
        && drivers.iter().any(|(driver, in_store, _, local)| {
            !in_store && local.is_none() && !driver.embedded() && driver.cab.is_some()
        });
    let download = needs_download
        && (options.allow_download
            || (interactive
                && progress.suspend(|| ask(
                    "The Silicon Labs CP210x and WCH CH340 packages are available from the Microsoft Update Catalog.",
                    "Allow official driver downloads during setup",
                ))?));
    let directory = if approved {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let mut infs = Vec::new();
    let mut affected = BTreeSet::new();
    let mut steps = helper_steps;
    for (driver, in_store, instances, local) in drivers {
        let step = if in_store {
            if approved {
                affected.extend(instances);
            }
            Step::new(
                driver.id,
                "present",
                format!(
                    "{} {} is in the Windows driver store.",
                    driver.manufacturer, driver.version
                ),
            )
        } else if let Some(directory) = &directory
            && (local.is_some() || driver.embedded() || (download && driver.cab.is_some()))
        {
            progress.update(Progress {
                stage: Stage::Writing,
                message: format!("Preparing {} {}", driver.manufacturer, driver.version),
                fraction: None,
            });
            let package = directory.path().join(driver.id);
            fs::create_dir(&package)?;
            match prepare(&system, &package, driver, local, download) {
                Ok(inf) => {
                    infs.push(inf);
                    affected.extend(instances);
                    Step::new(
                        driver.id,
                        "prepared",
                        format!("{} {} verified.", driver.manufacturer, driver.version),
                    )
                }
                Err(error) => Step::new(driver.id, "failed", format!("{error:#}")),
            }
        } else if driver.cab.is_none() && local.is_none() && !driver.embedded() {
            Step::new(
                driver.id,
                "manual_action",
                instances
                    .iter()
                    .filter_map(|instance| {
                        devices.iter().find(|d| {
                            d.access
                                .iter()
                                .any(|i| i.windows_instance.as_ref() == Some(instance))
                        })
                    })
                    .flat_map(|device| device.access.iter().map(|issue| issue.message.as_str()))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        } else {
            Step::new(
                driver.id,
                "setup_available",
                format!(
                    "{} {} can be added from {}.",
                    driver.manufacturer,
                    driver.version,
                    if local.is_some() || driver.embedded() {
                        "an offline package"
                    } else {
                        "the Microsoft Update Catalog, or a matching local CAB with --package"
                    }
                ),
            )
        };
        steps.push(step);
    }
    if !infs.is_empty() || !affected.is_empty() {
        progress.update(Progress {
            stage: Stage::Writing,
            message: "Installing Windows drivers".into(),
            fraction: None,
        });
        let reboot = apply(&system, &infs, &affected, options.unattended)?;
        for step in &mut steps {
            if step.status == "prepared" {
                step.status = "configured";
            }
        }
        steps.push(Step::new(
            "windows-reconnect",
            if reboot {
                "restart_required"
            } else {
                "configured"
            },
            if reboot {
                "Windows requested a restart to finish driver configuration."
            } else {
                "Reconnect a device if Windows has not finished binding its driver."
            },
        ));
    }
    if steps.is_empty() {
        let (status, message) = if devices.iter().any(|d| !d.access.is_empty()) {
            (
                "manual_action",
                "Follow the instructions for the affected USB interface below, then run fff setup --check.",
            )
        } else if devices.iter().any(crate::cli::relevant) {
            ("ready", "No supported attached interface needs a driver.")
        } else {
            (
                "no_target",
                "No supported device is attached. Use fff setup --prepare-all to stage supported packages.",
            )
        };
        steps.push(Step::new("device-access", status, message));
    }
    Ok(steps)
}

fn argument(value: &str) -> String {
    // CommandLineToArgvW quoting, including trailing backslashes in paths.
    let mut result = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            result.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
        } else {
            result.extend(std::iter::repeat_n('\\', slashes));
        }
        result.push(ch);
        slashes = 0;
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    result
}

fn configure_winusb(options: &Options, interactive: bool, devices: &[Device]) -> Result<Vec<Step>> {
    let instances = DRIVERS
        .iter()
        .find(|driver| driver.id == "winusb")
        .unwrap()
        .affected(devices);
    if WINUSB_HELPER.is_empty() || instances.is_empty() {
        return Ok(Vec::new());
    }
    if options.check {
        return Ok(vec![Step::new(
            "winusb",
            "setup_available",
            "Embedded inbox WinUSB installer available for the exact missing interface; run fff setup",
        )]);
    }
    if !options.yes
        && !(interactive
            && ask(
                "The selected ROM interface needs Microsoft's WinUSB driver.",
                "Install WinUSB with administrator privileges",
            )?)
    {
        return Ok(vec![Step::new(
            "winusb",
            "declined",
            "Run fff setup to install WinUSB",
        )]);
    }
    let admin = unsafe { IsUserAnAdmin() } != 0;
    ensure!(
        admin || (interactive && !options.unattended),
        "WinUSB is missing. In an Administrator PowerShell run: fff setup --yes --offline. Then repeat this command. Manual fallback: https://zadig.akeo.ie/"
    );
    let directory = tempfile::tempdir()?;
    let executable = directory.path().join("fff-winusb.exe");
    fs::write(&executable, WINUSB_HELPER)?;
    for (index, instance) in instances.iter().enumerate() {
        let output = directory.path().join(format!("package-{index}"));
        let code = if admin {
            use std::os::windows::process::CommandExt;
            let installed = Command::new(&executable)
                .arg(instance)
                .arg(&output)
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .output()?;
            ensure!(
                installed.status.success(),
                "WinUSB installer failed: {}",
                String::from_utf8_lossy(&installed.stderr).trim()
            );
            installed
                .status
                .code()
                .context("WinUSB installer did not return an exit code")? as u32
        } else {
            run_elevated(
                &executable,
                &format!(
                    "{} {}",
                    argument(instance),
                    argument(&output.to_string_lossy())
                ),
            )?
        };
        ensure!(
            code == 0,
            "Windows could not configure WinUSB (exit {code}). Run fff setup --check; manual installer: https://zadig.akeo.ie/"
        );
    }
    Ok(vec![Step::new(
        "winusb",
        "configured",
        "WinUSB package installed for the selected missing interfaces; device access will be rechecked",
    )])
}

pub(super) fn has_winusb_helper() -> bool {
    !WINUSB_HELPER.is_empty()
}
