//! Copying and pasting in text fields, through Windows's clipboard.
//!
//! Another app may hold the clipboard, or take a moment to hand over what
//! was copied in it, so each use has a thread of its own.

use crossbeam_channel::{Receiver, Sender, unbounded};
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

/// How often the clipboard is tried while another app holds it, and how
/// long apart.
const TRIES: u32 = 25;
const BETWEEN: Duration = Duration::from_millis(20);
/// A paste stops after this many characters: the fields hold addresses and
/// passwords, and laying out a whole copied page would hold up the picture.
const LONGEST: usize = 10_000;

pub struct Clipboard {
    answers: Sender<Option<String>>,
    pasted: Receiver<Option<String>>,
    /// What tests copy, which leave the clipboard of whoever runs them alone.
    #[cfg(test)]
    copied: Option<String>,
}

impl Default for Clipboard {
    fn default() -> Clipboard {
        let (answers, pasted) = unbounded();
        Clipboard {
            answers,
            pasted,
            #[cfg(test)]
            copied: None,
        }
    }
}

impl Clipboard {
    #[cfg(not(test))]
    pub fn copy(&mut self, text: String) {
        in_background(move || {
            if write(&text).is_none() {
                log::warn!("clipboard: the text couldn't be copied");
            }
        });
    }

    #[cfg(test)]
    pub fn copy(&mut self, text: String) {
        self.copied = Some(text);
    }

    /// Asks for the text copied last, which comes from [`Self::pasted`].
    #[cfg(not(test))]
    pub fn paste(&mut self) {
        let answers = self.answers.clone();
        in_background(move || {
            let _ = answers.send(read());
        });
    }

    #[cfg(test)]
    pub fn paste(&mut self) {
        let _ = self.answers.send(self.copied.clone());
    }

    /// The text a paste has brought, or `Some(None)` when there was none.
    pub fn pasted(&self) -> Option<Option<String>> {
        self.pasted.try_recv().ok()
    }
}

#[cfg(not(test))]
fn in_background(job: impl FnOnce() + Send + 'static) {
    let started = std::thread::Builder::new()
        .name("fp-clipboard".into())
        .spawn(job);
    if let Err(e) = started {
        log::warn!("clipboard: {e}");
    }
}

/// The clipboard, open until dropped.
struct Open;

impl Open {
    fn now() -> Option<Open> {
        for _ in 0..TRIES {
            // SAFETY: no window has to own it; closed on drop.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Some(Open);
            }
            std::thread::sleep(BETWEEN);
        }
        None
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: this thread opened it.
        unsafe { CloseClipboard() };
    }
}

fn read() -> Option<String> {
    let _open = Open::now()?;
    // SAFETY: the clipboard is open, so its memory stays, and it holds
    // `GlobalSize` bytes of UTF-16.
    let text = unsafe {
        let memory: HGLOBAL = GetClipboardData(u32::from(CF_UNICODETEXT));
        if memory.is_null() {
            return None;
        }
        let units = GlobalLock(memory).cast::<u16>();
        if units.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(units, GlobalSize(memory) / 2);
        let end = all.iter().position(|&u| u == 0).unwrap_or(all.len());
        let text = String::from_utf16_lossy(&all[..end]);
        GlobalUnlock(memory);
        text
    };
    let text: String = text.chars().take(LONGEST).collect();
    (!text.is_empty()).then_some(text)
}

fn write(text: &str) -> Option<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let _open = Open::now()?;
    // SAFETY: the clipboard is open. The memory is filled within its size,
    // and is the clipboard's once `SetClipboardData` takes it, else freed.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(units.as_slice()));
        if memory.is_null() {
            return None;
        }
        let to = GlobalLock(memory).cast::<u16>();
        if to.is_null() {
            GlobalFree(memory);
            return None;
        }
        to.copy_from_nonoverlapping(units.as_ptr(), units.len());
        GlobalUnlock(memory);
        EmptyClipboard();
        if SetClipboardData(u32::from(CF_UNICODETEXT), memory as HANDLE).is_null() {
            GlobalFree(memory);
            return None;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "replaces what was copied"]
    fn text_comes_back_as_it_was_copied() {
        for text in ["https://nas:8443/dav/", "Zażółć 映画 🎬"] {
            write(text).unwrap();
            assert_eq!(read().as_deref(), Some(text));
        }
    }
}
