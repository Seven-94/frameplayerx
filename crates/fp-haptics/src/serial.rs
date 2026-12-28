//! The serial ports TCode devices are plugged into.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub use system::{USUAL_PORT, is_port};

/// A serial port that may have a TCode device on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerialPortInfo {
    /// Device path, e.g. `/dev/ttyACM0`, or the port's name, e.g. `COM3`.
    pub path: PathBuf,
    /// The `/dev/serial/by-id` name when there is one (usually names the
    /// board, e.g. `usb-Espressif_ESP32...`).
    pub description: Option<String>,
}

/// Opens a serial port for TCode: raw mode, 8 data bits, no parity, one
/// stop bit, no flow control, ignore modem lines, non-blocking.
pub fn open_serial(path: &Path, baud: u32) -> Result<File> {
    system::open(path, baud)
}

/// The serial ports there are, sorted.
pub fn list_serial_ports() -> Vec<SerialPortInfo> {
    system::list()
}

#[cfg(unix)]
mod system {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    /// What the first device plugged in is called.
    pub const USUAL_PORT: &str = "/dev/ttyACM0";

    /// Whether `path` can name a serial port.
    pub fn is_port(path: &str) -> bool {
        path.starts_with('/')
    }

    fn baud_constant(baud: u32) -> Result<libc::speed_t> {
        Ok(match baud {
            9600 => libc::B9600,
            19_200 => libc::B19200,
            38_400 => libc::B38400,
            57_600 => libc::B57600,
            115_200 => libc::B115200,
            230_400 => libc::B230400,
            460_800 => libc::B460800,
            921_600 => libc::B921600,
            other => return Err(Error::Unsupported(format!("baud rate {other}"))),
        })
    }

