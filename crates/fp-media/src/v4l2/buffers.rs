//! How many CAPTURE buffers the decoder asks for, keeps and lends.

use super::bitstream::Codec;

/// Bitstream (OUTPUT) buffers to request.
pub(crate) const OUTPUT_BUFFERS: u32 = 6;
/// Decoded-picture (CAPTURE) buffers to request at least, whatever the
/// decoder keeps and lends: the 8 that 8-bit video was measured to play on
/// without running short, lending up to 7 of them.
pub(crate) const CAPTURE_BUFFERS: u32 = 8;
/// CAPTURE buffers that can be out with frames at once when frames are
/// shared: the player's queue of shared frames ([`SHARED_QUEUE`]), the
/// frame the decode thread holds waiting for room in it, and the frames
/// the renderer's two frame slots read until the GPU is done with them
/// (the newer one is the picture on screen): 6. One more is a margin:
/// should anything hold a frame longer than counted, the next picture is
/// still lent rather than copied, which for an 8K 10-bit picture costs the
/// GPU 6.5 to 8 ms; while the player holds fewer, the decoder has it to
/// decode a picture further ahead. It costs a buffer (68 MB at 8K 10-bit).
/// The decoder asks for this many on top of what it keeps
/// ([`CaptureNeeds`]).
pub(crate) const MAX_LENT: u32 = 7;
/// Shared frames the player queues ahead. Each holds a decoder buffer, and
/// the decoder runs well ahead of real time, so fewer than copies.
#[cfg_attr(target_arch = "x86_64", allow(dead_code))]
pub(crate) const SHARED_QUEUE: usize = 3;

/// Whether the CAPTURE buffer just dequeued may be lent out with its frame:
/// of `buffers`, `lent` are out already, one may be `held` (after LAST),
/// and the decoder must keep `keep` ([`CaptureNeeds::keep`]) without this
/// one. Otherwise the picture is copied and the buffer queued again, so
/// lending never starves the decoder whatever holds the frames.
pub(crate) fn lendable(buffers: usize, lent: usize, held: bool, keep: u32) -> bool {
    buffers.saturating_sub(lent + held as usize + 1) >= keep as usize
}

/// The DPB that sizes CAPTURE once an SPS declaring `sps` is sent to the
/// device, `seen` being the largest so far: `sps` when it is larger
/// ([`crate::nal::Dpb`]'s order), else `None`, nothing changing. The
/// largest, not the latest: a stream may carry an SPS its pictures don't
/// use, and room for that one alone can be too little for theirs.
///
/// Seen counts from the extradata on, for as long as the decoder is open:
/// through seeks, which go back into the same stream and its SPSs, and
/// through resolution changes. Starting over at one would need to know
/// which SPSs are the new size's, and timing doesn't tell: each packet is
/// read as it is sent, ahead of the device by the bitstream queued and
/// pending, so by the time the device signals the change, the new size's
/// SPS has been counted with the old one's and maybe more after it.
/// Counting too few is what freezes the video, where counting too many
/// costs memory: at the new size, room for a larger DPB another size
/// declared, at most 16 pictures.
pub(crate) fn larger_dpb(
    seen: Option<crate::nal::Dpb>,
    sps: Option<crate::nal::Dpb>,
) -> Option<crate::nal::Dpb> {
    sps.filter(|&d| Some(d) > seen)
}

/// What the decoder needs to keep of its CAPTURE buffers (with the driver:
/// queued, or holding pictures decoded and not yet dequeued), never lent.
/// The inputs are kept for the log, so a person can check the count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureNeeds {
    pub codec: Codec,
    /// `V4L2_CID_MIN_BUFFERS_FOR_CAPTURE`, 1 when the driver doesn't say.
    pub control: u32,
    /// The largest DPB of the stream's SPSs ([`larger_dpb`]), when one was
    /// read ([`crate::nal::sps_dpb`]). Unused for AV1.
    pub dpb: Option<crate::nal::Dpb>,
    /// The CAPTURE buffers are the decoder's reference pictures (Q10C), so
    /// the stream's DPB counts. In NV12 it doesn't: on the Frame, 8-bit
    /// video lending all but one of 8 buffers never ran short, as if the
    /// driver kept its references in buffers of its own.
    pub references: bool,
    /// The visible picture size: with no SPS read, HEVC's largest DPB for
    /// it stands in ([`crate::nal::hevc_most_dpb`]).
    pub size: (u32, u32),
}

impl CaptureNeeds {
    /// The stream's DPB in pictures, when it counts.
    fn counted_dpb(&self) -> Option<u32> {
        (self.references && self.codec != Codec::Av1).then(|| {
            self.dpb
                .unwrap_or_else(|| crate::nal::hevc_most_dpb(self.size.0, self.size.1))
                .pictures
        })
    }

