//! Streams the tests of several files share.

use super::bitstream::Codec;
use super::buffers::{CaptureCount, CaptureNeeds, lendable};

/// How many of `buffers` [`lendable`] lets out at once.
pub(super) fn lent_at_most(buffers: u32, keep: u32) -> u32 {
    (0..=buffers as usize)
        .take_while(|&lent| lendable(buffers as usize, lent, false, keep))
        .count() as u32
}

/// The 8K 10-bit HEVC stream that froze on the Frame: Main 10 as Q10C,
/// a DPB of 5 with 3 reordered, the driver's minimum 1.
pub(super) fn ten_bit_8k(dpb: Option<crate::nal::Dpb>) -> CaptureNeeds {
    CaptureNeeds {
        codec: Codec::Hevc,
        control: 1,
        dpb,
        references: true,
        size: (8192, 4096),
    }
}

pub(super) const DPB_5: crate::nal::Dpb = crate::nal::Dpb {
    pictures: 5,
    reorder: 3,
};

/// Asking with `needs` and lending `lend`, when the driver gives back
/// `granted` (`None`: as asked).
pub(super) fn counted(needs: CaptureNeeds, lend: u32, granted: Option<u32>) -> CaptureCount {
    let asked = CaptureCount::ask(&needs, lend);
    CaptureCount {
        needs,
        lend,
        asked,
        granted: granted.unwrap_or(asked),
    }
}
