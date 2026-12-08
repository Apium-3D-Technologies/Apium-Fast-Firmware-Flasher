use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Read, Seek, Write},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use nusb::MaybeFuture;
use serde::Deserialize;
use windows_sys::Win32::{
    Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS, SYSTEMTIME},
    System::{
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW},
        Services::{
            CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
            SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
        },
        SystemInformation::GetLocalTime,
        Threading::CREATE_NO_WINDOW,
    },
    UI::Shell::IsUserAnAdmin,
};

use crate::{devices, flash::Cancel};

mod accounts;

use accounts::Account;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const RETRY_INTERVAL: Duration = Duration::from_secs(3);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UsbipdState {
    devices: Vec<UsbipdDevice>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UsbipdDevice {
    bus_id: Option<String>,
    instance_id: String,
    description: String,
    persisted_guid: Option<String>,
    #[serde(rename = "ClientIPAddress")]
    client_ip_address: Option<String>,
}

type DeviceKey = (String, String);

impl UsbipdDevice {
    fn key(&self) -> Option<DeviceKey> {
        let bus = self.bus_id.as_deref()?;
        let (controller, port) = bus.split_once('-')?;
        let valid = |number: &str| {
            !number.starts_with('0')
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && number.parse::<u8>().is_ok_and(|n| (1..=99).contains(&n))
        };
        (valid(controller) && valid(port))
            .then(|| (bus.to_owned(), self.instance_id.to_ascii_uppercase()))
    }

    fn next_command(&self, can_bind: bool) -> Option<&'static str> {
        if self.client_ip_address.is_some() {
            None
        } else if can_bind && self.persisted_guid.is_none() {
            Some("bind")
        } else {
            // usbipd can attach an unbound device if an administrator has
            // configured an AutoBind policy for it.
            Some("attach")
        }
    }
}

struct Connected {
    label: String,
    attached: bool,
    next_attempt: Instant,
    last_error: Option<String>,
}

struct Destination {
    account: Account,
    distribution: String,
}

impl Destination {
    fn label(&self) -> String {
        format!(
            "{} · {}",
            clean(&self.account.name),
            clean(&self.distribution)
        )
    }

    fn attach(&self, usbipd: &Path, bus_id: &str, cancel: &Cancel) -> Result<String> {
        self.account.run(
            usbipd,
            &[
                "attach",
                "--busid",
                bus_id,
                &format!("--wsl={}", self.distribution),
            ],
            cancel,
        )
    }
}

fn usb_id(instance: &str) -> Option<(u16, u16)> {
    let instance = instance.strip_prefix("USB\\VID_")?;
    let (vid, instance) = instance.split_once("&PID_")?;
    let (pid, _) = instance.split_once('\\')?;
    super::parse_usb_id(&format!("{vid}:{pid}")).ok()
}

fn target(
    id @ (vid, pid): (u16, u16),
    info: Option<&nusb::DeviceInfo>,
    extra: &[(u16, u16)],
) -> bool {
    let product = info.and_then(nusb::DeviceInfo::product_string);
    let (boards, boot_protocol) = devices::usb_profiles(vid, pid, product);
    extra.contains(&id)
        || crate::usb_name::DFU_IDS.contains(&id)
        || !boards.is_empty()
        || boot_protocol.is_some()
        || devices::USB_SERIAL_BRIDGES
            .iter()
            .any(|&(v, p, _)| id == (v, p))
        || info.is_some_and(|info| {
            let firmware_interface =
                |class, subclass| matches!((class, subclass), (2, 2) | (0xfe, 1));
            firmware_interface(info.class(), info.subclass())
                || info
                    .interfaces()
                    .any(|interface| firmware_interface(interface.class(), interface.subclass()))
        })
}