    /// Buffers to keep: the driver's minimum, or the stream's DPB (the
    /// picture being decoded included) plus one, whichever is more. The one
    /// is the picture the decoder has just output: its buffer is no longer
    /// in the DPB, but it isn't the decoder's again until dequeued, and
    /// until then it counts as kept, not lent. Without it the decoder could
    /// only start the next picture once the player took the last one.
    pub(crate) fn keep(&self) -> u32 {
        self.control
            .max(self.counted_dpb().map_or(0, |p| p + 1))
            .max(1)
    }

    /// The stream's reorder count (`sps_max_num_reorder_pics`), and whether
    /// it is known. AV1 temporal units arrive in presentation order (0
    /// reordered CAPTURE buffers: non-displayed reference frames live in the
    /// driver's own internal DPB). Unread for HEVC/H.264, the most HEVC
    /// allows at the picture size: one less than its largest DPB
    /// ([`crate::nal::hevc_most_dpb`]; H.265 7.4.3.2.1 keeps the reorder
    /// count below the DPB), 5 at 8K.
    fn reorder(&self) -> (u32, bool) {
        if self.codec == Codec::Av1 {
            return (0, true);
        }
        match self.dpb {
            Some(d) => (d.reorder, true),
            None => (
                crate::nal::hevc_most_dpb(self.size.0, self.size.1).reorder,
                false,
            ),
        }
    }

    /// Buffers to keep when the decoder's reference pictures are buffers of
    /// its own, not the CAPTURE buffers, which then just hold the decoded
    /// pictures (the mainline driver, [`Driver::Mainline`]): the stream's
    /// reorder count plus the picture output and not yet dequeued, whatever
    /// the driver's minimum. On SteamOS 0.5.10, a test giving a buffer back
    /// only once a newer picture came decoded every picture with this many
    /// left to the decoder, for reorder counts 0, 1 and 2 with 8 to 10
    /// buffers, and where one fewer was tried, it stopped. For 3, which
    /// real 8K files have, the rule held in the player (10 buffers, 4 kept,
    /// up to 6 lent: 180 s of shared pictures, none copied, no stall), but
    /// one fewer was not tried. For 8K 10-bit AV1 (7 buffers, 0 reordered),
    /// keeping 1 and lending up to 6 decoded every picture without stalling.
    ///
    /// [`Driver::Mainline`]: super::driver::Driver::Mainline
    pub(crate) fn keep_reordered(&self) -> u32 {
        self.reorder().0 + 1
    }
}

impl std::fmt::Display for CaptureNeeds {
    /// "driver minimum 1, largest stream DPB 5 with 3 reordered": the
    /// reorder count is that SPS's own, which its DPB holds.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "driver minimum {}, ", self.control)?;
        if self.codec == Codec::Av1 {
            return write!(f, "AV1 (presentation order)");
        }
        match (self.dpb, self.references) {
            (Some(d), _) => write!(
                f,
                "largest stream DPB {} with {} reordered",
                d.pictures, d.reorder
            )?,
            (None, true) => write!(
                f,
                "stream DPB unread, the most HEVC allows at {}x{}: {}",
                self.size.0,
                self.size.1,
                self.counted_dpb().unwrap_or(0)
            )?,
            (None, false) => write!(f, "stream DPB unread")?,
        }
        if !self.references {
            write!(f, ", not counted in NV12")?;
        }
        Ok(())
    }
}

/// How the CAPTURE buffers were counted: what was asked for, what `REQBUFS`
/// gave back, and from that what the decoder keeps and what may be lent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CaptureCount {
    pub needs: CaptureNeeds,
    /// What the player can hold at once ([`MAX_LENT`]); 0 when frames are
    /// copied.
    pub lend: u32,
    /// The count the last `REQBUFS` asked for ([`CaptureCount::ask`]).
    pub asked: u32,
    /// The count it gave back: the buffers there are.
    pub granted: u32,
}

impl CaptureCount {
    /// The count to ask `REQBUFS` for first: what the decoder keeps and
    /// what the player can hold, and at least [`CAPTURE_BUFFERS`].
    pub(crate) fn ask(needs: &CaptureNeeds, lend: u32) -> u32 {
        CAPTURE_BUFFERS.max(needs.keep() + lend)
    }

    /// The count to ask for after `REQBUFS` found no memory for `asked`:
    /// room to lend halved each time (13, 9, 7, then 6 for the 8K stream
    /// keeping 6), as lending fewer beats copying every picture; `None`
    /// once even what the decoder keeps alone failed.
    pub(crate) fn fewer(asked: u32, keep: u32) -> Option<u32> {
        (asked > keep).then(|| keep + (asked - keep) / 2)
    }

    /// Buffers the decoder keeps. A driver may raise the count asked for to
    /// what it requires to work (vidioc-reqbufs.rst): it then needs every
    /// one of them, and none can be lent. Granting fewer (out of memory)
    /// leaves less to lend, not less to keep; fewer than this, and the
    /// video goes to software ([`CaptureCount::enough`]).
    pub(crate) fn keep(&self) -> u32 {
        let keep = self.needs.keep();
        if self.granted > self.asked {
            keep.max(self.granted)
        } else {
            keep
        }
    }

