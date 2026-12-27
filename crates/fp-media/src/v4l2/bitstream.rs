//! What goes into the decoder: the codecs, their packets as Annex B, and
//! the packets that are damaged or carry their own parameter sets.

use super::layout::fourcc;

/// Codecs this decoder handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub(crate) fn from_ffmpeg(id: fp_ffmpeg_sys::AVCodecID) -> Option<Codec> {
        match id {
            fp_ffmpeg_sys::AV_CODEC_ID_H264 => Some(Codec::H264),
            fp_ffmpeg_sys::AV_CODEC_ID_HEVC => Some(Codec::Hevc),
            fp_ffmpeg_sys::AV_CODEC_ID_AV1 => Some(Codec::Av1),
            _ => None,
        }
    }

    pub(crate) fn fourcc(self) -> u32 {
        match self {
            Codec::H264 => fourcc(b"H264"),
            Codec::Hevc => fourcc(b"HEVC"),
            Codec::Av1 => fourcc(b"AV01"),
        }
    }

    /// The bitstream filter turning MP4/MKV length-prefixed NAL units into
    /// the Annex B byte stream V4L2 decoders take; `None` for AV1, whose
    /// packets are OBU temporal units already.
    pub(crate) fn annexb_filter(self) -> Option<&'static std::ffi::CStr> {
        match self {
            Codec::H264 => Some(c"h264_mp4toannexb"),
            Codec::Hevc => Some(c"hevc_mp4toannexb"),
            Codec::Av1 => None,
        }
    }

    /// The primer: one black IDR picture (Annex B with parameter sets, no
    /// SEI) and its size. Only HEVC has one; 8K H.264 is not something the
    /// Frame needs, and AV1 only runs on the mainline driver. Generated with
    /// `ffmpeg -f lavfi -i color=c=black:s=8192x4080:r=1 -frames:v 1
    /// -pix_fmt yuv420p -c:v libx265 -profile:v main -x265-params info=0 -f hevc`.
    pub(crate) fn primer(self) -> Option<(&'static [u8], (u32, u32))> {
        match self {
            Codec::H264 | Codec::Av1 => None,
            Codec::Hevc => Some((
                include_bytes!("../../assets/primer_8192x4080.hevc"),
                (8192, 4080),
            )),
        }
    }
}

/// Leading temporal delimiter OBU length (`0x12 0x00` sized, or `0x10`
/// unsized), or `0` if `data` does not start with one.
pub(crate) fn av1_leading_td_len(data: &[u8]) -> usize {
    match *data {
        [0x12, 0x00, ..] => 2,
        [0x10, ..] => 1,
        _ => 0,
    }
}

/// Whether an AV1 temporal unit already carries a sequence header OBU (type 1).
pub(crate) fn av1_has_sequence_header(mut data: &[u8]) -> bool {
    while let Some(&header) = data.first() {
        if header & 0x80 != 0 {
            return false;
        }
        let obu_type = (header >> 3) & 0x0f;
        if obu_type == 1 {
            return true;
        }
        let has_ext = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        let header_len = 1 + usize::from(has_ext);
        if data.len() < header_len {
            return false;
        }
        data = &data[header_len..];
        if !has_size {
            if obu_type == 2 {
                continue;
            }
            return false;
        }
        let mut size = 0u64;
        let mut consumed = 0usize;
        for (i, &b) in data.iter().take(8).enumerate() {
            size |= u64::from(b & 0x7f) << (7 * i);
            consumed = i + 1;
            if b & 0x80 == 0 {
                break;
            }
        }
        if consumed == 0 || data[consumed - 1] & 0x80 != 0 {
            return false;
        }
        let Some(next) = usize::try_from(size)
            .ok()
            .and_then(|n| consumed.checked_add(n))
            .and_then(|skip| data.get(skip..))
        else {
            return false;
        };
        data = next;
    }
    false
}

