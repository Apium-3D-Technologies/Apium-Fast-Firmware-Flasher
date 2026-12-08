use crate::devices::Device;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CString, c_void},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};

type Handle = *mut c_void;
type Close = unsafe extern "system" fn(Handle) -> u32;
type WordRead = unsafe extern "system" fn(Handle, u32, *mut u16) -> u32;
type WordWrite = unsafe extern "system" fn(Handle, u32, u16) -> u32;
type GetLatency = unsafe extern "system" fn(Handle, *mut u8) -> u32;
type SetLatency = unsafe extern "system" fn(Handle, u8) -> u32;

struct Library(HMODULE);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}

pub(super) struct Ftdi {
    _library: Library,
    handle: Handle,
    close: Close,
    read: WordRead,
    write: WordWrite,
    get_latency: GetLatency,
    set_latency: SetLatency,
    cycle: Close,
}

fn status(result: u32) -> Result<()> {
    ensure!(result == 0, "FTDI D2XX driver returned status {result}");
    Ok(())
}

impl Ftdi {
    pub fn open(target: &Device) -> Result<Self> {
        let serial = target
            .serial
            .as_deref()
            .filter(|s| !s.is_empty())
            .context("D2XX requires a unique USB serial number")?;
        let devices = crate::devices::scan()?;
        target.revalidate(&devices)?;
        ensure!(
            devices
                .iter()
                .filter(|d| d.vid == Some(0x0403) && d.serial.as_deref() == Some(serial))
                .count()
                == 1,
            "Ambiguous FTDI serial number"
        );
        let serial = CString::new(serial)?;
        let name: Vec<u16> = "ftd2xx.dll".encode_utf16().chain([0]).collect();
        // Resolve only the installed system driver. The loaded module owns
        // every function pointer until after FT_Close in Drop.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        ensure!(
            !module.is_null(),
            "Install the FTDI combined VCP/D2XX Windows driver"
        );
        let library = Library(module);
        macro_rules! function {
            ($name:literal,$ty:ty) => {{
                let proc = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr()) }
                    .context(concat!("Missing FTDI driver function ", $name))?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(proc) }
            }};
        }
        let open = function!(
            "FT_OpenEx",
            unsafe extern "system" fn(*const c_void, u32, *mut Handle) -> u32
        );
        let port_number = function!(
            "FT_GetComPortNumber",
            unsafe extern "system" fn(Handle, *mut i32) -> u32
        );
        let mut ftdi = Self {
            _library: library,
            handle: ptr::null_mut(),
            close: function!("FT_Close", Close),
            read: function!("FT_ReadEE", WordRead),
            write: function!("FT_WriteEE", WordWrite),
            get_latency: function!("FT_GetLatencyTimer", GetLatency),
            set_latency: function!("FT_SetLatencyTimer", SetLatency),
            cycle: function!("FT_CyclePort", Close),
        };
        status(unsafe { open(serial.as_ptr().cast(), 1, &mut ftdi.handle) })?;
        if let [port] = target.ports.as_slice() {
            let mut number = -1;
            status(unsafe { port_number(ftdi.handle, &mut number) })?;
            ensure!(
                format!("COM{number}").eq_ignore_ascii_case(&port.to_string_lossy()),
                "D2XX selected a different COM port"
            );
        }
        Ok(ftdi)
    }
    pub fn read_word(&self, address: u16) -> Result<Vec<u8>> {
        let mut word = 0;
        status(unsafe { (self.read)(self.handle, address.into(), &mut word) })?;
        Ok(word.to_le_bytes().to_vec())
    }
    pub fn write_word(&self, address: u16, value: u16) -> Result<()> {
        status(unsafe { (self.write)(self.handle, address.into(), value) })
    }
    pub fn latency(&self) -> Result<Vec<u8>> {
        let mut value = 0;
        status(unsafe { (self.get_latency)(self.handle, &mut value) })?;
        Ok(vec![value])
    }
    pub fn set_latency(&self, value: u8) -> Result<()> {
        status(unsafe { (self.set_latency)(self.handle, value) })
    }
    pub fn cycle(&self) {
        unsafe {
            (self.cycle)(self.handle);
        }
    }
}

impl Drop for Ftdi {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.close)(self.handle);
            }
        }
    }
}