    /// This count, when `REQBUFS` granted at least what the decoder keeps;
    /// else the error that sends the video to software at once. A driver
    /// grants fewer than asked when it runs out of memory
    /// (vidioc-reqbufs.rst), and with fewer than it keeps, the decoder
    /// would starve until found stalled 5 s on. It is out of memory as when
    /// `REQBUFS` fails for it outright.
    pub(crate) fn enough(self) -> Result<CaptureCount, crate::Error> {
        let keep = self.keep();
        if self.granted >= keep {
            return Ok(self);
        }
        Err(crate::Error::HardwareMemory(format!(
            "V4L2 REQBUFS capture granted {} of the {} buffers asked for, fewer than the {keep} \
             the decoder keeps: the driver is out of memory",
            self.granted, self.asked
        )))
    }

    /// The most buffers [`lendable`] lets out at once.
    pub(crate) fn lent_at_most(&self) -> u32 {
        if self.lend == 0 {
            0
        } else {
            self.granted.saturating_sub(self.keep())
        }
    }
}

impl std::fmt::Display for CaptureCount {
    /// "asked for 13 (driver minimum 1, stream DPB 5 with 3 reordered,
    /// player holds 7): the decoder keeps 6, up to 7 lent".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "asked for {} ({}, ", self.asked, self.needs)?;
        if self.lend > 0 {
            write!(f, "player holds {})", self.lend)?;
        } else {
            write!(f, "frames copied)")?;
        }
        if self.granted > self.asked {
            write!(f, ", raised by the driver to {}", self.granted)?;
        } else if self.granted < self.asked {
            write!(f, ", given {}", self.granted)?;
        }
        write!(f, ": the decoder keeps {}", self.keep())?;
        match self.lent_at_most() {
            0 if self.lend > 0 => write!(f, ", none lent"),
            0 => Ok(()),
            n => write!(f, ", up to {n} lent"),
        }
    }
}

/// Why no more CAPTURE buffers were added after `STREAMON`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AddStop {
    /// There were as many as wanted.
    Wanted,
    /// `VIDIOC_CREATE_BUFS` found no memory: the decoder's address space is
    /// full. Each failure writes to the kernel log, so it isn't tried again
    /// (but once, for the first).
    NoMemory,
    /// Any other failure, and what it was. The buffer that failed, if it
    /// was made, is left out: never queued, mapped or lent.
    Failed(String),
}

/// How the CAPTURE buffers were counted when they start with the driver's
/// minimum and more are added after `STREAMON` ([`adds_after_streamon`]):
/// what the decoder keeps, what it wants, and what there was room for.
///
/// [`adds_after_streamon`]: super::driver::adds_after_streamon
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AddedCount {
    /// `control` is what `REQBUFS` is asked for.
    pub needs: CaptureNeeds,
    /// What the player can hold at once ([`MAX_LENT`]); 0 when frames are
    /// copied.
    pub lend: u32,
    /// What `REQBUFS` gave back before `STREAMON`.
    pub started: u32,
    /// Buffers `VIDIOC_CREATE_BUFS` added after `STREAMON`.
    pub added: u32,
    pub stop: AddStop,
}

impl AddedCount {
    /// Buffers the decoder keeps: [`CaptureNeeds::keep_reordered`], or
    /// every buffer `REQBUFS` gave if it raised the driver's minimum it was
    /// asked for, as [`CaptureCount::keep`] takes a raised count. Buffers
    /// added later don't count as raised.
    pub(crate) fn keep(&self) -> u32 {
        let keep = self.needs.keep_reordered();
        if self.started > self.needs.control {
            keep.max(self.started)
        } else {
            keep
        }
    }

    /// The count wanted: what the decoder keeps and what the player can
    /// hold, and at least the driver's minimum and [`CAPTURE_BUFFERS`] (which
    /// only counts when frames are copied). 10 for an 8K stream with 2
    /// reordered, all there was room for on SteamOS 0.5.10.
    pub(crate) fn wanted(&self) -> u32 {
        CAPTURE_BUFFERS
            .max(self.keep() + self.lend)
            .max(self.needs.control)
    }

    /// The buffers there are.
    pub(crate) fn buffers(&self) -> u32 {
        self.started + self.added
    }

    /// The most buffers [`lendable`] lets out at once: fewer buffers than
    /// wanted means fewer lent.
    pub(crate) fn lent_at_most(&self) -> u32 {
        if self.lend == 0 {
            0
        } else {
            self.buffers().saturating_sub(self.keep())
        }
    }