pub(super) fn run(
    distribution: Option<&str>,
    windows_user: Option<&str>,
    can_prompt: bool,
    extra: &[(u16, u16)],
    cancel: &Cancel,
) -> Result<()> {
    let usbipd = usbipd_path()?;
    let can_bind = unsafe { IsUserAnAdmin() } != 0;
    let version = process(&usbipd, &["--version"], cancel)?;
    ensure!(
        version
            .trim()
            .split('.')
            .next()
            .and_then(|major| major.parse::<u32>().ok())
            >= Some(5),
        "Update usbipd-win to version 5 or later."
    );
    check_service()?;
    let destinations = destinations(windows_user, can_bind, cancel)?;
    let destination = select_destination(&destinations, distribution, can_prompt)?;
    let label = destination.label();

    log(&format!(
        "Watching for USB microcontrollers via {label}. Keep its WSL 2 shell open. Press Ctrl+C to stop."
    ))?;
    let mut connected = BTreeMap::<DeviceKey, Connected>::new();
    let mut last_scan_error = None;
    while !cancel.requested() {
        match snapshot(&usbipd, cancel) {
            Ok(devices) => {
                last_scan_error = None;
                forward(
                    &usbipd,
                    &devices,
                    &mut connected,
                    extra,
                    destination,
                    can_bind,
                    cancel,
                )?;
            }
            Err(error) if !cancel.requested() => {
                let message = error.to_string();
                if last_scan_error.as_ref() != Some(&message) {
                    log(&format!("Error reading USB devices: {message}"))?;
                    last_scan_error = Some(message);
                }
            }
            Err(_) => break,
        }
        thread::sleep(POLL_INTERVAL);
    }
    log("WSL bridge stopped.")?;
    Ok(())
}

fn matches_account(account: &str, requested: &str) -> bool {
    account.eq_ignore_ascii_case(requested)
        || (!requested.contains('\\')
            && account
                .rsplit('\\')
                .next()
                .is_some_and(|user| user.eq_ignore_ascii_case(requested)))
}

