//! The app's window on the PC's own screen. It says what the app is doing,
//! closes it, and has the keyboard and mouse while it is in front: a PC's
//! are for its other programs the rest of the time.
//!
//! The window has a thread of its own, as the system wants its messages
//! answered while a frame waits for the headset. What each system does its
//! own way is in `win/window.rs` and `linux/window.rs`.

use super::launcher;
use crate::input::evdev::KmEvent;
#[cfg(target_os = "linux")]
use crate::platform::linux::window as system;
#[cfg(windows)]
use crate::platform::win::window as system;
use fp_core::sync::lock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

pub use system::{redraw, show_other, tell};

/// The window's inside, in points.
pub const SIZE: (i32, i32) = (480, 220);
/// Between its text and its sides.
pub const MARGIN: i32 = 28;
/// Between its two texts.
pub const GAP: i32 = 10;
/// How large they are.
pub const TEXT_SIZE: (i32, i32) = (24, 16);

/// Red, green and blue.
pub const BACKGROUND: [u8; 3] = [0x0d, 0x10, 0x15];
pub const TEXT: [u8; 3] = [0xec, 0xf0, 0xf4];
pub const TEXT_2: [u8; 3] = [0x96, 0xa0, 0xae];

/// What the app is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    /// SteamVR is being started.
    Starting,
    /// It is running without a headset.
    Waiting,
    Running,
}

/// What the window and the app tell each other.
struct Window {
    doing: Mutex<Doing>,
    /// Keys and mouse since the last [`take`].
    events: Mutex<Vec<KmEvent>>,
    front: AtomicBool,
    /// The app wants the keyboard and mouse: the viewer is in it.
    wanted: AtomicBool,
    closed: AtomicBool,
}

static WINDOW: Window = Window {
    doing: Mutex::new(Doing::Starting),
    events: Mutex::new(Vec::new()),
    front: AtomicBool::new(false),
    wanted: AtomicBool::new(false),
    closed: AtomicBool::new(false),
};

/// Opens the window, once. `false` when there is none.
pub fn open() -> bool {
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::Builder::new().name("window".into());
    let started = thread.spawn(move || {
        system::run(|there| {
            let _ = tx.send(there);
        });
        set_front(false);
    });
    started.is_ok() && rx.recv().unwrap_or(false)
}

/// Says what the app is doing.
pub fn show(doing: Doing) {
    if std::mem::replace(&mut *lock(&WINDOW.doing), doing) != doing {
        log::info!("window: {doing:?}");
        redraw();
    }
}

/// Whether the viewer closed the window, which is to close the app.
pub fn closed() -> bool {
    WINDOW.closed.load(Ordering::Acquire)
}

/// Takes the window away once the app has finished.
pub fn close() {
    system::hide();
}

/// Whether the window has the keyboard and mouse, and what they did since
/// the last call. `wanted`: the viewer is in the app, not in SteamVR's menu
/// or out of the headset.
pub fn take(wanted: bool) -> (bool, Vec<KmEvent>) {
    if WINDOW.wanted.swap(wanted, Ordering::AcqRel) != wanted {
        system::look();
    }
    let events = std::mem::take(&mut *lock(&WINDOW.events));
    let on = wanted && WINDOW.front.load(Ordering::Acquire);
    (on, if on { events } else { Vec::new() })
}

/// For the window: its title and the text under it.
pub fn text() -> (&'static str, &'static str) {
    if launcher::shown(|_| ()).is_some() {
        return (tr!("window-chip"), tr!("window-chip-desc"));
    }
    match *lock(&WINDOW.doing) {
        Doing::Starting => (tr!("window-starting"), tr!("window-starting-desc")),
        Doing::Waiting => (tr!("window-waiting"), tr!("window-waiting-desc")),
        Doing::Running => (tr!("window-running"), tr!("window-running-desc")),
    }
}

/// For the window: it has come to the front, or left it.
pub fn set_front(front: bool) {
    WINDOW.front.store(front, Ordering::Release);
}

/// For the window: the viewer has closed it, or it is open again.
pub fn set_closed(closed: bool) {
    WINDOW.closed.store(closed, Ordering::Release);
}

/// For the window: whether to keep the mouse in it, unseen. The viewer
/// can't see where it is and would click on whatever is there.
pub fn holds_mouse() -> bool {
    WINDOW.wanted.load(Ordering::Acquire) && WINDOW.front.load(Ordering::Acquire)
}

/// For the window: what the keyboard or mouse did.
pub fn push(event: KmEvent) {
    // Nobody has taken any for a while: the app is busy or not in view.
    const FULL: usize = 1000;
    let mut events = lock(&WINDOW.events);
    if events.len() < FULL {
        events.push(event);
    }
}