    /// The level to log this count at. Info when the adds ended as they
    /// may on the mainline driver: with as many as wanted, or with a
    /// `VIDIOC_CREATE_BUFS` that found no memory, which is how every start
    /// of an 8K 10-bit file reordering 3 ends (11 wanted, room for 10), as
    /// long as there is something to lend when frames are shared. Warn for
    /// what isn't expected: an add that failed for another reason, a
    /// `REQBUFS` that gave other than the minimum asked for, or frames
    /// shared with none to lend, every picture then copied.
    pub(crate) fn level(&self) -> log::Level {
        if matches!(self.stop, AddStop::Failed(_))
            || self.started != self.needs.control
            || (self.lend > 0 && self.lent_at_most() == 0)
        {
            log::Level::Warn
        } else {
            log::Level::Info
        }
    }

    /// This count, when there are at least as many buffers as the decoder
    /// keeps; else the error that sends the video to software, worded as
    /// [`CaptureCount::enough`]'s so the player says the decoder is busy.
    pub(crate) fn enough(self) -> Result<AddedCount, crate::Error> {
        let keep = self.keep();
        if self.buffers() >= keep {
            return Ok(self);
        }
        Err(crate::Error::HardwareMemory(format!(
            "V4L2 capture got {} of the {} buffers wanted, fewer than the {keep} the decoder \
             keeps: the driver is out of memory",
            self.buffers(),
            self.wanted()
        )))
    }
}

impl std::fmt::Display for AddedCount {
    /// "started with 7 (driver minimum 7), added 3 after STREAMON: all 10
    /// wanted (stream reorders 2, player holds 7): the decoder keeps 3, up
    /// to 7 lent".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "started with {} (driver minimum {}",
            self.started, self.needs.control
        )?;
        if self.started > self.needs.control {
            write!(f, ", raised by the driver")?;
        } else if self.started < self.needs.control {
            write!(f, ", given fewer")?;
        }
        write!(f, "), added {} after STREAMON: ", self.added)?;
        let wanted = self.wanted();
        match &self.stop {
            AddStop::Wanted => write!(f, "all {wanted} wanted")?,
            AddStop::NoMemory => write!(
                f,
                "{} of {wanted} wanted, no memory for more",
                self.buffers()
            )?,
            AddStop::Failed(e) => write!(f, "{} of {wanted} wanted, {e}", self.buffers())?,
        }
        match self.needs.reorder() {
            (r, true) => write!(f, " (stream reorders {r}, ")?,
            (r, false) => write!(
                f,
                " (stream's reorder count unread, at most {r} at {}x{}, ",
                self.needs.size.0, self.needs.size.1
            )?,
        }
        if self.lend > 0 {
            write!(f, "player holds {})", self.lend)?;
        } else {
            write!(f, "frames copied)")?;
        }
        write!(f, ": the decoder keeps {}", self.keep())?;
        match self.lent_at_most() {
            0 if self.lend > 0 => write!(f, ", none lent"),
            0 => Ok(()),
            n => write!(f, ", up to {n} lent"),
        }
    }
}

/// Packets the decoder may take without giving a buffer back before it is
/// waited for as if it were full. One that takes them all and says nothing
/// would otherwise never be found out: with nothing pending, nothing waits
/// for it. More than any stream keeps it from answering (its bitstream
/// buffers, the pictures it reorders and the leading ones it skips after a
/// seek), and less than the packets read ahead at 16 fps.
pub(crate) const MAX_UNANSWERED: u32 = 64;

/// The error for a decoder that produced no picture for `seconds` while it
/// had bitstream to decode: what was waiting, how many packets it took
/// since its last answer and where its buffers were, so a stall can be
/// explained from the log. `capture` is (buffers, lent, held, kept); `None`
/// before CAPTURE was set up.
pub(crate) fn stalled(
    seconds: u64,
    pending: usize,
    unanswered: u32,
    bitstream: (usize, usize),
    capture: Option<(usize, usize, bool, u32)>,
) -> crate::Error {
    let (queued, buffers) = bitstream;
    let mut message = format!(
        "V4L2 decoder stalled: no picture for {seconds} s with {pending} packets pending, \
         {unanswered} taken since the last, {queued} of {buffers} bitstream buffers queued"
    );
    match capture {
        Some((buffers, lent, held, keep)) => {
            let queued = buffers.saturating_sub(lent + held as usize);
            message += &format!(
                "; capture buffers: {queued} of {buffers} queued to the driver, {lent} lent, {} \
                 held, {keep} kept for the decoder",
                held as u32
            );
        }
        None => message += "; capture not set up",
    }
    crate::Error::Unsupported(message)
}

/// Whether pictures of a stream may be lent at all. 8-bit HDR ones never
/// are: the renderer measures HDR scenes in the planes it uploads, which a
/// lent 8-bit picture doesn't have (a 10-bit one is converted into them).
pub(crate) fn shareable(ten_bit: bool, hdr: bool) -> bool {
    ten_bit || !hdr
}

