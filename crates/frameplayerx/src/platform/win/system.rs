//! What Windows says about itself and the PC.

use super::registry::{self, HKEY_LOCAL_MACHINE};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

/// Busy and total time of all cores.
pub fn cpu_times() -> Option<(u64, u64)> {
    let mut times = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut times;
    // SAFETY: three places to write to.
    if unsafe { GetSystemTimes(idle, kernel, user) } == 0 {
        return None;
    }
    let [idle, kernel, user] =
        times.map(|t| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime));
    // Kernel time has the idle time in it.
    let total = kernel + user;
    Some((total.saturating_sub(idle), total))
}

/// Total and available memory, bytes.
pub fn memory() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure says its size.
    let done = unsafe { GlobalMemoryStatusEx(&mut status) };
    (done != 0).then_some((status.ullTotalPhys, status.ullAvailPhys))
}

/// Whether a program with this file name is running.
pub fn is_running(program: &str) -> bool {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the list is closed once read, into an entry that says its size.
    unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if list == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut found = false;
        let mut more = Process32FirstW(list, &mut entry) != 0;
        while more && !found {
            let len = entry.szExeFile.iter().take_while(|&&c| c != 0).count();
            found = String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(program);
            more = Process32NextW(list, &mut entry) != 0;
        }
        CloseHandle(list);
        found
    }
}

/// The version of Windows and the PC's model, for the report.
pub fn describe() -> String {
    const VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let text = |name| registry::text(HKEY_LOCAL_MACHINE, VERSION, name);
    let build = text("CurrentBuild").unwrap_or_default();
    // Windows 11 still calls itself 10 here.
    let mut s = if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        "Windows 11".to_string()
    } else {
        text("ProductName").unwrap_or_else(|| "Windows".into())
    };
    if let Some(version) = text("DisplayVersion") {
        s += &format!(" {version}");
    }
    let update = registry::number(HKEY_LOCAL_MACHINE, VERSION, "UBR").unwrap_or(0);
    s += &format!(" (build {build}.{update}), {}", std::env::consts::ARCH);
    for (key, name) in [
        (r"HARDWARE\DESCRIPTION\System\BIOS", "SystemProductName"),
        (
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        ),
    ] {
        if let Some(value) = registry::text(HKEY_LOCAL_MACHINE, key, name) {
            s += &format!(", {value}");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_says_how_busy_and_full_the_pc_is() {
        let (busy, total) = cpu_times().unwrap();
        assert!(busy > 0 && busy <= total);
        let (total, available) = memory().unwrap();
        assert!(available > 0 && available < total);
        let s = describe();
        assert!(s.starts_with("Windows ") && s.contains("(build "), "{s}");
    }
}
