//! Avvio automatico con Windows tramite la chiave `Run` dell'utente corrente (non richiede privilegi).

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use anyhow::{Context, Result};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
use windows::core::w;

pub fn set_autostart(enabled: bool, exe: &Path) -> Result<()> {
    let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = w!("OrdusWallpaper");

    if enabled {
        let mut command: Vec<u16> = std::ffi::OsString::from(format!("\"{}\"", exe.display())).encode_wide().collect();
        command.push(0);
        let bytes = unsafe { std::slice::from_raw_parts(command.as_ptr() as *const u8, command.len() * 2) };
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, subkey, name, REG_SZ.0, Some(bytes.as_ptr().cast()), bytes.len() as u32)
        }
        .ok()
        .context("scrittura della chiave di avvio automatico")
    } else {
        let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey, name) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        status.ok().context("rimozione della chiave di avvio automatico")
    }
}
