//! TCode v0.3 devices (OSR2, SR6 and other open-source strokers) over a USB
//! serial port, TCP or UDP.
//!
//! A command line holds one or more axis commands separated by spaces and
//! ends with `\n`: the channel (`L0`), a magnitude whose digits are the
//! fractional part of the position (`9999` = 0.9999), and optionally `I`
//! followed by the time in milliseconds to get there, e.g.
//! `L09999I250 R05000I250\n`. `DSTOP\n` stops all motion.
//!
//! Serial ports are configured 115200 8N1 raw and written
//! non-blocking: if the port's buffer is full the line is dropped rather
//! than stalling the engine. Network transports reconnect at most once a
//! second after a failure.

use crate::axis::Axis;
use crate::device::{AxisMove, Device};
use crate::error::{Error, Result};
use crate::serial::{self, open_serial};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const TCODE_STOP: &str = "DSTOP\n";

pub const DEFAULT_BAUD: u32 = 115_200;

/// Formats a position as a 4-digit TCode magnitude (`0.5` → `"5000"`,
/// `1.0` → `"9999"`).
pub fn tcode_magnitude(pos: f32) -> String {
    let p = if pos.is_finite() {
        pos.clamp(0.0, 1.0)
    } else {
        0.5
    };
    format!("{:04}", (p * 9999.0).round() as u32)
}

/// Formats moves as one TCode line, e.g. `"L09999I250 R05000I250\n"`. A
/// zero duration omits the interval (move at the device's default speed).
pub fn format_tcode(moves: &[AxisMove]) -> String {
    let mut line = String::with_capacity(moves.len() * 12 + 1);
    for (i, m) in moves.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        line.push_str(m.axis.tcode());
        line.push_str(&tcode_magnitude(m.pos));
        if m.duration_ms > 0 {
            line.push('I');
            line.push_str(&m.duration_ms.to_string());
        }
    }
    line.push('\n');
    line
}

/// Where a TCode device is reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TcodeEndpoint {
    /// A serial device such as `/dev/ttyACM0`, or `COM3` on Windows.
    Serial {
        path: PathBuf,
        /// Baud rate (115200 for every common firmware).
        baud: u32,
    },
    /// TCP `host:port`.
    Tcp {
        /// `host:port`.
        addr: String,
    },
    /// UDP `host:port` (one datagram per command line).
    Udp {
        /// `host:port`.
        addr: String,
    },
}

impl TcodeEndpoint {
    /// Parses `tcp://host:port`, `udp://host:port`, or a serial device path
    /// (optionally `serial://` prefixed; 115200 baud).
    pub fn parse(s: &str) -> Result<TcodeEndpoint> {
        let s = s.trim();
        if let Some(addr) = s.strip_prefix("tcp://") {
            Ok(TcodeEndpoint::Tcp {
                addr: addr.trim_end_matches('/').to_owned(),
            })
        } else if let Some(addr) = s.strip_prefix("udp://") {
            Ok(TcodeEndpoint::Udp {
                addr: addr.trim_end_matches('/').to_owned(),
            })
        } else {
            let path = s.strip_prefix("serial://").unwrap_or(s);
            if serial::is_port(path) {
                Ok(TcodeEndpoint::Serial {
                    path: PathBuf::from(path),
                    baud: DEFAULT_BAUD,
                })
            } else {
                Err(Error::Config(format!(
                    "TCode endpoint {s:?} is not tcp://host:port, udp://host:port or {}",
                    if cfg!(windows) {
                        "a COM port"
                    } else {
                        "a /dev path"
                    }
                )))
            }
        }
    }

    /// A short description (`/dev/ttyACM0`, `tcp://10.0.0.5:8000`).
    pub fn describe(&self) -> String {
        match self {
            TcodeEndpoint::Serial { path, .. } => path.display().to_string(),
            TcodeEndpoint::Tcp { addr } => format!("tcp://{addr}"),
            TcodeEndpoint::Udp { addr } => format!("udp://{addr}"),
        }
    }
}

/// Configuration of a [`TcodeDevice`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TcodeConfig {
    pub endpoint: TcodeEndpoint,
    /// Axes the device has. TCode cannot report them, so the user picks:
    /// OSR2 is L0 R0 R1 R2, SR6 adds L1 L2.
    pub axes: Vec<Axis>,
    /// Minimum time between command lines, milliseconds.
    pub min_interval_ms: u32,
    /// Display name; defaults to `TCode (<endpoint>)`.
    pub name: Option<String>,
}

