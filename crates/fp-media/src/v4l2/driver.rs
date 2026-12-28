//! The two drivers SteamOS has had, and how a stream with big buffers
//! starts on the newer one.

use super::admission::macroblocks;
use super::bitstream::Codec;
use super::layout::q10c_size;

/// Which of the Frame's two decoder drivers is behind the device. SteamOS
/// 0.5.10 replaced the earlier one with one that follows the mainline Linux
/// driver; `VIDIOC_QUERYCAP` is the same for both (driver, card, and the
/// kernel's version), so they are told apart by what each reports instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Driver {
    /// SteamOS up to 0.5.9, and any device not positively recognised as
    /// the other: every stream starts the way it always has.
    Earlier,
    /// SteamOS 0.5.10's: reference pictures of its own, and buffers in
    /// power-of-two slots of one shared address space (module docs).
    Mainline,
}

impl Driver {
    /// From whether the codec's OUTPUT format carries
    /// `V4L2_FMT_FLAG_DYN_RESOLUTION` and whether
    /// `V4L2_CID_MIN_BUFFERS_FOR_CAPTURE` exists. On the Frame the earlier
    /// driver has neither (its H.264, HEVC and VP9 formats flag only
    /// `V4L2_FMT_FLAG_COMPRESSED`, and `VIDIOC_QUERYCTRL` fails for the
    /// control), the mainline one both. One without the other is neither as
    /// seen, so it is taken for the earlier one: the start meant for the
    /// mainline driver was never tried on that, whose firmware faults when
    /// a stream resumes on a setup made for a smaller one (module docs).
    pub(crate) fn from_reports(dynamic_resolution: bool, min_buffers_control: bool) -> Driver {
        if dynamic_resolution && min_buffers_control {
            Driver::Mainline
        } else {
            Driver::Earlier
        }
    }
}

/// The largest buffer the mainline driver places in a slot of 64 MiB, in
/// bytes. It puts every buffer at an address aligned to the buffer's size
/// rounded up to a power of two, in one address space of about 2.9 GB that
/// all its sessions share, so a buffer one byte larger takes 128 MiB.
/// Measured on SteamOS 0.5.10 with nothing else open: `REQBUFS` granted 45
/// Q10C buffers of 66,871,296 bytes (8192x4032) but 23 of 67,399,680
/// (8192x4064).
pub(crate) const SMALL_SLOT: u64 = 64 << 20;

/// The OUTPUT size declared for the start of a stream whose CAPTURE buffers
/// are over [`SMALL_SLOT`] on the mainline driver, in place of the stream's
/// own ([`declared_start_size`]). What the declared size decides is the
/// first set of working buffers, allocated at OUTPUT `STREAMON`, and that
/// set is still allocated when CAPTURE `STREAMON` allocates everything
/// else. With 8192x4096 10-bit declared, the whole comes to 25 slots of 128
/// MiB where there are 23, and CAPTURE `STREAMON` fails with `ENOMEM`
/// (SteamOS 0.5.10). The decoder takes the declared size as a placeholder,
/// replaced at the stream's source change (dev-decoder.rst). 4096x2320 is
/// the smallest size tried that keeps the bitstream buffers at the 12.8 MiB
/// 8K gets: the driver gives that much to any size with more than
/// 4096x2304's 36,864 macroblocks, and once the stream is known refuses to
/// queue into smaller ones (1920x1080 gets 6.8 MiB, and `QBUF` failed with
/// `EINVAL`). Measured on SteamOS 0.5.10, where an 8192x4096 10-bit clip
/// then decoded whole in hardware, and an 8192x4032 one decoded the same
/// pictures as with its own size declared.
pub(crate) const DECLARED_START_SIZE: (u32, u32) = (4096, 2320);