/// The `configOBUs` carried after the 4-byte header of an `av1C`
/// configuration record (`marker = 1, version = 1`), stripped of any leading
/// temporal delimiter, when they include a sequence header OBU; else empty.
pub(crate) fn av1c_config_obus(extradata: &[u8]) -> &[u8] {
    if extradata.len() > 4 && extradata[0] == 0x81 {
        let obus = &extradata[4..];
        let obus = &obus[av1_leading_td_len(obus)..];
        if av1_has_sequence_header(obus) {
            return obus;
        }
    }
    &[]
}

/// Bitstream filter converting H.264/HEVC MP4/MKV length-prefixed packets to
/// Annex B (or passing Annex B through unchanged).
pub(crate) struct AnnexbFilter {
    ctx: *mut fp_ffmpeg_sys::AVBSFContext,
    /// The parameter sets `hevc_mp4toannexb` inserts before IRAP pictures when
    /// it converts an `hvcC` record, else empty.
    hvcc_parameter_sets: Vec<u8>,
    /// Bytes in each NAL unit's length field, for length-prefixed (MP4/MKV)
    /// packets; `None` for Annex B, which passes through.
    length_size: Option<usize>,
}

// SAFETY: one thread drives a filter at a time; `ctx` is an owned FFmpeg context.
unsafe impl Send for AnnexbFilter {}

impl Drop for AnnexbFilter {
    fn drop(&mut self) {
        // SAFETY: we own `ctx`, and `av_bsf_free` is null-safe.
        unsafe { fp_ffmpeg_sys::av_bsf_free(&mut self.ctx) };
    }
}

impl AnnexbFilter {
    /// Opens the Annex B filter for `par`, or returns `Ok(None)` when `par` is
    /// not H.264 or HEVC.
    pub(crate) fn open(
        par: *const fp_ffmpeg_sys::AVCodecParameters,
        time_base: fp_ffmpeg_sys::AVRational,
    ) -> crate::Result<Option<Self>> {
        if par.is_null() {
            return Ok(None);
        }
        // SAFETY: `par` is non-null for the duration of the call.
        let Some(codec) = Codec::from_ffmpeg(unsafe { (*par).codec_id }) else {
            return Ok(None);
        };
        let Some(bsf_name) = codec.annexb_filter() else {
            return Ok(None);
        };
        let mut filter = Self {
            ctx: std::ptr::null_mut(),
            hvcc_parameter_sets: Vec::new(),
            length_size: None,
        };
        // SAFETY: standard FFmpeg BSF setup; `Drop` frees `filter.ctx` on error.
        unsafe {
            let f = fp_ffmpeg_sys::av_bsf_get_by_name(bsf_name.as_ptr());
            if f.is_null() {
                return Err(crate::Error::Unsupported(
                    "Annex B bitstream filter missing".into(),
                ));
            }
            crate::check(fp_ffmpeg_sys::av_bsf_alloc(f, &mut filter.ctx), "bsf alloc")?;
            let Some(bsf) = filter.ctx.as_mut() else {
                return Err(crate::Error::Unsupported(
                    "Annex B bitstream filter not allocated".into(),
                ));
            };
            crate::check(
                fp_ffmpeg_sys::avcodec_parameters_copy(bsf.par_in, par),
                "bsf parameters",
            )?;
            bsf.time_base_in = time_base;
            crate::check(fp_ffmpeg_sys::av_bsf_init(filter.ctx), "bsf init")?;

            let p = &*par;
            if !p.extradata.is_null() && p.extradata_size > 0 {
                let ext = std::slice::from_raw_parts(p.extradata, p.extradata_size as usize);
                filter.length_size = nal_length_size(codec, ext);
            }

            if codec == Codec::Hevc
                && !p.extradata.is_null()
                && p.extradata_size >= 3
                && let Some(out) = bsf.par_out.as_ref()
                && !out.extradata.is_null()
            {
                let ext = std::slice::from_raw_parts(p.extradata, p.extradata_size as usize);
                // Annex B extradata (MPEG-TS) passes through unchanged; an
                // hvcC comes out as the parameter sets the filter inserts.
                if !ext.starts_with(&[0, 0, 1]) && !ext.starts_with(&[0, 0, 0, 1]) {
                    filter.hvcc_parameter_sets = std::slice::from_raw_parts(
                        out.extradata,
                        out.extradata_size.max(0) as usize,
                    )
                    .to_vec();
                }
            }
        }
        Ok(Some(filter))
    }

