//! Values in the registry.

use super::wide;
use std::io;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
pub use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

/// The text `name` under `key`, when it is set to some.
pub fn text(root: HKEY, key: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 512];
    let len = read(root, key, name, RRF_RT_REG_SZ, &mut buffer)? / 2;
    let text = String::from_utf16_lossy(&buffer[..len.min(buffer.len())]);
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!text.is_empty()).then(|| text.to_string())
}

pub fn number(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let mut value = [0u32; 1];
    read(root, key, name, RRF_RT_REG_DWORD, &mut value)?;
    Some(value[0])
}

/// Sets the text `name` under `key`, or takes it away with `None`.
pub fn set_text(root: HKEY, key: &str, name: &str, text: Option<&str>) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: NUL-terminated names, and text with its size.
    let result = unsafe {
        match text.map(wide) {
            Some(t) => RegSetKeyValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                t.as_ptr().cast(),
                size_of_val(&t[..]) as u32,
            ),
            None => RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()),
        }
    };
    match result {
        ERROR_SUCCESS => Ok(()),
        ERROR_FILE_NOT_FOUND if text.is_none() => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}

/// Takes `key` away, which has no others in it.
#[cfg(test)]
pub fn delete_key(root: HKEY, key: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Registry::RegDeleteKeyW;
    // SAFETY: a NUL-terminated name.
    match unsafe { RegDeleteKeyW(root, wide(key).as_ptr()) } {
        ERROR_SUCCESS => Ok(()),
        e => Err(io::Error::from_raw_os_error(e as i32)),
    }
}

/// Reads a value of `kind` into `buffer`; its size in bytes.
fn read<T>(
    root: HKEY,
    key: &str,
    name: &str,
    kind: REG_VALUE_TYPE,
    buffer: &mut [T],
) -> Option<usize> {
    let mut bytes = size_of_val(buffer) as u32;
    // SAFETY: NUL-terminated names and a buffer with its size.
    let result = unsafe {
        RegGetValueW(
            root,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            kind,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    (result == 0).then_some(bytes as usize)
}
