//! Typing Chinese and Japanese on the on-screen keyboard: its keys go to one
//! of the input methods SteamOS comes with for Steam's own keyboard, which
//! answers with the characters they may stand for.
//!
//! IBus runs those methods. The session's IBus has one method going for
//! every program, Steam's keyboard included, so this starts one of its own,
//! with its own bus and settings, for as long as it is typed on.

// What only Linux has is still built and tested on Windows.
#![cfg_attr(windows, allow(dead_code))]

#[cfg(target_os = "linux")]
mod ibus;

use crossbeam_channel::{Receiver, Sender, unbounded};
use egui::Key;
#[cfg(target_os = "linux")]
use ibus::run;
use std::path::Path;
use std::sync::OnceLock;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A way of typing characters a key each can't cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Simplified Chinese by its sounds in Latin letters.
    Pinyin,
    /// Traditional Chinese by its sounds in Zhuyin (Bopomofo).
    Zhuyin,
    /// Japanese by its sounds in Latin letters.
    Japanese,
}

impl Method {
    /// IBus's name for it.
    fn engine(self) -> &'static str {
        match self {
            Method::Pinyin => "pinyin",
            Method::Zhuyin => "bopomofo",
            Method::Japanese => "anthy",
        }
    }

    /// How many characters are offered at a time: Japanese ones are whole
    /// words, all about as long.
    fn page(self) -> u32 {
        match self {
            Method::Pinyin | Method::Zhuyin => 8,
            Method::Japanese => 5,
        }
    }

    /// Whether this system has it.
    pub fn available(self) -> bool {
        static CHINESE: OnceLock<bool> = OnceLock::new();
        static JAPANESE: OnceLock<bool> = OnceLock::new();
        let (known, component) = match self {
            Method::Pinyin | Method::Zhuyin => (&CHINESE, "pinyin.xml"),
            Method::Japanese => (&JAPANESE, "anthy.xml"),
        };
        *known.get_or_init(|| {
            Path::new("/usr/share/ibus/component")
                .join(component)
                .exists()
                && ["dbus-daemon", "ibus-daemon"]
                    .iter()
                    .all(|program| Path::new("/usr/bin").join(program).exists())
        })
    }
}

/// Something typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// One of the method's keys, by the US keyboard's.
    Letter(char),
    /// Space, Enter, Backspace, an arrow or a page key.
    Key(Key),
    /// Typed as it is, once what is being composed is.
    Text(String),
    /// One of [`Composing::choices`].
    Pick(usize),
    /// The next choices, or the ones before.
    Page { next: bool },
    /// Types what is being composed.
    Finish,
    /// Takes back what is being composed, or the last step of it.
    Cancel,
}

/// What comes of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Output {
    Text(String),
    /// A key the method had no use for.
    Key(Key),
    Composing(Composing),
    /// The method can't be used, and why.
    Failed(String),
}

/// What has been typed towards the next characters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composing {
    /// The sounds typed so far.
    pub typed: String,
    /// What they may stand for, a page of it.
    pub choices: Vec<String>,
    /// The choice typed next if none is picked.
    pub chosen: usize,
    pub earlier: bool,
    pub more: bool,
}

/// An input method at work on its own thread, so a key never holds up a
/// frame.
pub struct Ime {
    pub method: Method,
    inputs: Sender<(u64, Input)>,
    outputs: Receiver<(u64, Output)>,
    /// Counts the fields typed in: what was typed in an earlier one is
    /// dropped.
    field: u64,
}

impl Ime {
    pub fn start(method: Method) -> Ime {
        let (inputs, rx) = unbounded();
        let (tx, outputs) = unbounded();
        let started = std::thread::Builder::new()
            .name("fp-ime".into())
            .spawn(move || {
                loop {
                    match run(method, &rx, &tx) {
                        // A key came while it was ending.
                        Ok(Ended::Unused) if !rx.is_empty() => {}
                        Ok(_) => break,
                        Err(e) => {
                            let _ = tx.send((EVERY, Output::Failed(e.to_string())));
                            break;
                        }
                    }
                }
            });
        if let Err(e) = started {
            log::warn!("starting the {method:?} input method: {e}");
        }
        Ime {
            method,
            inputs,
            outputs,
            field: 0,
        }
    }

    /// Types `input`; false once the method has ended.
    pub fn send(&self, input: Input) -> bool {
        self.inputs.send((self.field, input)).is_ok()
    }

    /// Drops what is being composed: another field is typed in.
    pub fn forget(&mut self) {
        self.field += 1;
    }

    /// What has come since the last call.
    pub fn poll(&self) -> Vec<Output> {
        self.outputs
            .try_iter()
            .filter(|(field, _)| *field == self.field || *field == EVERY)
            .map(|(_, output)| output)
            .collect()
    }
}

/// In place of a field: what concerns them all.
const EVERY: u64 = u64::MAX;

/// Why [`run`] returned.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Ended {
    /// [`Ime`] was dropped.
    Dropped,
    /// Nothing was typed for a while.
    Unused,
}

/// Only SteamOS has the input methods ([`Method::available`]).
#[cfg(not(target_os = "linux"))]
fn run(
    _method: Method,
    _inputs: &Receiver<(u64, Input)>,
    _outputs: &Sender<(u64, Output)>,
) -> Result<Ended> {
    Err("no input methods on this system".into())
}
