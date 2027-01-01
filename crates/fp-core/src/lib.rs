//! Types shared by every FramePlayerX crate.
//!
//! - [`format`](mod@format): how a video maps onto the sphere or screen ([`Projection`],
//!   [`StereoLayout`]) and detection from file names and metadata.
//! - [`halves`]: 3D told from 2D by comparing a frame's halves.
//! - [`view`]: per-video picture corrections ([`ViewSettings`]).
//! - [`display`]: refresh rate, render resolution and foveated rendering.
//! - [`source`]: the contract between media sources and the player
//!   ([`ByteSource`], [`Entry`]).
//! - [`files`]: writing a file whole or not at all.
//! - [`fingerprint`]: telling a video file from others whatever its name.
//! - [`playback`]: playback status and commands shared with haptics and the
//!   remote-control API.
//! - [`language`]: language tags of subtitle and audio tracks.
//! - [`letters`]: where a letter starts in a list sorted by title.
//! - [`dirs`]: where FramePlayerX keeps config, data and cache.
//! - [`local`]: this system's own files, as locations.
//! - [`sync`]: locking that survives a panicking thread.
//! - [`text`]: names in the order people expect.
//! - [`time`]: Unix time.
//! - [`unread`]: reading what a newer version saved without losing the rest.
//! - [`volume`]: microSD cards and USB drives, known by their filesystem's ID.
//! - [`xml`]: a small, tolerant XML reader.

pub mod dirs;
pub mod disc;
pub mod display;
pub mod files;
pub mod fingerprint;
pub mod format;
pub mod halves;
pub mod language;
pub mod letters;
pub mod local;
pub mod playback;
pub mod shuffle;
pub mod source;
pub mod sync;
pub mod text;
pub mod time;
pub mod unread;
pub mod view;
pub mod volume;
pub mod xml;

/// Whether this is the PC version, streaming to a headset, not the one on
/// the Steam Frame itself. Linux builds for a PC also stand in for the
/// Frame's while it is developed, when `FRAMEPLAYERX_HEADSET` is set.
pub fn on_a_pc() -> bool {
    static PC: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        cfg!(target_arch = "x86_64") && std::env::var_os("FRAMEPLAYERX_HEADSET").is_none()
    });
    *PC
}

pub use format::{DetectedFormat, Projection, StereoLayout, VideoFormat};
pub use playback::{PlaybackStatus, PlayerCommand, SubtitleTrack};
pub use source::{ByteSource, Entry, EntryKind, NetCounters};
pub use view::ViewSettings;
