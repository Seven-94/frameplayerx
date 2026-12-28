//! What the hardware decoder may do, and the sessions held on it.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(crate) static HW_SESSIONS: AtomicUsize = AtomicUsize::new(0);

/// Hardware decoder sessions this process holds (native V4L2 decoders and
/// FFmpeg hardware decoders). The driver admits only a few at a time, Steam
/// holding some, so one a closed video never gave back leaves later videos
/// in software ("Hardware decoder busy").
pub fn hardware_sessions() -> usize {
    HW_SESSIONS.load(Ordering::Relaxed)
}

static HEVC_10BIT_HARDWARE: AtomicBool = AtomicBool::new(false);

/// Lets 10-bit HEVC and AV1 decode in hardware. The Frame's decoder writes
/// those pictures only as [`PixelLayout::Q10c`](crate::PixelLayout::Q10c), so
/// this stays off unless the renderer can show them.
pub fn set_hevc_10bit_hardware(on: bool) {
    HEVC_10BIT_HARDWARE.store(on, Ordering::Relaxed);
}

/// Whether 10-bit HEVC and AV1 decode in hardware (see
/// [`set_hevc_10bit_hardware`]).
pub fn hevc_10bit_hardware() -> bool {
    HEVC_10BIT_HARDWARE.load(Ordering::Relaxed)
}

/// Whether the hardware decoder takes AV1: the driver SteamOS 0.5.10 brought
/// lists it, the one before doesn't. Asked of the device the first time.
#[cfg(target_arch = "aarch64")]
pub fn av1_hardware() -> bool {
    static LISTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LISTED.get_or_init(|| crate::v4l2::has_decoder(crate::v4l2::Codec::Av1))
}

#[cfg(target_arch = "x86_64")]
pub fn av1_hardware() -> bool {
    crate::gpu::has_av1()
}

/// Whether this system has hardware decoders for the codec FFmpeg calls
/// `name` though the Frame has none: Direct3D's on a Windows PC, for VP9,
/// MPEG-2 and VC-1, in 8 bits or, with `ten_bit`, in 10.
pub fn pc_hardware(name: &str, ten_bit: bool) -> bool {
    #[cfg(target_arch = "x86_64")]
    return crate::gpu::takes_besides(name, ten_bit);
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (name, ten_bit);
        false
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) use crate::gpu::SHARED_QUEUE;
#[cfg(target_arch = "aarch64")]
pub(crate) use crate::v4l2::SHARED_QUEUE;

static SHARED_FRAMES: AtomicBool = AtomicBool::new(false);

/// Lets the player's hardware decoder hand its pictures over in its own
/// buffers ([`VideoFrame::shared`](crate::VideoFrame::shared)) instead of
/// copies. The renderer turns this on when it can import them, and off if
/// an import fails, after which pictures are copied again.
/// `FRAMEPLAYERX_ZERO_COPY=0` keeps it off.
pub fn set_shared_frames(on: bool) {
    let allowed = std::env::var("FRAMEPLAYERX_ZERO_COPY").map_or(true, |v| v.trim() != "0");
    SHARED_FRAMES.store(on && allowed, Ordering::Relaxed);
}

/// Whether hardware-decoded pictures are shared (see [`set_shared_frames`]).
pub fn shared_frames() -> bool {
    SHARED_FRAMES.load(Ordering::Relaxed)
}