/// Pictures in a row the decoder may flag as broken before it counts as
/// failed. A seek can leave a few leading pictures it can't decode; a stream
/// the hardware misreads has every picture flagged.
pub(crate) const MAX_BROKEN_PICTURES: u32 = 48;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4l2::samples::{DPB_5, counted, lent_at_most, ten_bit_8k};

    #[test]
    fn ten_bit_8k_keeps_its_dpb_and_lends_what_the_player_holds() {
        let c = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, None);
        // The DPB, plus the picture output and not yet dequeued: 6. Plus 7
        // lent: 13 buffers of 67,928,064 bytes, 883 MB (8 before: 543 MB).
        assert_eq!((c.needs.keep(), c.asked, c.keep()), (6, 13, 6));
        assert_eq!(c.lent_at_most(), MAX_LENT);
        assert_eq!(lent_at_most(c.granted, c.keep()), MAX_LENT);
        assert_eq!(u64::from(c.granted) * 67_928_064, 883_064_832);
        assert_eq!(
            c.to_string(),
            "asked for 13 (driver minimum 1, largest stream DPB 5 with 3 reordered, player \
             holds 7): the decoder keeps 6, up to 7 lent"
        );
        // What froze: 8 buffers, 7 of them out, 1 left for a DPB of 5.
        assert!(lendable(8, 6, false, 1));
        assert!(!lendable(8, 2, false, 6));
        // Copied frames: the decoder has all its buffers back at once, and
        // gets the usual 8.
        let copied = counted(ten_bit_8k(Some(DPB_5)), 0, None);
        assert_eq!((copied.asked, copied.lent_at_most()), (8, 0));
        assert_eq!(
            copied.to_string(),
            "asked for 8 (driver minimum 1, largest stream DPB 5 with 3 reordered, frames \
             copied): the decoder keeps 6"
        );
    }

    #[test]
    fn a_stream_without_b_frames_keeps_less() {
        // One reference and the picture being decoded, nothing reordered.
        let dpb = crate::nal::Dpb {
            pictures: 2,
            reorder: 0,
        };
        let c = counted(ten_bit_8k(Some(dpb)), MAX_LENT, None);
        assert_eq!((c.keep(), c.asked, c.lent_at_most()), (3, 10, 7));
        // A driver that asks for more than the stream wins.
        let needs = CaptureNeeds {
            control: 4,
            ..ten_bit_8k(Some(dpb))
        };
        assert_eq!(needs.keep(), 4);
    }

    #[test]
    fn eight_bit_keeps_the_count_it_plays_on() {
        // NV12: the stream's DPB is logged, not counted: 8 buffers, 7 lent,
        // as before.
        let nv12 = CaptureNeeds {
            references: false,
            ..ten_bit_8k(Some(DPB_5))
        };
        let c = counted(nv12, MAX_LENT, None);
        assert_eq!((c.keep(), c.asked, c.lent_at_most()), (1, 8, 7));
        assert_eq!(
            c.to_string(),
            "asked for 8 (driver minimum 1, largest stream DPB 5 with 3 reordered, not counted \
             in NV12, player holds 7): the decoder keeps 1, up to 7 lent"
        );
        // A driver minimum above 1 still adds MAX_LENT, as before.
        let c = counted(CaptureNeeds { control: 4, ..nv12 }, MAX_LENT, None);
        assert_eq!((c.keep(), c.asked), (4, 11));
        let unread = CaptureNeeds { dpb: None, ..nv12 };
        assert_eq!(
            unread.to_string(),
            "driver minimum 1, stream DPB unread, not counted in NV12"
        );
    }

    #[test]
    fn an_unread_sps_counts_the_most_hevc_allows() {
        // 6 pictures at 8K, 16 at 4K: what a conforming stream may declare.
        let c = counted(ten_bit_8k(None), MAX_LENT, None);
        assert_eq!((c.keep(), c.asked), (7, 14));
        assert_eq!(
            c.needs.to_string(),
            "driver minimum 1, stream DPB unread, the most HEVC allows at 8192x4096: 6"
        );
        let uhd = CaptureNeeds {
            size: (3840, 2160),
            ..ten_bit_8k(None)
        };
        assert_eq!(uhd.keep(), 17);
    }

    #[test]
    fn a_driver_that_raises_the_count_keeps_them_all() {
        // It requires 15 to work: none of them can be lent.
        let c = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, Some(15));
        assert_eq!((c.keep(), c.lent_at_most()), (15, 0));
        assert_eq!(lent_at_most(c.granted, c.keep()), 0);
        assert_eq!(
            c.to_string(),
            "asked for 13 (driver minimum 1, largest stream DPB 5 with 3 reordered, player \
             holds 7), raised by the driver to 15: the decoder keeps 15, none lent"
        );
        assert!(c.enough().is_ok());
    }

    #[test]
    fn a_driver_that_grants_fewer_lends_fewer_down_to_what_the_decoder_keeps() {
        // At least what the decoder keeps: fewer lent.
        let c = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, Some(10));
        assert_eq!((c.keep(), c.lent_at_most()), (6, 4));
        assert_eq!(lent_at_most(c.granted, c.keep()), 4);
        assert!(
            c.to_string()
                .ends_with(", given 10: the decoder keeps 6, up to 4 lent")
        );
        assert_eq!(c.enough().ok(), Some(c));
        // Just what it keeps: every picture is copied.
        let c = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, Some(6));
        assert_eq!(c.lent_at_most(), 0);
        assert!(!lendable(6, 0, false, c.keep()));
        assert!(c.to_string().ends_with(", none lent"));
        assert!(c.enough().is_ok());
        // Fewer than it keeps: the decoder would starve, so setup fails,
        // and the video goes to software at once.
        let e = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, Some(5))
            .enough()
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "V4L2 REQBUFS capture granted 5 of the 13 buffers asked for, fewer than the 6 the \
             decoder keeps: the driver is out of memory"
        );
        // As for a REQBUFS that fails for it.
        assert!(e.out_of_memory());
        // Copied frames keep as many, and fail the same way.
        let copied = counted(ten_bit_8k(Some(DPB_5)), 0, Some(5));
        assert!(copied.enough().is_err());
        // NV12 keeps the driver's minimum: any buffer will do.
        let nv12 = CaptureNeeds {
            references: false,
            ..ten_bit_8k(Some(DPB_5))
        };
        assert!(counted(nv12, MAX_LENT, Some(1)).enough().is_ok());
    }

    #[test]
    fn out_of_memory_asks_for_fewer_down_to_what_the_decoder_keeps() {
        let keep = ten_bit_8k(Some(DPB_5)).keep();
        let asks: Vec<u32> =
            std::iter::successors(Some(13), |&a| CaptureCount::fewer(a, keep)).collect();
        assert_eq!(asks, [13, 9, 7, 6]);
        assert_eq!(CaptureCount::fewer(1, 1), None);
        // A retry granted fewer than it keeps fails as the first ask does.
        let retry = |asked, granted| CaptureCount {
            asked,
            granted,
            ..counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, None)
        };
        assert!(retry(9, 9).enough().is_ok());
        assert!(retry(6, 6).enough().is_ok());
        assert!(
            retry(6, 5)
                .enough()
                .unwrap_err()
                .to_string()
                .contains("granted 5 of the 6 buffers asked for, fewer than the 6")
        );
    }

    /// An 8K 10-bit stream on the mainline driver, `reorder` of its
    /// pictures reordered (`None`: no SPS read): `REQBUFS` gives the
    /// driver's minimum, 7 after the source change, and `added` more come
    /// after `STREAMON`.
    fn added(reorder: Option<u32>, lend: u32, added: u32) -> AddedCount {
        AddedCount {
            needs: CaptureNeeds {
                codec: Codec::Hevc,
                control: 7,
                dpb: reorder.map(|reorder| crate::nal::Dpb {
                    pictures: reorder + 1,
                    reorder,
                }),
                references: true,
                size: (8192, 4096),
            },
            lend,
            started: 7,
            added,
            stop: AddStop::Wanted,
        }
    }

    #[test]
    fn the_mainline_driver_keeps_the_reordered_pictures_and_one() {
        // (reorder, wanted, kept, lent with 7, 8, 9 and 10 buffers). As
        // measured on SteamOS 0.5.10, holding pictures back: an 8K stream
        // reordering 2 went on with 5, 6 and 7 held of 8, 9 and 10, a 1080p
        // one reordering 0 or 1 with 7 or 6 of 8.
        for (reorder, wanted, keep, lent) in [
            (0, 8, 1, [6, 7, 8, 9]),
            (1, 9, 2, [5, 6, 7, 8]),
            (2, 10, 3, [4, 5, 6, 7]),
            (3, 11, 4, [3, 4, 5, 6]),
        ] {
            for (buffers, lent) in (7..=10).zip(lent) {
                let c = added(Some(reorder), MAX_LENT, buffers - 7);
                let at = format!("{reorder} reordered, {buffers} buffers");
                assert_eq!(c.wanted(), wanted, "{at}");
                assert_eq!((c.keep(), c.lent_at_most()), (keep, lent), "{at}");
                assert_eq!(lent_at_most(buffers, c.keep()), lent, "{at}");
                assert!(c.enough().is_ok(), "{at}");
            }
        }
        // Asked for exactly the driver's minimum, given it, then 3 added:
        // none of that is a raised count, so the decoder keeps 3, not 10.
        let c = added(Some(2), MAX_LENT, 3);
        assert_eq!((c.buffers(), c.keep(), c.lent_at_most()), (10, 3, 7));
        assert!(MAX_LENT <= c.lent_at_most());
        // No SPS read: the most an 8K stream may reorder, 5.
        let c = added(None, MAX_LENT, 3);
        assert_eq!(c.needs.reorder(), (5, false));
        assert_eq!((c.keep(), c.wanted(), c.lent_at_most()), (6, 13, 4));
        // Frames copied: at least CAPTURE_BUFFERS, none lent.
        let c = added(Some(2), 0, 1);
        assert_eq!((c.wanted(), c.keep(), c.lent_at_most()), (8, 3, 0));
        // A REQBUFS that raised the minimum asked for: it needs them all,
        // as CaptureCount takes it.
        let raised = AddedCount {
            started: 9,
            ..added(Some(2), MAX_LENT, 1)
        };
        assert_eq!(
            (raised.keep(), raised.wanted(), raised.lent_at_most()),
            (9, 16, 1)
        );
        // Fewer buffers than the decoder keeps: software, read as busy.
        let e = added(Some(8), MAX_LENT, 1).enough().unwrap_err();
        assert_eq!(
            e.to_string(),
            "V4L2 capture got 8 of the 16 buffers wanted, fewer than the 9 the decoder keeps: \
             the driver is out of memory"
        );
        assert!(e.out_of_memory());
    }

    #[test]
    fn the_capture_line_says_how_the_buffers_were_added() {
        assert_eq!(
            added(Some(2), MAX_LENT, 3).to_string(),
            "started with 7 (driver minimum 7), added 3 after STREAMON: all 10 wanted (stream \
             reorders 2, player holds 7): the decoder keeps 3, up to 7 lent"
        );
        let full = AddedCount {
            stop: AddStop::NoMemory,
            ..added(Some(3), MAX_LENT, 3)
        };
        assert_eq!(
            full.to_string(),
            "started with 7 (driver minimum 7), added 3 after STREAMON: 10 of 11 wanted, no \
             memory for more (stream reorders 3, player holds 7): the decoder keeps 4, up to 6 \
             lent"
        );
        let unread = AddedCount {
            stop: AddStop::NoMemory,
            ..added(None, MAX_LENT, 3)
        };
        assert_eq!(
            unread.to_string(),
            "started with 7 (driver minimum 7), added 3 after STREAMON: 10 of 13 wanted, no \
             memory for more (stream's reorder count unread, at most 5 at 8192x4096, player \
             holds 7): the decoder keeps 6, up to 4 lent"
        );
        let failed = AddedCount {
            stop: AddStop::Failed("CREATE_BUFS capture: Inappropriate ioctl for device".into()),
            ..added(Some(2), MAX_LENT, 0)
        };
        assert_eq!(
            failed.to_string(),
            "started with 7 (driver minimum 7), added 0 after STREAMON: 7 of 10 wanted, \
             CREATE_BUFS capture: Inappropriate ioctl for device (stream reorders 2, player \
             holds 7): the decoder keeps 3, up to 4 lent"
        );
        assert_eq!(
            added(Some(2), 0, 1).to_string(),
            "started with 7 (driver minimum 7), added 1 after STREAMON: all 8 wanted (stream \
             reorders 2, frames copied): the decoder keeps 3"
        );
        let raised = AddedCount {
            started: 9,
            stop: AddStop::NoMemory,
            ..added(Some(2), MAX_LENT, 1)
        };
        assert!(raised.to_string().starts_with(
            "started with 9 (driver minimum 7, raised by the driver), added 1 after STREAMON: \
             10 of 16 wanted, no memory for more"
        ));
    }

    #[test]
    fn the_capture_line_warns_only_when_the_adds_end_unexpectedly() {
        use log::Level::{Info, Warn};
        let no_memory = |c: AddedCount| AddedCount {
            stop: AddStop::NoMemory,
            ..c
        };
        // All wanted: 7 and 3 added for a stream reordering 2.
        assert_eq!(added(Some(2), MAX_LENT, 3).level(), Info);
        // No memory for the 11th that an 8K file reordering 3 wants, the
        // way every start of one ends: 4 kept, up to 6 lent.
        let c = no_memory(added(Some(3), MAX_LENT, 3));
        assert_eq!((c.keep(), c.lent_at_most(), c.level()), (4, 6, Info));
        // No memory even for the first add: fewer lent, still something.
        let c = no_memory(added(Some(2), MAX_LENT, 0));
        assert_eq!((c.lent_at_most(), c.level()), (4, Info));
        // No memory with nothing to lend while sharing: every picture is
        // copied.
        let c = no_memory(added(Some(6), MAX_LENT, 0));
        assert_eq!((c.keep(), c.lent_at_most(), c.level()), (7, 0, Warn));
        // An add that failed for another reason.
        let failed = AddedCount {
            stop: AddStop::Failed("QBUF capture: Invalid argument".into()),
            ..added(Some(2), MAX_LENT, 1)
        };
        assert_eq!(failed.level(), Warn);
        // REQBUFS gave other than the minimum asked for: raised, or fewer.
        let raised = AddedCount {
            started: 9,
            ..no_memory(added(Some(2), MAX_LENT, 1))
        };
        assert_eq!(raised.level(), Warn);
        let fewer = AddedCount {
            started: 6,
            ..no_memory(added(Some(2), MAX_LENT, 3))
        };
        assert_eq!(fewer.level(), Warn);
        // Frames copied: no lending wanted, whether all wanted came or an
        // add found no memory, nothing lent included.
        assert_eq!(added(Some(2), 0, 1).level(), Info);
        assert_eq!(no_memory(added(Some(2), 0, 0)).level(), Info);
        assert_eq!(no_memory(added(Some(6), 0, 0)).level(), Info);
        // But a failed add warns there too.
        let failed = AddedCount {
            stop: AddStop::Failed("CREATE_BUFS capture: Invalid argument".into()),
            ..added(Some(2), 0, 0)
        };
        assert_eq!(failed.level(), Warn);
    }

    /// The DPB the decoder sizes CAPTURE from after sending SPSs declaring
    /// `sent` in turn, `None` for a packet with no SPS read.
    fn seen(sent: &[Option<crate::nal::Dpb>]) -> Option<crate::nal::Dpb> {
        sent.iter()
            .fold(None, |seen, &sps| larger_dpb(seen, sps).or(seen))
    }

    #[test]
    fn the_largest_dpb_seen_counts_not_the_latest() {
        let smaller = crate::nal::Dpb {
            pictures: 3,
            reorder: 1,
        };
        // The larger first (the extradata's, say), then a smaller one in
        // band: the larger still counts, and the pool is sized for it.
        let dpb = seen(&[Some(DPB_5), None, Some(smaller), Some(smaller)]);
        assert_eq!(dpb, Some(DPB_5));
        let c = counted(ten_bit_8k(dpb), MAX_LENT, None);
        assert_eq!((c.keep(), c.asked), (6, 13));
        // A smaller or the same one changes nothing, so nothing is logged.
        assert_eq!(larger_dpb(Some(DPB_5), Some(smaller)), None);
        assert_eq!(larger_dpb(Some(DPB_5), Some(DPB_5)), None);
        assert_eq!(larger_dpb(Some(DPB_5), None), None);
        // A larger one, whenever it comes, does.
        let six = crate::nal::Dpb {
            pictures: 6,
            reorder: 2,
        };
        assert_eq!(larger_dpb(Some(DPB_5), Some(six)), Some(six));
        assert_eq!(seen(&[Some(smaller), Some(six), Some(DPB_5)]), Some(six));
        assert_eq!(larger_dpb(None, Some(smaller)), Some(smaller));
        // Of the same DPB, the most reordered: the figures logged are one
        // SPS's own.
        let fewer_reordered = crate::nal::Dpb {
            pictures: 5,
            reorder: 1,
        };
        assert_eq!(seen(&[Some(fewer_reordered), Some(DPB_5)]), Some(DPB_5));
        assert_eq!(seen(&[Some(DPB_5), Some(fewer_reordered)]), Some(DPB_5));
    }

    #[test]
    fn buffers_are_lent_only_while_the_decoder_keeps_its_need() {
        // Keeping 4 with MAX_LENT more: that many go out, the rest stays.
        let buffers = (4 + MAX_LENT) as usize;
        assert_eq!(lent_at_most(buffers as u32, 4), MAX_LENT);
        // A buffer held after LAST counts as out.
        assert!(lendable(buffers, 6, false, 4));
        assert!(!lendable(buffers, 6, true, 4));
        // With what the decoder keeps alone (frames not shared, or too few
        // buffers), nothing.
        assert!(!lendable(4, 0, false, 4));
        assert!(!lendable(0, 0, false, 1));
        // Enough to cover what the player and renderer hold at once: the
        // queue, the frame waiting for room in it, and the renderer's two
        // frame slots (fp-render's SLOTS), one of them the picture on
        // screen.
        assert!(MAX_LENT as usize > SHARED_QUEUE + 1 + 2);
    }

    #[test]
    fn a_stall_says_where_the_buffers_were() {
        let e = stalled(5, 4, 9, (6, 6), Some((13, 7, false, 6)));
        assert!(!e.out_of_room());
        assert_eq!(
            e.to_string(),
            "unsupported: V4L2 decoder stalled: no picture for 5 s with 4 packets pending, 9 \
             taken since the last, 6 of 6 bitstream buffers queued; capture buffers: 6 of 13 \
             queued to the driver, 7 lent, 0 held, 6 kept for the decoder"
        );
        assert!(
            stalled(5, 0, 64, (0, 6), None)
                .to_string()
                .ends_with("; capture not set up")
        );
    }

    #[test]
    fn hdr_pictures_are_lent_only_when_10_bit() {
        assert!(shareable(false, false));
        assert!(shareable(true, false));
        assert!(shareable(true, true));
        assert!(!shareable(false, true));
    }
}
