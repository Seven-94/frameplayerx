//! What the system the player runs on has, and each does its own way:
//! SteamOS on the headset, or Windows or Linux on a PC.

pub mod audio_outputs;
pub mod battery;
#[cfg_attr(windows, path = "win/clipboard.rs")]
pub mod clipboard;
pub mod clock;
#[cfg(target_os = "linux")]
pub mod dbus;
pub mod drives;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod linux;
#[cfg(target_arch = "x86_64")]
pub mod pc;
pub mod running;
pub mod steamvr;
pub mod web_page;
#[cfg(windows)]
pub mod win;
