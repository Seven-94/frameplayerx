//! What a Linux PC does its own way: the app's window, and which programs
//! run. The rest it does as the headset, which runs Linux too.

pub mod chips;
pub mod pads;
pub mod window;

use crate::input::evdev::{DeviceStatus, Devices, KmEvent};
use crate::platform::pc::input::Reader;

/// The keyboard, mouse and gamepads: the window's on a PC, and all there are
/// where a build for a PC stands in for the headset's.
pub enum EvdevReader {
    Window(Reader),
    Devices(Devices),
}

impl EvdevReader {
    pub fn new() -> Self {
        if fp_core::on_a_pc() {
            Self::Window(Reader::new())
        } else {
            Self::Devices(Devices::new())
        }
    }

    pub fn status(&self) -> DeviceStatus {
        match self {
            Self::Window(r) => r.status(),
            Self::Devices(d) => d.status(),
        }
    }

    pub fn poll(&mut self, focused: bool) -> Vec<KmEvent> {
        match self {
            Self::Window(r) => r.poll(focused),
            Self::Devices(d) => d.poll(focused),
        }
    }
}

/// Whether a program of this name is running.
pub fn is_running(program: &str) -> bool {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|p| p.file_name().as_encoded_bytes()[0].is_ascii_digit())
        .any(|p| {
            let read = |file| std::fs::read(p.path().join(file)).unwrap_or_default();
            // A program can give itself another name, which is also cut to
            // 15 letters; what it was started as stays, until it has ended.
            let started_as = read("cmdline");
            let path = started_as.split(|&b| b == 0).next().unwrap_or_default();
            let file = path.rsplit(|&b| b == b'/').next();
            !path.is_empty()
                && (file == Some(program.as_bytes())
                    || read("comm").trim_ascii_end() == program.as_bytes())
        })
}

#[cfg(test)]
mod tests {
    #[test]
    fn running_programs_are_found_by_name() {
        let me = std::fs::read_to_string("/proc/self/comm").unwrap();
        assert!(super::is_running(me.trim_end()));
        // The whole of it is longer than the system's name for it.
        let me = std::env::args().next().unwrap();
        assert!(super::is_running(me.rsplit('/').next().unwrap()));
        assert!(!super::is_running("no such program"));
    }
}
