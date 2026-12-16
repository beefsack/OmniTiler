//! Native scalar metadata for the local diagnostics command, outside the owner loop.

use std::mem::size_of;
use std::ptr::null_mut;

use windows::core::w;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

pub(crate) fn display_refresh_hz(device: &str) -> u32 {
    let device: Vec<_> = device.encode_utf16().chain([0]).collect();
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..DEVMODEW::default()
    };
    if unsafe { EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0
        && mode.dmDisplayFrequency > 1
    {
        mode.dmDisplayFrequency
    } else {
        // EnumDisplaySettings reports zero and one for a driver default.
        0
    }
}

pub(crate) fn windows_release() -> String {
    let mut buffer = [0u16; 16];
    let mut bytes = size_of_val(&buffer) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion").as_ptr(),
            w!("DisplayVersion").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    // The supported host is Windows 11. Export only the documented YYHn
    // release token, never arbitrary registry text or machine identity.
    match (read, buffer) {
        (ERROR_SUCCESS, [y1 @ 48..=57, y2 @ 48..=57, 72, half @ 49..=50, 0, ..]) => {
            format!(
                "Windows 11 {}{}H{}",
                y1 as u8 as char, y2 as u8 as char, half as u8 as char
            )
        }
        _ => "Windows".to_owned(),
    }
}
