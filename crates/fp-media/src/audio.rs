//! Audio: resampling, ambisonic and surround rendering, the viewer's sound settings, time-stretch and device output.

pub mod ambisonic;
pub mod ears;
pub mod limiter;
pub mod mix;
pub mod output;
pub mod resample;
pub mod stretch;
pub mod surround;
pub(crate) mod timing;
#[cfg(windows)]
mod wasapi;

/// Output sample rate for every device.
pub const RATE: u32 = 48_000;