    pub(crate) fn hvcc_parameter_sets(&self) -> &[u8] {
        &self.hvcc_parameter_sets
    }

    pub(crate) fn flush(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: `self.ctx` is valid while `self` lives.
            unsafe { fp_ffmpeg_sys::av_bsf_flush(self.ctx) };
        }
    }

    /// Sends `pkt` (or null for EOF) into the filter, flushing the filter if
    /// it refuses invalid packet data so subsequent packets remain clean. A
    /// packet that starts with an empty NAL unit, or holds a hole's run of
    /// zeros further on, is refused the same way: `h264_mp4toannexb` passes
    /// zeros where a length belongs on as nothing at all, and zeros inside a
    /// unit on to the decoder.
    pub(crate) fn send(&mut self, pkt: *const fp_ffmpeg_sys::AVPacket) -> crate::Result<()> {
        if pkt.is_null() {
            // SAFETY: null packet signals EOF to our valid BSF context.
            unsafe { fp_ffmpeg_sys::av_bsf_send_packet(self.ctx, std::ptr::null_mut()) };
            return Ok(());
        }
        // SAFETY: `pkt` is a valid packet for the duration of the call.
        let data = unsafe { packet_data(pkt) };
        if self
            .length_size
            .is_some_and(|n| starts_empty(data, n) || holds_hole(data))
        {
            return Err(crate::Error::Ffmpeg {
                context: "bsf send",
                code: fp_ffmpeg_sys::AVERROR_INVALIDDATA_,
                message: "packet holds a run of zeros".into(),
            });
        }
        let copy = crate::decode::Packet::new();
        // SAFETY: references the caller's packet; `av_bsf_send_packet` takes
        // over our reference when it succeeds.
        let r = unsafe {
            crate::check(
                fp_ffmpeg_sys::av_packet_ref(copy.as_ptr(), pkt),
                "packet ref",
            )?;
            fp_ffmpeg_sys::av_bsf_send_packet(self.ctx, copy.as_ptr())
        };
        if r == fp_ffmpeg_sys::AVERROR_INVALIDDATA_ {
            self.flush();
        }
        crate::check(r, "bsf send")?;
        Ok(())
    }

    /// Drains all filtered packets ready so far, flushing the filter on
    /// `AVERROR_INVALIDDATA`.
    pub(crate) fn drain(
        &mut self,
        mut on_packet: impl FnMut(crate::decode::Packet) -> crate::Result<()>,
    ) -> crate::Result<()> {
        loop {
            let out = crate::decode::Packet::new();
            // SAFETY: `self.ctx` is valid and `out` is a fresh packet.
            let r = unsafe { fp_ffmpeg_sys::av_bsf_receive_packet(self.ctx, out.as_ptr()) };
            if r == fp_ffmpeg_sys::AVERROR_EAGAIN || r == fp_ffmpeg_sys::AVERROR_EOF_ {
                return Ok(());
            }
            if r == fp_ffmpeg_sys::AVERROR_INVALIDDATA_ {
                self.flush();
            }
            crate::check(r, "bitstream filter")?;
            on_packet(out)?;
        }
    }

    /// Tests whether standalone candidate keyframe `pkt` passes the Annex B
    /// filter and produces coded bitstream bytes, with no run of zeros inside
    /// a NAL unit, as when a hole starts or ends inside the packet.
    pub(crate) fn accepts_keyframe(&mut self, pkt: *const fp_ffmpeg_sys::AVPacket) -> bool {
        if pkt.is_null() {
            return false;
        }
        // SAFETY: `pkt` is a valid packet for the duration of the call.
        let data = unsafe { packet_data(pkt) };
        if self.length_size.is_some_and(|n| holds_zero_run(data, n)) {
            return false;
        }
        self.flush();
        if self.send(pkt).is_err() {
            self.flush();
            return false;
        }
        let mut out_bytes = 0usize;
        let ok = self
            .drain(|out| {
                // SAFETY: valid packet yielded by `av_bsf_receive_packet`.
                let sz = unsafe { (*out.as_ptr()).size };
                out_bytes = out_bytes.saturating_add(sz.max(0) as usize);
                Ok(())
            })
            .is_ok();
        self.flush();
        ok && out_bytes > 0
    }
}