/// Bytes of the mainline driver's HEVC motion-vector working buffer
/// (`BUF_COMV`) for `stream` when its DPB is 6 pictures (the driver's
/// minimum CAPTURE count of 8): 256 bytes per macroblock, aligned to 512,
/// times that count, plus 512 (`iris_vpu3x_4x_dec_comv_size`). At 8192x4096
/// (131,072 macroblocks) those last 512 bytes push it past 256 MiB
/// (`4 * SMALL_SLOT`) into a 512 MiB slot.
pub(crate) fn dpb6_comv_size(stream: (u32, u32)) -> u64 {
    (macroblocks(stream.0, stream.1) * 256).next_multiple_of(512) * 8 + 512
}

/// The OUTPUT size to declare in place of the stream's `stream` size: on
/// the mainline driver, [`DECLARED_START_SIZE`] for a Q10C stream (`q10c`)
/// or an AV1 stream (whose `BUF_PARTIAL` working buffer is sized as Q10C
/// even for 8-bit) over [`SMALL_SLOT`] by [`q10c_size`]'s reckoning, or an
/// 8-bit H.264/HEVC stream with a DPB of 6 (or unread) whose motion-vector
/// working buffer ([`dpb6_comv_size`]) will be over 256 MiB
/// (`4 * SMALL_SLOT`); else `None`, the stream's own size, as always.
pub(crate) fn declared_start_size(
    driver: Driver,
    codec: Codec,
    q10c: bool,
    stream: (u32, u32),
    dpb: Option<crate::nal::Dpb>,
) -> Option<(u32, u32)> {
    let needs_start_size = if q10c || codec == Codec::Av1 {
        q10c_size(stream) as u64 > SMALL_SLOT
    } else {
        dpb.is_none_or(|d| d.pictures >= 6) && dpb6_comv_size(stream) > 4 * SMALL_SLOT
    };
    (driver == Driver::Mainline && needs_start_size).then_some(DECLARED_START_SIZE)
}

/// Whether an HEVC SPS's over-declared DPB of 6 pictures is lowered to 5
/// before the device reads it ([`crate::nal::clamp_hevc_packet_dpb`]): on
/// the mainline driver, for a Q10C HEVC stream (`q10c`) whose CAPTURE
/// buffers will be over [`SMALL_SLOT`] by [`q10c_size`]'s reckoning. At
/// 8192x4096 10-bit, a DPB of 6 raises the driver's minimum CAPTURE count
/// from 7 to 8 and pushes its motion-vector working buffer
/// ([`dpb6_comv_size`]) past 256 MiB into a 512 MiB slot, which together
/// need 24 slots of 128 MiB where the address space has 23.
pub(crate) fn clamps_overdeclared_dpb(
    driver: Driver,
    codec: Codec,
    q10c: bool,
    stream: (u32, u32),
) -> bool {
    driver == Driver::Mainline
        && codec == Codec::Hevc
        && q10c
        && q10c_size(stream) as u64 > SMALL_SLOT
}

/// Whether the bitstream buffers the driver gives [`DECLARED_START_SIZE`],
/// `start` bytes, are as large as those it gives the stream's own size,
/// `own` bytes (`S_FMT`'s `sizeimage`), so the stream's packets fit them
/// and the driver takes them once it knows the stream.
pub(crate) fn start_buffers_hold(own: u32, start: u32) -> bool {
    own > 0 && start >= own
}