fn destinations(
    windows_user: Option<&str>,
    elevated: bool,
    cancel: &Cancel,
) -> Result<Vec<Destination>> {
    let wsl = crate::setup::system_directory()?.join("wsl.exe");
    ensure!(wsl.is_file(), "WSL is missing. Run wsl --install.");
    let current = Account::current()?;
    if !elevated && let Some(requested) = windows_user {
        ensure!(
            matches_account(&current.name, requested),
            "Run as Administrator to select another Windows account."
        );
    }
    let mut accounts = if elevated {
        match current.other_sessions() {
            Ok(accounts) => accounts,
            Err(error) => {
                log(&format!("Could not list other Windows sessions: {error:#}"))?;
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    accounts.insert(0, current);
    if let Some(requested) = windows_user {
        accounts.retain(|account| matches_account(&account.name, requested));
        ensure!(
            !accounts.is_empty(),
            "Windows account '{requested}' has no signed-in session."
        );
        ensure!(
            accounts.len() == 1,
            "Several Windows accounts match '{requested}'. Use --windows-user DOMAIN\\USER."
        );
    }
    let mut destinations = Vec::new();
    for account in accounts {
        if cancel.requested() {
            break;
        }
        match running_distributions(&account, &wsl, cancel) {
            Ok(names) => destinations.extend(names.into_iter().map(|distribution| Destination {
                account: account.clone(),
                distribution,
            })),
            Err(error) if !cancel.requested() => {
                log(&format!(
                    "Could not query WSL for {}: {error:#}",
                    account.name
                ))?;
            }
            Err(_) => break,
        }
    }
    if !elevated {
        ensure!(
            !destinations.is_empty(),
            "No WSL 2 distribution is running for this Windows account. Open a WSL 2 shell or run as Administrator to include other signed-in accounts."
        );
    }
    ensure!(
        !destinations.is_empty(),
        "No running WSL 2 distribution found in the selected Windows sessions."
    );
    Ok(destinations)
}

fn select_destination<'a>(
    destinations: &'a [Destination],
    distribution: Option<&str>,
    can_prompt: bool,
) -> Result<&'a Destination> {
    if let Some(name) = distribution {
        let mut matches = destinations
            .iter()
            .filter(|item| item.distribution.eq_ignore_ascii_case(name));
        let destination = matches.next().with_context(|| {
            format!(
                "WSL 2 distribution '{name}' is not running. Available: {}.",
                destinations
                    .iter()
                    .map(Destination::label)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        ensure!(
            matches.next().is_none(),
            "Several Windows accounts are running '{name}'. Specify --windows-user DOMAIN\\USER."
        );
        return Ok(destination);
    }
    if let [destination] = destinations {
        return Ok(destination);
    }
    ensure!(
        can_prompt,
        "Select a running WSL 2 distribution with --distribution <NAME>."
    );
    let labels: Vec<_> = destinations.iter().map(Destination::label).collect();
    Ok(&destinations[super::prompt::select(
        "Choose a running WSL 2 distribution by Windows account",
        &labels,
    )?])
}

fn snapshot(usbipd: &Path, cancel: &Cancel) -> Result<BTreeMap<DeviceKey, UsbipdDevice>> {
    let output = process(usbipd, &["state"], cancel)?;
    parse_state(&output)
}

fn parse_state(output: &str) -> Result<BTreeMap<DeviceKey, UsbipdDevice>> {
    let state: UsbipdState =
        serde_json::from_str(output).context("usbipd returned invalid device state.")?;
    Ok(state
        .devices
        .into_iter()
        .filter_map(|device| Some((device.key()?, device)))
        .collect())
}

fn observe(
    devices: &BTreeMap<DeviceKey, UsbipdDevice>,
    connected: &mut BTreeMap<DeviceKey, Connected>,
    mut is_target: impl FnMut((u16, u16), &str) -> bool,
) -> Vec<String> {
    let mut events = Vec::new();
    connected.retain(|key, entry| {
        if devices.contains_key(key) {
            return true;
        }
        events.push(format!("Disconnected {}", entry.label));
        false
    });
    for (key @ (bus_id, instance_id), device) in devices {
        let attached = device.client_ip_address.is_some();
        if let Some(entry) = connected.get_mut(key) {
            if entry.attached && !attached {
                events.push(format!("USB/IP detached {}", entry.label));
                entry.next_attempt = Instant::now();
            }
            entry.attached = attached;
            continue;
        }
        let Some(id @ (vid, pid)) = usb_id(instance_id) else {
            continue;
        };
        if !is_target(id, instance_id) {
            continue;
        }
        let description = clean(&device.description);
        let label = format!("{bus_id} [{vid:04x}:{pid:04x}] {description}");
        events.push(format!(
            "Connected {label}{}",
            if attached {
                " (already attached via USB/IP)"
            } else {
                ""
            }
        ));
        connected.insert(
            key.clone(),
            Connected {
                label,
                attached,
                next_attempt: Instant::now(),
                last_error: None,
            },
        );
    }
    events
}

fn forward(
    usbipd: &Path,
    devices: &BTreeMap<DeviceKey, UsbipdDevice>,
    connected: &mut BTreeMap<DeviceKey, Connected>,
    extra: &[(u16, u16)],
    destination: &Destination,
    can_bind: bool,
    cancel: &Cancel,
) -> Result<()> {
    let usb_info = std::cell::OnceCell::new();
    for event in observe(devices, connected, |id, instance_id| {
        let infos: &Vec<_> =
            usb_info.get_or_init(|| nusb::list_devices().wait().into_iter().flatten().collect());
        let info = infos.iter().find(|info| {
            info.instance_id()
                .to_string_lossy()
                .eq_ignore_ascii_case(instance_id)
        });
        target(id, info, extra)
    }) {
        log(&event)?;
    }
    // Refresh the snapshot after each mutation. A device can re-enumerate with
    // a different Windows instance ID while usbipd is changing its driver.
    let next = connected
        .iter_mut()
        .filter_map(|(key, entry)| {
            let action = devices.get(key)?.next_command(can_bind)?;
            Some((entry.next_attempt, &key.0, entry, action))
        })
        .min_by_key(|(when, _, _, _)| *when);
    if let Some((when, bus_id, entry, action)) = next
        && when <= Instant::now()
        && !cancel.requested()
    {
        let result = if action == "attach" {
            destination.attach(usbipd, bus_id, cancel)
        } else {
            process(usbipd, &["bind", "--busid", bus_id], cancel)
        };
        match result {
            Ok(_) => {
                if action == "attach" {
                    log(&format!(
                        "Forwarded to WSL {} via {}",
                        entry.label,
                        destination.label()
                    ))?;
                }
                entry.last_error = None;
                entry.next_attempt = Instant::now()
                    + if action == "attach" {
                        RETRY_INTERVAL
                    } else {
                        POLL_INTERVAL
                    };
            }
            Err(error) if !cancel.requested() => {
                let message = transfer_error(action, &error.to_string());
                if entry.last_error.as_ref() != Some(&message) {
                    log(&format!("Error {} ({message})", entry.label))?;
                    entry.last_error = Some(message);
                }
                entry.next_attempt = Instant::now() + RETRY_INTERVAL;
            }
            Err(_) => {}
        }
    }
    Ok(())
}

fn transfer_error(action: &str, error: &str) -> String {
    if action == "attach" && error.starts_with("There is no WSL 2 distribution running") {
        return "attach: No WSL 2 distribution is running in the selected Windows account. Reopen its WSL shell.".into();
    }
    format!("{action}: {error}")
}

fn usbipd_path() -> Result<PathBuf> {
    let mut folder = vec![0u16; 32768];
    let mut size = (folder.len() * size_of::<u16>()) as u32;
    let key: Vec<u16> = "SOFTWARE\\usbipd-win\0".encode_utf16().collect();
    let value: Vec<u16> = "APPLICATIONFOLDER\0".encode_utf16().collect();
    // The MSI registers its directory in HKLM. Resolve that path before
    // launching an executable from this elevated process.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            ptr::null_mut(),
            folder.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let end = folder
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(folder.len());
    let folder = PathBuf::from(OsString::from_wide(&folder[..end]));
    let exe = folder.join("usbipd.exe");
    ensure!(
        status == ERROR_SUCCESS && folder.is_absolute() && exe.is_file(),
        "usbipd-win is missing. Install it with winget install --exact dorssel.usbipd-win."
    );
    Ok(exe)
}

fn check_service() -> Result<()> {
    let name: Vec<u16> = "usbipd\0".encode_utf16().collect();
    let mut status = SERVICE_STATUS::default();
    // Each service handle is closed after its last use.
    let result = unsafe {
        let manager = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        ensure!(
            !manager.is_null(),
            "Could not open Windows Service Control Manager."
        );
        let service = OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS);
        let result = if service.is_null() {
            Err(io::Error::last_os_error())
        } else {
            let result = (QueryServiceStatus(service, &mut status) != 0)
                .then_some(())
                .ok_or_else(io::Error::last_os_error);
            CloseServiceHandle(service);
            result
        };
        CloseServiceHandle(manager);
        result
    };
    if let Err(error) = result {
        if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) {
            bail!("The usbipd service is missing. Repair the usbipd-win installation.");
        }
        bail!("Could not check the usbipd service: {error}");
    }
    ensure!(
        status.dwCurrentState == SERVICE_RUNNING,
        "The usbipd service is stopped. Run Start-Service usbipd in Administrator PowerShell."
    );
    Ok(())
}

fn running_distributions(account: &Account, wsl: &Path, cancel: &Cancel) -> Result<Vec<String>> {
    let list = match account.run(wsl, &["--list", "--verbose"], cancel) {
        Ok(list) => list,
        Err(error) if !cancel.requested() => {
            ensure!(
                account.run(wsl, &["--status"], cancel).is_ok(),
                "WSL is unavailable: {error}. Check wsl --status or run wsl --install."
            );
            bail!("Could not list WSL distributions: {error}");
        }
        Err(error) => return Err(error),
    };
    // Some WSL versions ignore --running when it is combined with --verbose.
    // Match the names from the quiet list against the versions in the verbose list.
    let running = account.run(wsl, &["--list", "--running", "--quiet"], cancel)?;
    Ok(running_wsl2(&list, &running))
}

fn running_wsl2(list: &str, running: &str) -> Vec<String> {
    list.lines()
        .filter_map(|line| {
            let (columns, version) = line.trim_end().rsplit_once(char::is_whitespace)?;
            let (name, _) = columns.trim().rsplit_once("  ")?;
            let name = name.trim().strip_prefix("* ").unwrap_or(name.trim());
            (version == "2"
                && name != "docker-desktop-data"
                && running.lines().any(|line| line.trim() == name))
            .then(|| name.to_owned())
        })
        .collect()
}

fn process(exe: &Path, args: &[&str], cancel: &Cancel) -> Result<String> {
    process_with_timeout(exe, args, COMMAND_TIMEOUT, cancel)
}

fn process_with_timeout(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    cancel: &Cancel,
) -> Result<String> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(exe.parent().context("Missing executable directory.")?)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !cancel.requested() && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            pending => {
                let _ = child.kill();
                let _ = child.wait();
                pending?;
                ensure!(!cancel.requested(), "Cancelled.");
                bail!(
                    "{} {} timed out.",
                    exe.file_stem().unwrap_or_default().to_string_lossy(),
                    args[0]
                );
            }
        }
    };
    stdout.rewind()?;
    let mut bytes = Vec::new();
    stdout.read_to_end(&mut bytes)?;
    let text = windows_text(&bytes);
    if !status.success() {
        bytes.clear();
        stderr.rewind()?;
        stderr.read_to_end(&mut bytes)?;
        let error = windows_text(&bytes);
        let lines = error.lines().chain(text.lines());
        let message = lines
            .clone()
            .find_map(|line| line.strip_prefix("usbipd: error: "))
            .or_else(|| lines.into_iter().find(|line| !line.trim().is_empty()));
        bail!(
            "{}",
            message
                .map(clean)
                .unwrap_or_else(|| format!("{} returned {status}.", args[0]))
        );
    }
    Ok(text)
}