    pub fn open(path: &Path, baud: u32) -> Result<File> {
        let speed = baud_constant(baud)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let fd = file.as_raw_fd();
        // SAFETY: `fd` is an open descriptor owned by `file` for the duration of
        // these calls, and `tio` is a plain C struct fully initialised by
        // tcgetattr before use.
        unsafe {
            let mut tio: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut tio) != 0 {
                return Err(io::Error::last_os_error().into());
            }
            libc::cfmakeraw(&mut tio);
            tio.c_cflag &= !(libc::PARENB | libc::CSTOPB | libc::CSIZE | libc::CRTSCTS);
            tio.c_cflag |= libc::CS8 | libc::CLOCAL | libc::CREAD;
            tio.c_iflag &= !(libc::IXON | libc::IXOFF | libc::IXANY);
            tio.c_cc[libc::VMIN] = 0;
            tio.c_cc[libc::VTIME] = 0;
            if libc::cfsetispeed(&mut tio, speed) != 0 || libc::cfsetospeed(&mut tio, speed) != 0 {
                return Err(io::Error::last_os_error().into());
            }
            if libc::tcsetattr(fd, libc::TCSANOW, &tio) != 0 {
                return Err(io::Error::last_os_error().into());
            }
            libc::tcflush(fd, libc::TCIOFLUSH);
        }
        Ok(file)
    }

    /// Lists `/dev/ttyACM*` and `/dev/ttyUSB*`, sorted, with their
    /// `/dev/serial/by-id` names.
    pub fn list() -> Vec<SerialPortInfo> {
        list_in(Path::new("/dev"))
    }

    fn list_in(dev: &Path) -> Vec<SerialPortInfo> {
        let by_id: Vec<(PathBuf, String)> = std::fs::read_dir(dev.join("serial/by-id"))
            .map(|rd| {
                rd.filter_map(std::result::Result::ok)
                    .filter_map(|e| {
                        let target = std::fs::canonicalize(e.path()).ok()?;
                        Some((target, e.file_name().to_string_lossy().into_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut ports: Vec<SerialPortInfo> = std::fs::read_dir(dev)
            .map(|rd| {
                rd.filter_map(std::result::Result::ok)
                    .filter(|e| {
                        let n = e.file_name();
                        let n = n.to_string_lossy();
                        n.starts_with("ttyACM") || n.starts_with("ttyUSB")
                    })
                    .map(|e| {
                        let path = e.path();
                        let canonical =
                            std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                        let description = by_id
                            .iter()
                            .find(|(t, _)| *t == canonical)
                            .map(|(_, n)| n.clone());
                        SerialPortInfo { path, description }
                    })
                    .collect()
            })
            .unwrap_or_default();
        ports.sort_by(|a, b| a.path.cmp(&b.path));
        ports
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::axis::Axis;
        use crate::device::Device;
        use crate::tcode::{DEFAULT_BAUD, TcodeConfig, TcodeDevice, TcodeEndpoint};
        use std::io::Read;

        #[test]
        fn serial_over_pty() {
            // A pseudo-terminal stands in for /dev/ttyACM0.
            // SAFETY: plain libc calls on a descriptor we own; ptsname_r writes
            // into a buffer we provide with its length.
            let (master, slave_path) = unsafe {
                let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
                assert!(fd >= 0);
                assert_eq!(libc::grantpt(fd), 0);
                assert_eq!(libc::unlockpt(fd), 0);
                let mut buf = [0 as libc::c_char; 128];
                assert_eq!(libc::ptsname_r(fd, buf.as_mut_ptr(), buf.len()), 0);
                let name = std::ffi::CStr::from_ptr(buf.as_ptr())
                    .to_string_lossy()
                    .into_owned();
                (
                    <File as std::os::fd::FromRawFd>::from_raw_fd(fd),
                    PathBuf::from(name),
                )
            };
            let port = open(&slave_path, DEFAULT_BAUD).unwrap();
            // SAFETY: tcgetattr fills the zeroed struct for an open descriptor.
            let tio = unsafe {
                let mut tio: libc::termios = std::mem::zeroed();
                assert_eq!(libc::tcgetattr(port.as_raw_fd(), &mut tio), 0);
                tio
            };
            assert_eq!(tio.c_cflag & libc::CSIZE, libc::CS8);
            assert_eq!(tio.c_cflag & libc::PARENB, 0);
            assert_eq!(tio.c_cflag & libc::CSTOPB, 0);
            assert_eq!(tio.c_lflag & libc::ICANON, 0);
            // SAFETY: reads the speed field of an initialised termios.
            assert_eq!(unsafe { libc::cfgetospeed(&tio) }, libc::B115200);
            drop(port);
            assert!(open(&slave_path, 12_345).is_err());

            let mut dev = TcodeDevice::connect(TcodeConfig {
                endpoint: TcodeEndpoint::Serial {
                    path: slave_path,
                    baud: DEFAULT_BAUD,
                },
                axes: vec![Axis::L0],
                ..Default::default()
            })
            .unwrap();
            dev.move_to(Axis::L0, 0.5, 100).unwrap();
            let mut got = Vec::new();
            let mut master = master;
            let mut buf = [0u8; 64];
            while !got.ends_with(b"\n") {
                let n = master.read(&mut buf).unwrap();
                assert!(n > 0);
                got.extend_from_slice(&buf[..n]);
            }
            assert_eq!(got, b"L05000I100\n");
        }

        #[test]
        fn enumerates_serial_ports() {
            let root = std::env::temp_dir().join(format!("fp-haptics-dev-{}", std::process::id()));
            // A stale directory from an earlier run with the same pid would make
            // the symlink below fail.
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("serial/by-id")).unwrap();
            for n in ["ttyACM0", "ttyUSB0", "ttyS0", "null"] {
                std::fs::write(root.join(n), b"").unwrap();
            }
            std::os::unix::fs::symlink(
                root.join("ttyACM0"),
                root.join("serial/by-id/usb-Espressif_OSR2-if00"),
            )
            .unwrap();
            let ports = list_in(&root);
            assert_eq!(ports.len(), 2);
            assert_eq!(ports[0].path, root.join("ttyACM0"));
            assert_eq!(
                ports[0].description.as_deref(),
                Some("usb-Espressif_OSR2-if00")
            );
            assert_eq!(ports[1].path, root.join("ttyUSB0"));
            assert_eq!(ports[1].description, None);
            std::fs::remove_dir_all(&root).ok();
            // The real /dev listing must not fail even when empty.
            let _ = list();
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Devices::Communication::{
        COMMTIMEOUTS, DCB, GetCommState, NOPARITY, ONESTOPBIT, PURGE_RXCLEAR, PURGE_TXCLEAR,
        PurgeComm, SetCommState, SetCommTimeouts,
    };
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };

    pub const USUAL_PORT: &str = "COM3";

    /// Whether `path` is a port's name, `COM` and its number.
    pub fn is_port(path: &str) -> bool {
        path.get(..3).is_some_and(|c| c.eq_ignore_ascii_case("COM"))
            && path.len() > 3
            && path[3..].bytes().all(|b| b.is_ascii_digit())
    }

    /// How long a line may take to go into the port's buffer, milliseconds.
    /// Longer means that it is full.
    const WRITE_WITHIN: u32 = 20;
    /// `DCB`'s `fBinary`, and `fDtrControl` and `fRtsControl` set to
    /// enable: boards with their own USB port send nothing on without DTR.
    const BINARY_DTR_RTS: u32 = 1 | 1 << 4 | 1 << 12;

    pub fn open(path: &Path, baud: u32) -> Result<File> {
        let name = path.to_string_lossy();
        if !is_port(&name) {
            return Err(Error::Config(format!("{name:?} is not a COM port")));
        }
        // The prefix reaches COM10 and up, which have no short name.
        let file = File::options()
            .read(true)
            .write(true)
            .open(format!(r"\\.\{name}"))?;
        let port = file.as_raw_handle() as HANDLE;
        let timeouts = COMMTIMEOUTS {
            ReadIntervalTimeout: u32::MAX,
            ReadTotalTimeoutMultiplier: 0,
            ReadTotalTimeoutConstant: 0,
            WriteTotalTimeoutMultiplier: 0,
            WriteTotalTimeoutConstant: WRITE_WITHIN,
        };
        // SAFETY: `port` is open while `file` is, and the structs are plain
        // data that outlive the calls.
        unsafe {
            let mut state: DCB = std::mem::zeroed();
            state.DCBlength = size_of::<DCB>() as u32;
            if GetCommState(port, &mut state) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            state.BaudRate = baud;
            state.ByteSize = 8;
            state.Parity = NOPARITY;
            state.StopBits = ONESTOPBIT;
            state._bitfield = BINARY_DTR_RTS;
            if SetCommState(port, &state) == 0 || SetCommTimeouts(port, &timeouts) == 0 {
                return Err(io::Error::last_os_error().into());
            }
            PurgeComm(port, PURGE_RXCLEAR | PURGE_TXCLEAR);
        }
        Ok(file)
    }

    /// The registry's list of the ports plugged in now.
    const PORTS: &str = "HARDWARE\\DEVICEMAP\\SERIALCOMM\0";

    pub fn list() -> Vec<SerialPortInfo> {
        let key_name: Vec<u16> = PORTS.encode_utf16().collect();
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and a place for the key.
        let opened =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key_name.as_ptr(), 0, KEY_READ, &mut key) };
        if opened != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut ports = Vec::new();
        for index in 0.. {
            let mut device = [0u16; 256];
            let mut device_len = device.len() as u32;
            let mut port = [0u16; 64];
            let mut port_bytes = size_of_val(&port) as u32;
            let mut kind = 0;
            // SAFETY: an open key and buffers with their lengths.
            let read = unsafe {
                RegEnumValueW(
                    key,
                    index,
                    device.as_mut_ptr(),
                    &mut device_len,
                    std::ptr::null(),
                    &mut kind,
                    port.as_mut_ptr().cast(),
                    &mut port_bytes,
                )
            };
            if read != ERROR_SUCCESS {
                break;
            }
            let port = String::from_utf16_lossy(&port[..port_bytes as usize / 2]);
            if kind == REG_SZ {
                ports.push(SerialPortInfo {
                    path: port.trim_end_matches('\0').into(),
                    // `\Device\USBSER000`: which driver it is on.
                    description: String::from_utf16_lossy(&device[..device_len as usize])
                        .rsplit('\\')
                        .next()
                        .map(str::to_string),
                });
            }
        }
        // SAFETY: opened above, closed once.
        unsafe { RegCloseKey(key) };
        ports.sort_by_key(|p| {
            let name = p.path.to_string_lossy();
            (name.len(), name.into_owned())
        });
        ports
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn port_names_are_told_from_paths() {
            assert!(is_port("COM3") && is_port("com12"));
            for other in ["COM", "COMX", "/dev/ttyACM0", r"C:\x", "é", ""] {
                assert!(!is_port(other), "{other}");
            }
            assert!(open(Path::new("COM255"), 115_200).is_err());
            let _ = list();
        }
    }
}
