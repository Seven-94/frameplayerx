//! Opening a web page in the browser there is.

#[cfg(not(windows))]
pub fn open(address: &str) -> Result<(), String> {
    use std::process::Command;
    let mut open = if fp_core::on_a_pc() {
        let mut open = Command::new("xdg-open");
        // The library path is the launcher's, for our own libraries.
        open.arg(address)
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD");
        open
    } else {
        let mut steam = Command::new("steam");
        steam.arg(format!("steam://openurl/{address}"));
        steam
    };
    let status = open.status().map_err(|e| e.to_string())?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{:?}: {status}", open.get_program()))
}

#[cfg(windows)]
pub fn open(address: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let address: Vec<u16> = address.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated text; the rest may be null.
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            windows_sys::w!("open"),
            address.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    // Above 32 means it worked; below, what went wrong.
    (r > 32)
        .then_some(())
        .ok_or_else(|| std::io::Error::last_os_error().to_string())
}