fn windows_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.get(1) == Some(&0) {
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        return String::from_utf16_lossy(&units)
            .trim_start_matches('\u{feff}')
            .to_owned();
    }
    String::from_utf8_lossy(bytes)
        .trim_start_matches('\u{feff}')
        .to_owned()
}

fn clean(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}

fn log(message: &str) -> io::Result<()> {
    let mut now = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut now) };
    let mut stdout = io::stdout().lock();
    writeln!(
        stdout,
        "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}] {message}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds,
    )?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconnects_a_bound_device_and_ignores_unrelated_usb() -> Result<()> {
        let board = |bus, binding: Option<&str>, client: Option<&str>| {
            json!({
                "BusId": bus,
                "InstanceId": r"USB\VID_2341&PID_0043\UNO",
                "Description": "Arduino Uno",
                "PersistedGuid": binding,
                "ClientIPAddress": client,
            })
        };
        let mut connected = BTreeMap::new();
        let first = json!({"Devices": [
            board(Some("4-4"), None, None),
            {
                "BusId": "4-5",
                "InstanceId": r"USB\VID_046D&PID_C628\HID",
                "Description": "USB Input Device",
                "PersistedGuid": null,
                "ClientIPAddress": null,
            }
        ]});
        let mut scan = |state: serde_json::Value| -> Result<_> {
            let devices = parse_state(&state.to_string())?;
            let events = observe(&devices, &mut connected, |id, _| target(id, None, &[]));
            let commands: Vec<_> = connected
                .keys()
                .filter_map(|key| devices.get(key)?.next_command(true))
                .collect();
            Ok((events, commands))
        };

        assert_eq!(
            scan(first)?,
            (
                vec!["Connected 4-4 [2341:0043] Arduino Uno".into()],
                vec!["bind"]
            )
        );
        assert_eq!(
            scan(json!({"Devices": [board(Some("4-4"), Some("guid"), None)]}))?,
            (vec![], vec!["attach"])
        );
        assert_eq!(
            scan(json!({"Devices": [board(Some("4-4"), Some("guid"), Some("172.24.0.2"))]}))?,
            (vec![], vec![])
        );
        assert_eq!(
            scan(json!({"Devices": [board(Some("4-4"), Some("guid"), None)]}))?,
            (
                vec!["USB/IP detached 4-4 [2341:0043] Arduino Uno".into()],
                vec!["attach"]
            )
        );
        assert_eq!(
            scan(json!({"Devices": [board(None, Some("guid"), None)]}))?,
            (
                vec!["Disconnected 4-4 [2341:0043] Arduino Uno".into()],
                vec![]
            )
        );
        assert_eq!(
            scan(json!({"Devices": [board(Some("7-2"), Some("guid"), None)]}))?,
            (
                vec!["Connected 7-2 [2341:0043] Arduino Uno".into()],
                vec!["attach"]
            )
        );
        Ok(())
    }

    #[test]
    fn includes_bootloaders_serial_bridges_and_explicit_ids() {
        assert!(target((0x03eb, 0x2fef), None, &[]));
        assert!(target((0x03eb, 0x2fee), None, &[]));
        assert!(target((0x03eb, 0x6124), None, &[]));
        assert!(target((0x1a86, 0x7523), None, &[]));
        assert!(!target((0x1209, 0xfedc), None, &[]));
        assert!(target((0x1209, 0xfedc), None, &[(0x1209, 0xfedc)]));
    }

    #[test]
    fn standard_user_attaches_shared_or_policy_allowed_devices() -> Result<()> {
        let mut device = serde_json::from_value::<UsbipdDevice>(json!({
            "BusId": "10-2",
            "InstanceId": r"USB\VID_2341&PID_0042\MEGA",
            "Description": "USB Serial Device (COM40)",
        }))?;
        assert_eq!(device.next_command(false), Some("attach"));
        assert_eq!(device.next_command(true), Some("bind"));
        device.persisted_guid = Some("guid".into());
        assert_eq!(device.next_command(false), Some("attach"));
        device.client_ip_address = Some("172.24.0.2".into());
        assert_eq!(device.next_command(false), None);
        assert!(
            transfer_error(
                "attach",
                "There is no WSL 2 distribution running; keep a command prompt open."
            )
            .contains("the selected Windows account")
        );
        assert_eq!(
            transfer_error(
                "attach",
                "Device is not shared; run usbipd bind as administrator."
            ),
            "attach: Device is not shared; run usbipd bind as administrator."
        );
        Ok(())
    }

    #[test]
    fn reads_wsl_utf16_output_and_usbipd_utf8_output() {
        let expected = "  NAME      STATE    VERSION\r\n* Ubuntu    Running  2\r\n";
        let utf16: Vec<_> = expected.encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(windows_text(&utf16), expected);
        assert_eq!(windows_text("Gerät erkannt".as_bytes()), "Gerät erkannt");
    }

    #[test]
    fn offers_only_running_wsl2_distributions() {
        let verbose = concat!(
            "  NAME                      STATE               VERSION\r\n",
            "* Ubuntu                    Wird ausgeführt     2\r\n",
            "  podman-machine-default    Wird ausgeführt     2\r\n",
            "  Ubuntu-24.04              Beendet             2\r\n",
            "  Ubuntu  Legacy            Wird ausgeführt     1\r\n",
            "  docker-desktop-data       Wird ausgeführt     2\r\n",
        );
        let running =
            "Ubuntu\r\npodman-machine-default\r\nUbuntu  Legacy\r\ndocker-desktop-data\r\n";
        assert_eq!(
            running_wsl2(verbose, running),
            ["Ubuntu", "podman-machine-default"]
        );
        assert!(running_wsl2(verbose, "").is_empty());
    }

    #[test]
    fn selects_single_destination_without_prompting() -> Result<()> {
        let account = Account::current()?;
        let choices = [
            Destination {
                account: account.clone(),
                distribution: "Ubuntu".into(),
            },
            Destination {
                account,
                distribution: "Debian".into(),
            },
        ];
        let destination = select_destination(&choices[..1], None, false)?;
        assert_eq!(destination.distribution, "Ubuntu");
        assert!(
            select_destination(&choices, None, false)
                .err()
                .unwrap()
                .to_string()
                .contains("--distribution")
        );
        assert!(select_destination(&choices[..1], Some("Debian"), false).is_err());
        Ok(())
    }

    #[test]
    fn account_qualifies_duplicate_distribution_names() -> Result<()> {
        let mut first = Account::current()?;
        first.name = r"WORKSTATION\julian".into();
        let mut second = first.clone();
        second.name = r"WORKSTATION\operator".into();
        let choices = [
            Destination {
                account: first,
                distribution: "Ubuntu".into(),
            },
            Destination {
                account: second,
                distribution: "Ubuntu".into(),
            },
        ];
        assert!(matches_account(&choices[0].account.name, "Julian"));
        assert!(!matches_account(&choices[0].account.name, r"OTHER\julian"));
        assert!(
            select_destination(&choices, Some("Ubuntu"), false)
                .err()
                .unwrap()
                .to_string()
                .contains("--windows-user")
        );
        let destination = select_destination(&choices[..1], Some("ubuntu"), false)?;
        assert_eq!(destination.label(), r"WORKSTATION\julian · Ubuntu");
        Ok(())
    }
}