/// The NAL unit length field's size an `avcC` or `hvcC` record gives, or
/// `None` for Annex B extradata.
fn nal_length_size(codec: Codec, extradata: &[u8]) -> Option<usize> {
    if extradata.starts_with(&[0, 0, 1]) || extradata.starts_with(&[0, 0, 0, 1]) {
        return None;
    }
    let at = match codec {
        Codec::H264 => 4,
        Codec::Hevc => 21,
        Codec::Av1 => return None,
    };
    extradata.get(at).map(|b| (b & 3) as usize + 1)
}

/// # Safety
/// `pkt` must be a valid packet, and the slice must not outlive its data.
pub(super) unsafe fn packet_data<'a>(pkt: *const fp_ffmpeg_sys::AVPacket) -> &'a [u8] {
    // SAFETY: the caller's packet holds `size` bytes at `data`.
    unsafe {
        let p = &*pkt;
        if p.data.is_null() || p.size <= 0 {
            &[]
        } else {
            std::slice::from_raw_parts(p.data, p.size as usize)
        }
    }
}

/// Whether a length-prefixed packet's first NAL unit is empty, as one read
/// from a stretch of zeros is.
fn starts_empty(data: &[u8], length_size: usize) -> bool {
    !data.is_empty() && data.iter().take(length_size).all(|&b| b == 0)
}

/// Zero bytes where a NAL unit's length belongs that mark a hole, not the
/// odd byte of padding at a packet's end.
const ZERO_HOLE: usize = 16;

/// Whether a length-prefixed packet holds [`ZERO_HOLE`] zero bytes at a
/// multiple of that from its start, as any run of twice as many does: more
/// than a length field's, and no NAL unit holds three (H.264 7.4.1, H.265
/// 7.4.2), so they are a hole in the file. Cheap enough for every packet,
/// unlike [`holds_zero_run`].
fn holds_hole(data: &[u8]) -> bool {
    data.as_chunks::<ZERO_HOLE>()
        .0
        .iter()
        .any(|&c| u128::from_ne_bytes(c) == 0)
}

/// Whether any NAL unit of a length-prefixed packet holds three zero bytes
/// in a row, which H.264 7.4.1 and H.265 7.4.2 rule out, or zeros stand
/// where its length belongs.
fn holds_zero_run(data: &[u8], length_size: usize) -> bool {
    let mut rest = data;
    while rest.len() >= length_size {
        if rest
            .get(..ZERO_HOLE)
            .is_some_and(|z| z.iter().all(|&b| b == 0))
        {
            return true;
        }
        let (len, tail) = rest.split_at(length_size);
        let n = len.iter().fold(0usize, |n, &b| (n << 8) | b as usize);
        let nal = &tail[..n.min(tail.len())];
        if nal.windows(3).any(|w| w == [0, 0, 0]) {
            return true;
        }
        rest = &tail[nal.len()..];
    }
    false
}