impl Default for TcodeConfig {
    fn default() -> Self {
        TcodeConfig {
            endpoint: TcodeEndpoint::Serial {
                path: PathBuf::from(serial::USUAL_PORT),
                baud: DEFAULT_BAUD,
            },
            axes: vec![Axis::L0, Axis::L1, Axis::L2, Axis::R0, Axis::R1, Axis::R2],
            min_interval_ms: 10,
            name: None,
        }
    }
}

enum Conn {
    Serial(File),
    Tcp(TcpStream),
    Udp(UdpSocket),
}

impl Conn {
    fn open(endpoint: &TcodeEndpoint) -> Result<Conn> {
        match endpoint {
            TcodeEndpoint::Serial { path, baud } => Ok(Conn::Serial(open_serial(path, *baud)?)),
            TcodeEndpoint::Tcp { addr } => {
                let sa = resolve(addr)?;
                let s = TcpStream::connect_timeout(&sa, Duration::from_millis(1500))?;
                s.set_nodelay(true)?;
                s.set_write_timeout(Some(Duration::from_millis(200)))?;
                Ok(Conn::Tcp(s))
            }
            TcodeEndpoint::Udp { addr } => {
                let sa = resolve(addr)?;
                let bind: SocketAddr = if sa.is_ipv4() {
                    SocketAddr::from(([0, 0, 0, 0], 0))
                } else {
                    SocketAddr::from(([0u16; 8], 0))
                };
                let s = UdpSocket::bind(bind)?;
                s.connect(sa)?;
                Ok(Conn::Udp(s))
            }
        }
    }

    fn send(&mut self, line: &[u8]) -> io::Result<()> {
        match self {
            Conn::Serial(f) => match f.write_all(line) {
                // Buffer full: drop the line rather than block the engine.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    Ok(())
                }
                other => other,
            },
            Conn::Tcp(s) => s.write_all(line),
            Conn::Udp(s) => s.send(line).map(|_| ()),
        }
    }
}

fn resolve(addr: &str) -> Result<SocketAddr> {
    addr.to_socket_addrs()
        .map_err(|e| Error::Config(format!("cannot resolve {addr:?}: {e}")))?
        .next()
        .ok_or_else(|| Error::Config(format!("{addr:?} resolves to no address")))
}

/// A TCode device on a serial port or network socket.
pub struct TcodeDevice {
    config: TcodeConfig,
    name: String,
    conn: Option<Conn>,
    last_attempt: Instant,
}

impl TcodeDevice {
    /// Opens the endpoint. Fails if it cannot be opened now; later failures
    /// mark the device disconnected and it reconnects on its own.
    pub fn connect(config: TcodeConfig) -> Result<TcodeDevice> {
        let conn = Conn::open(&config.endpoint)?;
        let name = config
            .name
            .clone()
            .unwrap_or_else(|| format!("TCode ({})", config.endpoint.describe()));
        Ok(TcodeDevice {
            config,
            name,
            conn: Some(conn),
            last_attempt: Instant::now(),
        })
    }

    /// The configuration the device was opened with.
    pub fn config(&self) -> &TcodeConfig {
        &self.config
    }

    /// Sends a raw command line (a trailing `\n` is added when missing).
    pub fn send_line(&mut self, line: &str) -> Result<()> {
        if self.conn.is_none() && self.last_attempt.elapsed() >= Duration::from_secs(1) {
            self.last_attempt = Instant::now();
            self.conn = Conn::open(&self.config.endpoint).ok();
        }
        let Some(conn) = self.conn.as_mut() else {
            return Err(Error::NotConnected(self.config.endpoint.describe()));
        };
        let mut bytes = line.as_bytes().to_vec();
        if !line.ends_with('\n') {
            bytes.push(b'\n');
        }
        conn.send(&bytes).map_err(|e| {
            self.conn = None;
            self.last_attempt = Instant::now();
            Error::Io(e)
        })
    }
}

impl Device for TcodeDevice {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn axes(&self) -> Vec<Axis> {
        self.config.axes.clone()
    }

    fn move_to(&mut self, axis: Axis, pos: f32, duration_ms: u32) -> Result<()> {
        self.move_axes(&[AxisMove {
            axis,
            pos,
            duration_ms,
        }])
    }

