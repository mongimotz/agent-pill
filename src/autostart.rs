//! Start with Windows: a value under HKCU\...\CurrentVersion\Run that points to this exe.

use windows::core::HSTRING;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::*;

const KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const NAME: &str = "Agent Pill";

pub fn enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(KEY), &HSTRING::from(NAME), RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn set(on: bool) -> Result<(), String> {
    unsafe {
        let err = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let v: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(KEY), &HSTRING::from(NAME), REG_SZ.0, Some(v.as_ptr() as *const _), (v.len() * 2) as u32)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(KEY), &HSTRING::from(NAME))
        };
        if err == ERROR_SUCCESS || (!on && err == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(format!("registry error {}", err.0))
        }
    }
}