/// Whether CAPTURE buffers of `sizeimage` bytes start with the driver's
/// minimum, more added after CAPTURE `STREAMON` ([`AddedCount`]): on the
/// mainline driver, buffers over [`SMALL_SLOT`]. Decided from the driver's
/// own figure after the source change, whatever the OUTPUT size declared.
///
/// [`AddedCount`]: super::buffers::AddedCount
pub(crate) fn adds_after_streamon(driver: Driver, sizeimage: u32) -> bool {
    driver == Driver::Mainline && u64::from(sizeimage) > SMALL_SLOT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4l2::buffers::{CaptureNeeds, MAX_LENT};
    use crate::v4l2::samples::{DPB_5, counted, ten_bit_8k};

    #[test]
    fn the_mainline_driver_is_known_by_both_of_its_reports() {
        assert_eq!(Driver::from_reports(true, true), Driver::Mainline);
        // Neither, as the earlier driver reports, or one alone, as neither
        // driver does.
        assert_eq!(Driver::from_reports(false, false), Driver::Earlier);
        assert_eq!(Driver::from_reports(true, false), Driver::Earlier);
        assert_eq!(Driver::from_reports(false, true), Driver::Earlier);
    }

    #[test]
    fn only_q10c_buffers_over_64_mib_start_the_mainline_way() {
        let dpb_6 = Some(crate::nal::Dpb {
            pictures: 6,
            reorder: 2,
        });
        let declared = |codec, q10c, stream, dpb| {
            declared_start_size(Driver::Mainline, codec, q10c, stream, dpb)
        };
        // Over 64 MiB, so in 128 MiB slots, of which there are 23.
        for dpb in [Some(DPB_5), dpb_6, None] {
            assert_eq!(
                declared(Codec::Hevc, true, (8192, 4096), dpb),
                Some((4096, 2320))
            );
            assert_eq!(
                declared(Codec::Hevc, true, (8192, 4064), dpb),
                Some((4096, 2320))
            );
            assert_eq!(
                declared(Codec::Hevc, true, (8192, 4320), dpb),
                Some((4096, 2320))
            );
            // 64 MiB slots, 45 of them: started as before.
            assert_eq!(declared(Codec::Hevc, true, (8192, 4032), dpb), None);
            assert_eq!(declared(Codec::Hevc, true, (5760, 2880), dpb), None);
            assert_eq!(declared(Codec::Hevc, true, (7680, 4320), dpb), None);
            assert_eq!(declared(Codec::Hevc, true, (3840, 2160), dpb), None);
        }
        // AV1's PARTIAL working buffer is sized as Q10C even for 8-bit, so
        // 8-bit and 10-bit AV1 both declare the start size over 64 MiB.
        for q10c in [false, true] {
            assert_eq!(
                declared(Codec::Av1, q10c, (8192, 4096), None),
                Some((4096, 2320))
            );
            assert_eq!(
                declared(Codec::Av1, q10c, (8192, 4064), None),
                Some((4096, 2320))
            );
            assert_eq!(declared(Codec::Av1, q10c, (8192, 4032), None), None);
            assert_eq!(declared(Codec::Av1, q10c, (7680, 4320), None), None);
        }
        // And only those 10-bit HEVC streams lower an over-declared DPB of 6.
        assert!(clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            true,
            (8192, 4096)
        ));
        assert!(clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            true,
            (8192, 4064)
        ));
        assert!(clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            true,
            (8192, 4320)
        ));
        assert!(!clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            true,
            (8192, 4032)
        ));
        assert!(!clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            true,
            (7680, 4320)
        ));
        assert!(!clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Hevc,
            false,
            (8192, 4096)
        ));
        assert!(!clamps_overdeclared_dpb(
            Driver::Mainline,
            Codec::Av1,
            true,
            (8192, 4096)
        ));
        // 8-bit HEVC with a DPB up to 5 starts at its own size (COMV is 224
        // MiB + 512 B, a 256 MiB slot); at a DPB of 6 (or unread), 8192x4096
        // and 8192x4320 push COMV 512 B past 256 MiB into a 512 MiB slot and
        // declare the start size too, though CAPTURE still allocates in one
        // REQBUFS (50,331,648 <= 64 MiB).
        assert_eq!(dpb6_comv_size((8192, 4096)), (256 << 20) + 512);
        assert!(dpb6_comv_size((8192, 4064)) <= 4 * SMALL_SLOT);
        assert!(dpb6_comv_size((7680, 4320)) <= 4 * SMALL_SLOT);
        assert_eq!(
            declared(Codec::Hevc, false, (8192, 4096), Some(DPB_5)),
            None
        );
        assert_eq!(
            declared(Codec::Hevc, false, (8192, 4320), Some(DPB_5)),
            None
        );
        assert_eq!(
            declared(Codec::Hevc, false, (8192, 4096), dpb_6),
            Some((4096, 2320))
        );
        assert_eq!(
            declared(Codec::Hevc, false, (8192, 4320), dpb_6),
            Some((4096, 2320))
        );
        assert_eq!(
            declared(Codec::Hevc, false, (8192, 4096), None),
            Some((4096, 2320))
        );
        assert_eq!(declared(Codec::Hevc, false, (8192, 4064), dpb_6), None);
        assert_eq!(declared(Codec::Hevc, false, (7680, 4320), dpb_6), None);
        // After the source change, the driver's own figure decides.
        for (sizeimage, adds) in [
            (67_928_064, true),
            (67_399_680, true),
            ((64 << 20) + 1, true),
            (64 << 20, false),
            (66_871_296, false),
            (33_320_960, false),
            (50_331_648, false),
        ] {
            assert_eq!(
                adds_after_streamon(Driver::Mainline, sizeimage),
                adds,
                "{sizeimage}"
            );
        }
    }

    #[test]
    fn the_start_size_needs_bitstream_buffers_as_large() {
        // In tenths of a MiB, as measured on SteamOS 0.5.10: 12.8 at
        // 4096x2320 and at 8192x4096, 6.8 at 1920x1080.
        let mib = |tenths: u32| tenths * (1 << 20) / 10;
        assert!(start_buffers_hold(mib(128), mib(128)));
        assert!(start_buffers_hold(mib(128), mib(130)));
        assert!(!start_buffers_hold(mib(128), mib(68)));
        assert!(!start_buffers_hold(0, mib(128)));
        // Above 4096x2304, the most macroblocks with smaller buffers, and
        // well below the streams it stands in for.
        assert_eq!(macroblocks(4096, 2304), 36_864);
        let (w, h) = DECLARED_START_SIZE;
        assert!(macroblocks(w, h) > 36_864);
        assert!(macroblocks(w, h) < macroblocks(8192, 4064) / 2);
    }

    #[test]
    fn the_earlier_driver_starts_every_stream_as_before() {
        for (codec, q10c, stream) in [
            (Codec::Hevc, true, (8192, 4096)),
            (Codec::Hevc, true, (8192, 4064)),
            (Codec::Hevc, true, (8192, 4032)),
            (Codec::Hevc, true, (5760, 2880)),
            (Codec::Hevc, false, (8192, 4096)),
            (Codec::Av1, true, (8192, 4096)),
        ] {
            assert_eq!(
                declared_start_size(Driver::Earlier, codec, q10c, stream, None),
                None
            );
            assert!(!clamps_overdeclared_dpb(
                Driver::Earlier,
                codec,
                q10c,
                stream
            ));
        }
        for sizeimage in [67_928_064, 67_399_680, 66_871_296, 33_320_960, 50_331_648] {
            assert!(!adds_after_streamon(Driver::Earlier, sizeimage));
        }
        // And counts as before: there the driver has no minimum control
        // (1), and Q10C buffers are the references.
        let c = counted(ten_bit_8k(Some(DPB_5)), MAX_LENT, None);
        assert_eq!((c.asked, c.keep(), c.lent_at_most()), (13, 6, 7));
        let reorders_2 = crate::nal::Dpb {
            pictures: 4,
            reorder: 2,
        };
        let c = counted(ten_bit_8k(Some(reorders_2)), MAX_LENT, None);
        assert_eq!((c.asked, c.keep(), c.lent_at_most()), (12, 5, 7));
        let nv12 = CaptureNeeds {
            references: false,
            ..ten_bit_8k(Some(reorders_2))
        };
        let c = counted(nv12, MAX_LENT, None);
        assert_eq!((c.asked, c.keep(), c.lent_at_most()), (8, 1, 7));
    }
}
