use std::{io, path::Path, ptr, slice, time::Duration};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use windows_sys::Win32::{
    Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible},
    System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFO_1W, WTSActive as WTS_ACTIVE,
        WTSDisconnected as WTS_DISCONNECTED, WTSEnumerateSessionsExW, WTSFreeMemoryExW,
        WTSTypeSessionInfoLevel1,
    },
};

use crate::flash::Cancel;

#[derive(Clone, Debug)]
pub(super) struct Account {
    pub name: String,
    session: Option<u32>,
}

impl Account {
    pub fn current() -> Result<Self> {
        let mut name = vec![0u16; 1024];
        let mut length = name.len() as u32;
        if !unsafe { GetUserNameExW(NameSamCompatible, name.as_mut_ptr(), &mut length) } {
            return Err(io::Error::last_os_error())
                .context("Could not identify the Windows account.");
        }
        name.truncate(length as usize);
        Ok(Self {
            name: String::from_utf16_lossy(&name)
                .trim_end_matches('\0')
                .into(),
            session: None,
        })
    }

    pub fn other_sessions(&self) -> Result<Vec<Self>> {
        let mut level = 1;
        let mut sessions = ptr::null_mut();
        let mut count = 0;
        let success = unsafe {
            WTSEnumerateSessionsExW(
                WTS_CURRENT_SERVER_HANDLE,
                &mut level,
                0,
                &mut sessions,
                &mut count,
            )
        };
        if success == 0 {
            return Err(io::Error::last_os_error())
                .context("Could not enumerate Windows sessions.");
        }
        let mut accounts = Vec::new();
        if !sessions.is_null() {
            // These strings belong to the WTS allocation and are copied before it is freed.
            for session in unsafe { slice::from_raw_parts(sessions, count as usize) } {
                if let Some(name) = session_account(session)
                    && !name.eq_ignore_ascii_case(&self.name)
                    && !accounts
                        .iter()
                        .any(|a: &Self| a.name.eq_ignore_ascii_case(&name))
                {
                    accounts.push(Self {
                        name,
                        session: Some(session.SessionId),
                    });
                }
            }
            unsafe { WTSFreeMemoryExW(WTSTypeSessionInfoLevel1, sessions.cast(), count) };
        }
        accounts.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(accounts)
    }

    pub fn run(&self, exe: &Path, args: &[&str], cancel: &Cancel) -> Result<String> {
        let Some(session) = self.session else {
            return super::process(exe, args, cancel);
        };
        let shell = crate::setup::system_directory()?.join("WindowsPowerShell/v1.0/powershell.exe");
        let request = STANDARD.encode(serde_json::to_vec(&Request {
            user: &self.name,
            session,
            exe,
            args,
            wsl: exe
                .file_stem()
                .is_some_and(|stem| stem.eq_ignore_ascii_case("wsl")),
        })?);
        let script = format!(
            "$request = '{request}'\n{}",
            include_str!("../../../resources/windows/wsl-bridge-session.ps1")
        );
        let encoded = STANDARD.encode(
            script
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        ensure!(encoded.len() < 28_000, "The WSL request is too large.");
        super::process_with_timeout(
            &shell,
            &["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded],
            Duration::from_secs(30),
            cancel,
        )
    }
}

#[derive(Serialize)]
struct Request<'a> {
    user: &'a str,
    session: u32,
    exe: &'a Path,
    args: &'a [&'a str],
    wsl: bool,
}

fn session_account(session: &WTS_SESSION_INFO_1W) -> Option<String> {
    if session.SessionId == 0 || !matches!(session.State, WTS_ACTIVE | WTS_DISCONNECTED) {
        return None;
    }
    let user = session_text(session.pUserName);
    let domain = session_text(session.pDomainName);
    match (domain.is_empty(), user.is_empty()) {
        (_, true) => None,
        (true, false) => Some(user),
        (false, false) => Some(format!("{domain}\\{user}")),
    }
}

fn session_text(value: *const u16) -> String {
    if value.is_null() {
        return String::new();
    }
    // WTS returns NUL-terminated UTF-16 strings.
    let length = (0..)
        .take_while(|&offset| unsafe { *value.add(offset) != 0 })
        .count();
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(value, length) })
}