/// The part of a packet to rotate right by `extradata.len()` so the
/// parameter sets `hevc_mp4toannexb` copied in from the hvcC (`extradata`,
/// Annex B) go ahead of the VPS, SPS and PPS the packet carries itself,
/// and those are the ones the decoder ends up with. `None` when nothing
/// needs to move.
///
/// The filter inserts the hvcC's right before a packet's first IRAP
/// picture, after any in-band ones, whether or not the packet is flagged
/// as a keyframe. Software decoders read the hvcC once,
/// so in-band parameter sets replace it, and a file whose hvcC doesn't
/// match its pictures (some Matroska re-encodes) plays everywhere else; the
/// Frame's decoder takes the stale copy and flags every picture as broken.
pub(crate) fn hvcc_copy_after_own(data: &[u8], extradata: &[u8]) -> Option<std::ops::Range<usize>> {
    if extradata.is_empty() {
        return None;
    }
    // From start code to start code, reading only each unit's header, up
    // to the first picture: the rest is the bulk of the packet, and only an
    // IRAP picture gets the hvcC's copy.
    let (mut own, mut at) = (None, 0);
    let irap = loop {
        let code = at + crate::nal::start_code(&data[at..])?;
        let begin = if code > 0 && data[code - 1] == 0 {
            code - 1
        } else {
            code
        };
        match (data.get(code + 3)? >> 1) & 0x3f {
            16..=23 => break begin,
            0..=15 | 24..=31 => return None,
            32..=34 => own = own.or(Some(begin)),
            _ => {}
        }
        at = code + 3;
    };
    let inserted = irap
        .checked_sub(extradata.len())
        .filter(|&at| data[at..irap] == *extradata)?;
    let own = own.filter(|&own| own < inserted)?;
    // Most files repeat the hvcC's own parameter sets: nothing to move.
    (data[own..inserted] != *extradata).then_some(own..irap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4l2::admission::macroblocks;
    use crate::v4l2::buffers::{AddStop, AddedCount, CaptureNeeds, MAX_LENT};
    use crate::v4l2::samples::counted;

    #[test]
    fn av1_capture_counts_and_sequence_headers() {
        // <= 64 MiB (e.g. 5760x2880 or 7680x4320 10-bit): single REQBUFS
        // keeps the driver's minimum (4), lends 7: 11 buffers.
        let av1_small = CaptureNeeds {
            codec: Codec::Av1,
            control: 4,
            dpb: None,
            references: true,
            size: (7680, 4320),
        };
        let c = counted(av1_small, MAX_LENT, None);
        assert_eq!((c.keep(), c.asked, c.lent_at_most()), (4, 11, 7));
        assert_eq!(
            c.to_string(),
            "asked for 11 (driver minimum 4, AV1 (presentation order), player holds 7): the \
             decoder keeps 4, up to 7 lent"
        );
        // > 64 MiB (8192x4096 10-bit): starts with 4, adds 3 after STREAMON
        // (7 total): 0 reordered -> keeps 1, up to 6 lent.
        let av1_8k = AddedCount {
            needs: CaptureNeeds {
                size: (8192, 4096),
                ..av1_small
            },
            lend: MAX_LENT,
            started: 4,
            added: 3,
            stop: AddStop::NoMemory,
        };
        assert_eq!(
            (av1_8k.keep(), av1_8k.wanted(), av1_8k.lent_at_most()),
            (1, 8, 6)
        );
        assert_eq!(av1_8k.level(), log::Level::Info);
        assert!(av1_8k.enough().is_ok());

        // AV1 sequence header detection and av1C configOBUs extraction.
        assert!(av1_has_sequence_header(&[0x0a, 0x0b, 0x00]));
        assert!(av1_has_sequence_header(&[0x12, 0x00, 0x0a, 0x0b]));
        assert!(av1_has_sequence_header(&[0x10, 0x08, 0x00]));
        // Metadata OBU (type 5, 2-byte payload) before sequence header OBU.
        assert!(av1_has_sequence_header(&[
            0x12, 0x00, 0x2a, 0x02, 0x01, 0x02, 0x0a, 0x00
        ]));
        assert!(!av1_has_sequence_header(&[0x12, 0x00, 0x32, 0x01, 0x00])); // OBU_FRAME
        assert!(!av1_has_sequence_header(&[0x2a, 0x80])); // truncated LEB128
        assert!(!av1_has_sequence_header(&[]));
        assert_eq!(av1_leading_td_len(&[0x12, 0x00, 0x32]), 2);
        assert_eq!(av1_leading_td_len(&[0x10, 0x30]), 1);
        assert_eq!(av1_leading_td_len(&[0x32, 0x01]), 0);

        let av1c = [0x81, 0x0d, 0x0c, 0x00, 0x0a, 0x0b, 0x00, 0x00];
        assert_eq!(av1c_config_obus(&av1c), &[0x0a, 0x0b, 0x00, 0x00]);
        assert_eq!(av1c_config_obus(&[0x81, 0x0d, 0x0c, 0x00]), &[] as &[u8]);
        assert_eq!(
            av1c_config_obus(&[0x00, 0x00, 0x00, 0x01, 0x0a]),
            &[] as &[u8]
        );
    }

    #[test]
    fn primers_match_their_codecs() {
        let (h, _) = Codec::Hevc.primer().unwrap();
        assert!(h.starts_with(&[0, 0, 0, 1, 0x40, 0x01]), "HEVC VPS first");
        // VPS, SPS, PPS, one IDR slice; no SEI.
        let nal_types: Vec<u8> = h
            .windows(4)
            .filter(|w| w[..3] == [0, 0, 1])
            .map(|w| (w[3] >> 1) & 0x3f)
            .collect();
        assert_eq!(nal_types, [32, 33, 34, 20]);
        assert!(h.len() < 16 * 1024);
        assert_eq!(Codec::Hevc.fourcc(), fourcc(b"HEVC"));
        assert_eq!(macroblocks(8192, 4096), 131_072);
        assert_eq!(macroblocks(1920, 1080), 120 * 68);
    }

    /// Annex B with 4-byte start codes, as `hevc_mp4toannexb` writes it.
    fn annex_b(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter()
            .flat_map(|n| [&[0, 0, 0, 1][..], n].concat())
            .collect()
    }

    #[test]
    fn in_band_parameter_sets_go_last() {
        // An hvcC that disagrees with the stream (some Matroska re-encodes):
        // same ids, other contents.
        let (vps, sps, pps) = (
            &[0x40, 1, 0xaa][..],
            &[0x42, 1, 0xaa][..],
            &[0x44, 1, 0xaa][..],
        );
        let hvcc = annex_b(&[vps, sps, pps]);
        let (own_vps, own_sps, own_pps) = (
            &[0x40, 1, 0xbb][..],
            &[0x42, 1, 0xbb][..],
            &[0x44, 1, 0xbb][..],
        );
        let (aud, sei, idr, trail) = (
            &[0x46, 1, 0x50][..],
            &[0x4e, 1, 5][..],
            &[0x26, 1, 0xaf][..],
            &[0x02, 1, 0xd0][..],
        );

        // The keyframe as sent: the hvcC's copy moved ahead, when it moves.
        let sent = |nals: &[&[u8]], extradata: &[u8]| {
            let mut data = annex_b(nals);
            let range = hvcc_copy_after_own(&data, extradata)?;
            data[range].rotate_right(extradata.len());
            Some(data)
        };

        // What the filter makes of a keyframe with its own parameter sets.
        assert_eq!(
            sent(&[own_vps, own_sps, own_pps, vps, sps, pps, idr], &hvcc),
            Some(annex_b(&[vps, sps, pps, own_vps, own_sps, own_pps, idr]))
        );
        // An access unit delimiter and SEI stay ahead of them, and only the
        // first picture's start is looked for.
        assert_eq!(
            sent(
                &[aud, sei, own_vps, own_sps, own_pps, vps, sps, pps, idr, idr],
                &hvcc
            ),
            Some(annex_b(&[
                aud, sei, vps, sps, pps, own_vps, own_sps, own_pps, idr, idr
            ]))
        );

        // Unchanged: keyframes without parameter sets of their own (most
        // MP4s) or with the hvcC's, pictures that aren't IRAP, nothing
        // inserted.
        for nals in [
            &[vps, sps, pps, idr][..],
            &[aud, vps, sps, pps, idr],
            &[vps, sps, pps, vps, sps, pps, idr],
            &[own_vps, own_sps, own_pps, trail],
            &[own_vps, own_sps, own_pps, idr],
            // The search ends at the first picture.
            &[aud, trail, own_vps, own_sps, own_pps, vps, sps, pps, idr],
        ] {
            assert_eq!(sent(nals, &hvcc), None, "{nals:x?}");
        }
        assert_eq!(
            sent(&[own_vps, own_sps, own_pps, vps, sps, pps, idr], &[]),
            None
        );
    }

    #[test]
    fn nal_length_size_comes_from_avcc_and_hvcc_only() {
        let mut avcc = vec![1, 0x64, 0, 0x28, 0xff, 0xe1];
        assert_eq!(nal_length_size(Codec::H264, &avcc), Some(4));
        avcc[4] = 0xfd;
        assert_eq!(nal_length_size(Codec::H264, &avcc), Some(2));
        let mut hvcc = vec![1; 23];
        hvcc[21] = 0x0f;
        assert_eq!(nal_length_size(Codec::Hevc, &hvcc), Some(4));
        assert_eq!(nal_length_size(Codec::Hevc, &[0, 0, 0, 1, 0x40, 1]), None);
        assert_eq!(nal_length_size(Codec::H264, &[0, 0, 1, 0x67]), None);
    }

    #[test]
    fn empty_first_nal_and_zero_runs_are_damage() {
        assert!(starts_empty(&[0; 64], 4));
        assert!(starts_empty(&[0, 0], 4));
        assert!(!starts_empty(&[], 4));
        assert!(!starts_empty(&[0, 0, 0, 5, 0x65, 1, 2, 3, 4], 4));

        let good = [0, 0, 0, 5, 0x65, 0, 0, 3, 0, 0, 0, 2, 0x41, 9];
        assert!(!holds_zero_run(&good, 4));
        let torn = [0, 0, 0, 6, 0x65, 0x88, 0, 0, 0, 0];
        assert!(holds_zero_run(&torn, 4));
        let second = [0, 0, 0, 2, 0x41, 1, 0, 0, 0, 4, 0x41, 0, 0, 0];
        assert!(holds_zero_run(&second, 4));
        // A length running past the packet still has its bytes looked at.
        assert!(holds_zero_run(&[0, 0, 0x10, 0, 0x65, 0, 0, 0], 4));
        assert!(!holds_zero_run(&[0, 3, 0x65, 1, 2], 2));
        // A hole starting where the next unit's length belongs.
        let mut hole = vec![0, 0, 0, 3, 0x09, 0x10, 0xf0];
        hole.extend([0; 64]);
        assert!(holds_zero_run(&hole, 4));
        // A few bytes of padding at the end aren't one.
        assert!(!holds_zero_run(
            &[0, 0, 0, 3, 0x09, 0x10, 0xf0, 0, 0, 0, 0],
            4
        ));

        // A hole after a good first unit, or inside one, as playback sees it.
        assert!(holds_hole(&hole));
        let mut inside = vec![0, 0, 0x10, 0, 0x65, 0x88];
        inside.extend([0; 40]);
        assert!(holds_hole(&inside));
        assert!(!holds_hole(&good));
        let mut padded = vec![0, 0, 0, 3, 0x09, 0x10, 0xf0];
        padded.extend([0; 15]);
        assert!(!holds_hole(&padded));
    }

    #[test]
    fn annexb_filter_refuses_zeroed_packets_and_recovers_after_flush() {
        use fp_ffmpeg_sys as ff;
        for (file, must_error_odd, expect_annexb_header) in [
            ("h264_aac_180_LR.mp4", true, true),
            ("hevc10_tb.mkv", true, false),
        ] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/data")
                .join(file);
            let mut input = crate::input::Input::open(
                std::sync::Arc::new(fp_core::source::FileSource::open(&path).unwrap()),
                file,
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
            .unwrap();
            let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
            // SAFETY: valid stream index from open input.
            let (par, tb) = unsafe {
                (
                    (*input.streams()[vi]).codecpar,
                    (*input.streams()[vi]).time_base,
                )
            };
            let Some(mut bsf) = AnnexbFilter::open(par, tb).unwrap() else {
                continue;
            };

            let mut pkt = crate::decode::Packet::new();
            let read_kf = |input: &mut crate::input::Input, pkt: &mut crate::decode::Packet| {
                pkt.unref();
                while input.read(pkt.as_ptr()).unwrap() {
                    // SAFETY: valid packet read from `input`.
                    let is_kf = unsafe {
                        (*pkt.as_ptr()).stream_index == vi as i32
                            && ((*pkt.as_ptr()).flags & ff::AV_PKT_FLAG_KEY as i32) != 0
                    };
                    if is_kf {
                        return true;
                    }
                    pkt.unref();
                }
                false
            };

            assert!(read_kf(&mut input, &mut pkt), "{file}: first keyframe");
            assert!(
                bsf.accepts_keyframe(pkt.as_ptr()),
                "{file}: accepts first kf"
            );
            if expect_annexb_header {
                bsf.flush();
                bsf.send(pkt.as_ptr()).unwrap();
                let mut emitted = Vec::new();
                bsf.drain(|out| {
                    // SAFETY: valid packet drained from filter.
                    unsafe {
                        let p = &*out.as_ptr();
                        emitted
                            .extend_from_slice(std::slice::from_raw_parts(p.data, p.size as usize));
                    }
                    Ok(())
                })
                .unwrap();
                assert!(emitted.starts_with(&[0, 0, 0, 1]), "{file}: Annex B prefix");
            }

            let zero_pkt = |len: i32| {
                let z = crate::decode::Packet::new();
                // SAFETY: allocates and zeroes `len` payload bytes.
                unsafe {
                    assert_eq!(ff::av_new_packet(z.as_ptr(), len), 0);
                    std::ptr::write_bytes((*z.as_ptr()).data, 0, len as usize);
                    (*z.as_ptr()).flags = ff::AV_PKT_FLAG_KEY as i32;
                }
                z
            };

            let odd = zero_pkt(65);
            if must_error_odd {
                let err = bsf
                    .send(odd.as_ptr())
                    .and_then(|()| bsf.drain(|_| Ok(())))
                    .unwrap_err();
                assert!(err.is_annexb_refused(), "{file}: {err:?}");
                bsf.flush();
            }
            assert!(
                !bsf.accepts_keyframe(odd.as_ptr()),
                "{file}: reject 65B zero"
            );
            let even = zero_pkt(64);
            let err = bsf.send(even.as_ptr()).unwrap_err();
            assert!(err.is_annexb_refused(), "{file}: {err:?}");
            assert!(
                !bsf.accepts_keyframe(even.as_ptr()),
                "{file}: reject 64B zero"
            );

            // A keyframe whose second half lies in a hole: its lengths still
            // add up, so only the zeros inside its NAL units give it away.
            let torn = crate::decode::Packet::new();
            // SAFETY: `torn` references `pkt`'s data, then gets its own
            // writable copy before half of it is zeroed.
            unsafe {
                assert_eq!(ff::av_packet_ref(torn.as_ptr(), pkt.as_ptr()), 0);
                assert_eq!(ff::av_packet_make_writable(torn.as_ptr()), 0);
                let p = &*torn.as_ptr();
                let half = p.size as usize / 2;
                std::ptr::write_bytes(p.data.add(half), 0, p.size as usize - half);
            }
            assert!(
                !bsf.accepts_keyframe(torn.as_ptr()),
                "{file}: reject keyframe with zeroed tail"
            );

            if !read_kf(&mut input, &mut pkt) {
                input.seek(0.0).unwrap();
                assert!(read_kf(&mut input, &mut pkt), "{file}: rewound keyframe");
            }
            assert!(
                bsf.accepts_keyframe(pkt.as_ptr()),
                "{file}: recovers on subsequent good keyframe"
            );
        }
    }
}
