//! Starting SteamVR and waiting for a headset, on a PC. On the headset both
//! are always there.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use super::linux::{self, chips};
#[cfg(target_arch = "x86_64")]
use super::pc::{launcher, window};
#[cfg(windows)]
use super::win::{self, chips};
#[cfg(target_arch = "x86_64")]
use crate::settings::Settings;
#[cfg(target_arch = "x86_64")]
use std::time::Duration;
use std::time::Instant;

/// Whether SteamVR may be asked for its headset yet.
///
/// Linux's library starts a server of its own when SteamVR isn't running, is
/// refused for want of a headset, and ends that server seconds later. The
/// SteamVR that Steam starts meanwhile uses the same one and ends with it. So
/// it has to have a headset first: only then does its compositor run.
#[cfg(all(target_arch = "x86_64", not(windows)))]
pub fn may_ask_steamvr() -> bool {
    !fp_core::on_a_pc() || linux::is_running("vrcompositor")
}

/// Windows' library looks for a running SteamVR itself, and the headset's is
/// always there.
#[cfg(not(all(target_arch = "x86_64", not(windows))))]
pub fn may_ask_steamvr() -> bool {
    true
}

/// Whether to go on waiting for SteamVR and a headset. `seen`: when SteamVR
/// was last running; `start` starts it the first time.
#[cfg(target_arch = "x86_64")]
pub fn wait_for_headset(seen: &mut Option<Instant>, start: impl FnOnce() -> bool) -> bool {
    /// How long SteamVR may take to start, or start again. On Linux Steam
    /// starts it, and may have to start first.
    const START: Duration = Duration::from_secs(if cfg!(windows) { 60 } else { 120 });
    const AGAIN: Duration = Duration::from_secs(2);
    if !fp_core::on_a_pc() {
        return false;
    }
    #[cfg(windows)]
    let running = win::system::is_running("vrserver.exe");
    #[cfg(not(windows))]
    let running = linux::is_running("vrserver");
    if running {
        window::show(window::Doing::Waiting);
        *seen = Some(Instant::now());
    } else {
        window::show(window::Doing::Starting);
        if seen.is_none() && !start() {
            return false;
        }
        if seen.get_or_insert_with(Instant::now).elapsed() > START {
            log::warn!("SteamVR isn't running");
            return false;
        }
    }
    let from = Instant::now();
    while from.elapsed() < AGAIN && !window::closed() {
        std::thread::sleep(Duration::from_millis(50));
    }
    !window::closed()
}

/// The app runs in the headset itself, which is always there.
#[cfg(not(target_arch = "x86_64"))]
pub fn wait_for_headset(_: &mut Option<Instant>, _: impl FnOnce() -> bool) -> bool {
    false
}

/// Opens the window, and has the viewer pick what to run on where the PC has
/// several graphics chips: those, and the one picked. `None` when they
/// closed it.
#[cfg(target_arch = "x86_64")]
pub fn open_window(settings: &mut Settings) -> Option<(Vec<chips::Chip>, Option<usize>)> {
    let chips = chips::to_pick_from();
    if chips.is_empty() {
        window::open();
        return Some((chips, None));
    }
    let last = settings.graphics_chip.as_ref();
    let last = chips.iter().position(|c| Some(&c.id) == last);
    let names = chips.iter().map(|c| c.name.clone()).collect();
    launcher::show(names, last.unwrap_or(0));
    if !window::open() {
        return Some((chips, last));
    }
    let picked = launcher::wait(window::closed)?;
    window::redraw();
    settings.graphics_chip = Some(chips[picked].id.clone());
    if let Err(e) = settings.save(&Settings::headset_path()) {
        log::warn!("saving settings: {e}");
    }
    Some((chips, Some(picked)))
}

/// Starts SteamVR on a PC, on the graphics chip picked if there was one to
/// pick.
#[cfg(target_arch = "x86_64")]
pub fn start_steamvr(chips: &[chips::Chip], picked: Option<usize>) -> bool {
    match picked {
        #[cfg(windows)]
        Some(n) => chips::start_steamvr(&chips[n]),
        #[cfg(not(windows))]
        Some(n) => chips::start_steamvr(&chips[n], chips, || !window::closed()),
        None => fp_xr::start_steamvr(),
    }
}
