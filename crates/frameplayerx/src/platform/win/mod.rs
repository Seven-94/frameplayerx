//! What Windows does its own way: the app's window, its keyboard, mouse and
//! gamepads, its fonts and registry, and what it says about the PC.

pub mod chips;
pub mod fonts;
pub mod pads;
pub mod registry;
pub mod system;
pub mod window;

/// Text for Windows, ending in a NUL.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