    fn move_axes(&mut self, moves: &[AxisMove]) -> Result<()> {
        if moves.is_empty() {
            return Ok(());
        }
        let line = format_tcode(moves);
        self.send_line(&line)
    }

    fn stop(&mut self) -> Result<()> {
        self.send_line(TCODE_STOP)
    }

    fn is_connected(&self) -> bool {
        self.conn.is_some()
    }

    fn min_interval_ms(&self) -> u32 {
        self.config.min_interval_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    fn m(axis: Axis, pos: f32, duration_ms: u32) -> AxisMove {
        AxisMove {
            axis,
            pos,
            duration_ms,
        }
    }

    #[test]
    fn formats_commands() {
        assert_eq!(tcode_magnitude(1.0), "9999");
        assert_eq!(tcode_magnitude(0.0), "0000");
        assert_eq!(tcode_magnitude(0.5), "5000");
        assert_eq!(tcode_magnitude(0.0123), "0123");
        assert_eq!(tcode_magnitude(7.0), "9999");
        assert_eq!(tcode_magnitude(f32::NAN), "5000");
        assert_eq!(format_tcode(&[m(Axis::L0, 1.0, 250)]), "L09999I250\n");
        assert_eq!(
            format_tcode(&[
                m(Axis::L0, 0.25, 100),
                m(Axis::R1, 0.5, 100),
                m(Axis::V0, 0.0, 0)
            ]),
            "L02500I100 R15000I100 V00000\n"
        );
    }

    #[test]
    fn parses_endpoints() {
        assert_eq!(
            TcodeEndpoint::parse("tcp://10.0.0.5:8000").unwrap(),
            TcodeEndpoint::Tcp {
                addr: "10.0.0.5:8000".into()
            }
        );
        assert_eq!(
            TcodeEndpoint::parse("udp://osr.local:8000/").unwrap(),
            TcodeEndpoint::Udp {
                addr: "osr.local:8000".into()
            }
        );
        assert_eq!(
            TcodeEndpoint::parse(serial::USUAL_PORT).unwrap(),
            TcodeEndpoint::Serial {
                path: serial::USUAL_PORT.into(),
                baud: DEFAULT_BAUD
            }
        );
        assert_eq!(TcodeEndpoint::parse("COM3").is_ok(), cfg!(windows));
        let cfg = TcodeConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<TcodeConfig>(&json).unwrap(), cfg);
    }

    #[test]
    fn tcp_transport_sends_lines() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let reader = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut lines = Vec::new();
            for line in BufReader::new(s).lines().take(2) {
                lines.push(line.unwrap());
            }
            lines
        });
        let mut dev = TcodeDevice::connect(TcodeConfig {
            endpoint: TcodeEndpoint::parse(&format!("tcp://{addr}")).unwrap(),
            axes: vec![Axis::L0, Axis::R0],
            ..Default::default()
        })
        .unwrap();
        assert!(dev.is_connected());
        assert_eq!(dev.name(), format!("TCode (tcp://{addr})"));
        dev.move_axes(&[m(Axis::L0, 1.0, 250), m(Axis::R0, 0.5, 250)])
            .unwrap();
        dev.stop().unwrap();
        assert_eq!(
            reader.join().unwrap(),
            vec!["L09999I250 R05000I250", "DSTOP"]
        );
    }

    #[test]
    fn udp_transport_sends_datagrams() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let addr = sock.local_addr().unwrap();
        let mut dev = TcodeDevice::connect(TcodeConfig {
            endpoint: TcodeEndpoint::Udp {
                addr: addr.to_string(),
            },
            name: Some("SR6".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(dev.name(), "SR6");
        dev.move_to(Axis::L1, 0.0, 40).unwrap();
        let mut buf = [0u8; 64];
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"L10000I40\n");
        dev.stop().unwrap();
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"DSTOP\n");
    }

    #[test]
    fn tcp_disconnect_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut dev = TcodeDevice::connect(TcodeConfig {
            endpoint: TcodeEndpoint::Tcp {
                addr: addr.to_string(),
            },
            ..Default::default()
        })
        .unwrap();
        let (s, _) = listener.accept().unwrap();
        drop(s);
        drop(listener);
        // The peer is gone: writes fail within a few attempts (the first may
        // still be buffered by the kernel).
        let mut failed = false;
        for _ in 0..50 {
            if dev.stop().is_err() {
                failed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(failed);
        assert!(!dev.is_connected());
        assert!(matches!(dev.stop(), Err(Error::NotConnected(_))));
    }
}
