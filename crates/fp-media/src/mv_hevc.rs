//! MV-HEVC: HEVC whose second view is a layer predicted from the base view,
//! as spatial video from iPhones, Vision Pro and PICO headsets is. The
//! Frame's hardware decoder takes plain HEVC alone, so each access unit is
//! rewritten into plain HEVC pictures it decodes ([`rewrite`]); what the
//! rewrite can't take, FFmpeg's MV-HEVC decoder decodes in software. Each
//! base picture and its second view's are put side by side into one picture
//! twice as wide, left eye on the left, which the renderer shows as full
//! side-by-side 3D.

mod copy;
pub(crate) mod rewrite;
#[cfg(test)]
mod samples;
pub(crate) mod syntax;
#[cfg(test)]
mod tests;

use crate::Result;
use crate::decode::{Decoder, Frame, Packet, Skip};
use crate::input::Input;
use crate::mvc::{Bad, side_by_side};
use fp_ffmpeg_sys as ff;
use rewrite::{Rewriter, Slot};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Whether stream `index` of `input` is MV-HEVC with two views FFmpeg
/// decodes: its parameter sets declare more than one layer, and FFmpeg,
/// reading them, offers two views. It offers none for more than two, nor
/// for layers that aren't views, such as HEVC's alpha.
pub(crate) fn stream(input: &Input, index: usize) -> bool {
    let Some(&st) = input.streams().get(index) else {
        return false;
    };
    // SAFETY: the stream and its parameters live as long as the input.
    let par = unsafe { &*(*st).codecpar };
    par.codec_id == ff::AV_CODEC_ID_HEVC
        && layered(crate::mvc::extradata(par))
        && views_offered(par) == 2
}

/// Whether HEVC extradata has a layer above the base: a video parameter set
/// declaring more than one, or a parameter set of one.
fn layered(extradata: &[u8]) -> bool {
    crate::nal::parameter_sets(true, extradata)
        .into_iter()
        .any(|nal| match *nal {
            // vps_max_layers_minus1 straddles the payload's first two bytes;
            // nuh_layer_id the header's.
            [h0, _, b0, b1, ..] if (h0 >> 1) & 0x3f == 32 => b0 & 0x03 != 0 || b1 & 0xf0 != 0,
            [h0, h1, ..] => h0 & 0x01 != 0 || h1 & 0xf8 != 0,
            _ => false,
        })
}

/// How many views FFmpeg's HEVC decoder offers once it has read `par`'s
/// parameter sets.
fn views_offered(par: &ff::AVCodecParameters) -> u32 {
    // SAFETY: a context of our own, opened on a copy of the parameters
    // without decoding anything, and freed before returning.
    unsafe {
        let codec = ff::avcodec_find_decoder(ff::AV_CODEC_ID_HEVC);
        if codec.is_null() {
            return 0;
        }
        let mut ctx = ff::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            return 0;
        }
        let mut views = 0;
        (*ctx).thread_count = 1;
        if ff::avcodec_parameters_to_context(ctx, par) >= 0
            && ff::avcodec_open2(ctx, codec, std::ptr::null_mut()) >= 0
            && ff::av_opt_get_array_size(
                ctx.cast(),
                c"view_ids_available".as_ptr(),
                ff::AV_OPT_SEARCH_CHILDREN as i32,
                &mut views,
            ) < 0
        {
            views = 0;
        }
        ff::avcodec_free_context(&mut ctx);
        views
    }
}

/// The view a decoded picture belongs to.
fn view_id(frame: &Frame) -> Option<i32> {
    // SAFETY: a decoded frame; view ID side data holds one int.
    unsafe {
        let sd = ff::av_frame_get_side_data(frame.as_ptr(), ff::AV_FRAME_DATA_VIEW_ID);
        (!sd.is_null() && (*sd).size >= size_of::<i32>()).then(|| *(*sd).data.cast::<i32>())
    }
}

/// Whether a decoded picture is marked as the right eye's (by the stream's
/// 3D reference displays message).
fn right_eye(frame: &Frame) -> bool {
    // SAFETY: a decoded frame; stereo 3D side data holds an AVStereo3D.
    unsafe {
        let sd = ff::av_frame_get_side_data(frame.as_ptr(), ff::AV_FRAME_DATA_STEREO3D);
        !sd.is_null()
            && (*sd).size >= size_of::<ff::AVStereo3D>()
            && (*(*sd).data.cast::<ff::AVStereo3D>()).view == ff::AV_STEREO3D_VIEW_RIGHT
    }
}

/// A decoded picture's time: its packet's, which both views share.
fn time(frame: &Frame) -> i64 {
    // SAFETY: a decoded frame.
    unsafe {
        let f = &*frame.as_ptr();
        if f.pts == ff::AV_NOPTS_VALUE {
            f.best_effort_timestamp
        } else {
            f.pts
        }
    }
}

/// What a merged picture is, by the tag it is decoded under.
#[derive(Clone, Debug)]
struct Tag {
    pts: i64,
    duration: i64,
    au: u64,
    /// Coded video sequence and picture order count: display order.
    order: (u32, i32),
    slot: Slot,
    /// The access unit's Dolby Vision RPU, after its NAL unit header.
    rpu: Option<std::sync::Arc<[u8]>>,
}

/// A copy of a stream's codec parameters.
struct Params(*mut ff::AVCodecParameters);

impl Params {
    fn copy(par: *const ff::AVCodecParameters) -> Result<Params> {
        // SAFETY: a fresh allocation the copy is made into, freed on failure.
        unsafe {
            let mut p = ff::avcodec_parameters_alloc();
            if p.is_null() || ff::avcodec_parameters_copy(p, par) < 0 {
                ff::avcodec_parameters_free(&mut p);
                return Err(crate::Error::Unsupported("codec parameters copy".into()));
            }
            Ok(Params(p))
        }
    }
}

impl Drop for Params {
    fn drop(&mut self) {
        // SAFETY: ours, allocated by avcodec_parameters_alloc.
        unsafe { ff::avcodec_parameters_free(&mut self.0) };
    }
}

/// The rewrite into one plain HEVC stream ([`rewrite`]) and what pairs the
/// views it decodes to.
struct Merged {
    rewriter: Rewriter,
    length_size: usize,
    tags: HashMap<i64, Tag>,
    next_tag: i64,
    aus: u64,
    cvs: u32,
    last_poc: i32,
    /// A base picture waiting for its second view.
    left: Option<(Frame, Tag)>,
    /// Pairs in decoding order, waiting their turn in display order.
    ready: BTreeMap<(u32, i32), (Frame, Tag)>,
    /// The stream's packets from the keyframe before the oldest frame not
    /// yet shown, with their times and whether each is a keyframe, to
    /// decode again in software when the rewrite gives up.
    history: VecDeque<(i64, bool, Packet)>,
    /// The stream's codec parameters and time base, for that.
    par: Params,
    time_base: ff::AVRational,
}

impl Merged {
    /// Puts a base picture and its second view (None: the base picture on
    /// both sides) side by side, left eye on the left, to wait its turn.
    fn pair(&mut self, base: Frame, second: Option<Frame>, tag: Tag) -> Result<()> {
        let mut out = Frame::new();
        let second = second.as_ref().unwrap_or(&base);
        if self.rewriter.base_is_right() {
            put_side_by_side(&mut out, second, &base)?;
        } else {
            put_side_by_side(&mut out, &base, second)?;
        }
        self.ready.insert(tag.order, (out, tag));
        Ok(())
    }
}

/// Decodes MV-HEVC: rewritten into plain HEVC for `inner`, the hardware
/// decoder where it can, or by FFmpeg's MV-HEVC decoder in software; pairs
/// the views into side-by-side frames, left eye on the left.
pub(crate) struct MvHevcDecoder {
    pub(crate) inner: Decoder,
    /// None: decoding in software.
    merged: Option<Box<Merged>>,
    /// Why the rewrite gave up, when it did.
    pub(crate) software_why: Option<String>,
    /// Decoding the base view's keyframes alone, for pictures of the video.
    stills: bool,
    /// Packets `inner` hasn't taken yet.
    queue: VecDeque<Packet>,
    /// In software: a base picture waiting for its second view.
    base: Option<Frame>,
    /// The times of the frames shown of the packets in the history; after
    /// going to software, those aren't shown again.
    shown: HashSet<i64>,
    scratch: Frame,
    pub(crate) skip: Option<Skip>,
    /// The stream is Dolby Vision IPT-PQ-c2: frames with an RPU are marked
    /// so, which its colour fields needn't say.
    pub(crate) ipt: bool,
}

impl MvHevcDecoder {
    /// Rewrites stream `par` for `inner`, a plain HEVC decoder opened for
    /// the merged stream (Annex B, no extradata). An error: the rewrite
    /// can't take the stream's parameter sets.
    pub(crate) fn rewrite(
        inner: Decoder,
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
    ) -> std::result::Result<MvHevcDecoder, String> {
        // SAFETY: par is valid for the call.
        let extradata = crate::mvc::extradata(unsafe { &*par });
        let mut rewriter = Rewriter::new();
        for nal in crate::nal::parameter_sets(true, extradata) {
            if let Err(Bad::Unsupported(why)) = rewriter.parameter_set(nal) {
                return Err(why);
            }
        }
        let length_size = match *extradata {
            [1, ..] if extradata.len() > 22 => usize::from(extradata[21] & 3) + 1,
            _ => 0,
        };
        let par = Params::copy(par).map_err(|e| e.to_string())?;
        Ok(MvHevcDecoder {
            merged: Some(Box::new(Merged {
                rewriter,
                length_size,
                tags: HashMap::new(),
                next_tag: 0,
                aus: 0,
                cvs: 0,
                last_poc: i32::MIN,
                left: None,
                ready: BTreeMap::new(),
                history: VecDeque::new(),
                par,
                time_base,
            })),
            ..MvHevcDecoder::software(inner, false, None)
        })
    }

    /// Pairs the views `inner`, FFmpeg's MV-HEVC decoder, gives (for
    /// `stills`, the base view's keyframes alone).
    pub(crate) fn software(inner: Decoder, stills: bool, why: Option<String>) -> MvHevcDecoder {
        MvHevcDecoder {
            inner,
            merged: None,
            software_why: why,
            stills,
            queue: VecDeque::new(),
            base: None,
            shown: HashSet::new(),
            scratch: Frame::new(),
            skip: None,
            ipt: false,
        }
    }

    /// Hands queued packets to the decoder; false when it is full.
    fn send_queued(&mut self) -> Result<bool> {
        while let Some(p) = self.queue.front() {
            if !self.inner.send(p.as_ptr())? {
                return Ok(false);
            }
            self.queue.pop_front();
        }
        Ok(true)
    }

    /// Sends a packet (null: the end), as [`Decoder::send`].
    pub(crate) fn send(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        if !self.send_queued()? {
            return Ok(false);
        }
        let Some(m) = self.merged.as_mut() else {
            return self.inner.send(pkt);
        };
        if pkt.is_null() {
            return self.inner.send(pkt);
        }
        // SAFETY: a valid packet holding `size` bytes at `data`.
        let (data, pts, duration, key) = unsafe {
            let p = &*pkt;
            let data = if p.data.is_null() {
                &[][..]
            } else {
                std::slice::from_raw_parts(p.data, p.size.max(0) as usize)
            };
            let pts = if p.pts == ff::AV_NOPTS_VALUE {
                p.dts
            } else {
                p.pts
            };
            (
                data,
                pts,
                p.duration,
                p.flags & ff::AV_PKT_FLAG_KEY as i32 != 0,
            )
        };
        let copy = Packet::new();
        // SAFETY: adds a reference to the caller's packet.
        if unsafe { ff::av_packet_ref(copy.as_ptr(), pkt) } >= 0 {
            m.history.push_back((pts, key, copy));
        }
        // What can't be needed again: before the last keyframe up to the
        // oldest packet whose frame isn't shown (or a long run of them).
        let oldest = m
            .history
            .iter()
            .position(|(t, _, _)| !self.shown.contains(t))
            .unwrap_or(m.history.len());
        let keep = m
            .history
            .iter()
            .enumerate()
            .take(oldest + 1)
            .filter(|(i, (_, key, _))| *key || m.history.len() - i > 600)
            .map(|(i, _)| i)
            .next_back()
            .unwrap_or(0);
        for (t, _, _) in m.history.drain(..keep) {
            self.shown.remove(&t);
        }
        let au = m.aus;
        m.aus += 1;
        let nals: Vec<&[u8]> = crate::nal::units(data, m.length_size).collect();
        let rpu: Option<std::sync::Arc<[u8]>> =
            crate::dovi::rpu_in(nals.iter().copied()).map(Into::into);
        match m.rewriter.access_unit(nals) {
            Ok(pictures) => {
                for p in pictures {
                    if p.slot == Slot::Base {
                        if p.key && p.poc <= m.last_poc {
                            m.cvs += 1;
                        }
                        m.last_poc = p.poc;
                    }
                    let tag = Tag {
                        pts,
                        duration,
                        au,
                        order: (m.cvs, p.poc),
                        slot: p.slot,
                        rpu: rpu.clone(),
                    };
                    let t = m.next_tag;
                    m.next_tag += 1;
                    m.tags.insert(t, tag);
                    if m.tags.len() > 512 {
                        m.tags.retain(|&k, _| k > t - 256);
                    }
                    self.queue.push_back(tagged(&p.data, t, duration, p.key)?);
                }
            }
            Err(Bad::Broken(why)) => {
                log::debug!("MV-HEVC: {why}; starting again at the next keyframe");
                m.rewriter.restart();
            }
            Err(Bad::Unsupported(why)) => {
                log::warn!("MV-HEVC: {why}; decoding in software");
                self.go_software(why)?;
                return Ok(true);
            }
        }
        self.send_queued()?;
        Ok(true)
    }

    /// Gives up the rewrite: FFmpeg's MV-HEVC decoder takes over from the
    /// last keyframe, the frames already shown left out.
    fn go_software(&mut self, why: String) -> Result<()> {
        let Some(m) = self.merged.take() else {
            return Ok(());
        };
        self.inner = Decoder::open_mv_hevc_views(m.par.0, m.time_base, false)?;
        self.software_why = Some(why);
        self.queue = m.history.into_iter().map(|(_, _, p)| p).collect();
        Ok(())
    }

    /// Receives a side-by-side frame, as [`Decoder::receive`].
    pub(crate) fn receive(&mut self, frame: &mut Frame) -> Result<Option<bool>> {
        loop {
            self.send_queued()?;
            if self.merged.is_none() {
                return self.receive_software(frame);
            }
            let reorder = self.merged.as_ref().map_or(0, |m| m.rewriter.reorder) as usize;
            match self.inner.receive(&mut self.scratch)? {
                None => return Ok(None),
                Some(false) => {
                    // The end: what waits goes out, in display order.
                    let m = self.merged.as_mut().expect("merged");
                    if let Some((lone, tag)) = m.left.take() {
                        m.pair(lone, None, tag)?;
                    }
                    let Some((_, (f, tag))) = m.ready.pop_first() else {
                        return Ok(Some(false));
                    };
                    if self.show(frame, &f, None, tag)? {
                        return Ok(Some(true));
                    }
                    continue;
                }
                Some(true) => {}
            }
            // SAFETY: a decoded frame.
            let t = unsafe { (*self.scratch.as_ptr()).pts };
            let decoded = Frame(self.scratch.take_raw());
            let m = self.merged.as_mut().expect("merged");
            let Some(tag) = m.tags.remove(&t) else {
                continue;
            };
            match tag.slot {
                Slot::Copy => {}
                Slot::Base => {
                    if let Some((lone, ltag)) = m.left.replace((decoded, tag)) {
                        m.pair(lone, None, ltag)?;
                    }
                }
                Slot::Second => match m.left.take() {
                    Some((base, btag)) if btag.au == tag.au => {
                        m.pair(base, Some(decoded), btag)?;
                    }
                    other => m.left = other,
                },
            }
            if m.ready.len() > reorder
                && let Some((_, (f, tag))) = m.ready.pop_first()
                && self.show(frame, &f, None, tag)?
            {
                return Ok(Some(true));
            }
        }
    }

    /// FFmpeg's MV-HEVC decoder gives each base picture, then its second
    /// view's, in display order.
    fn receive_software(&mut self, frame: &mut Frame) -> Result<Option<bool>> {
        loop {
            match self.inner.receive(&mut self.scratch)? {
                None => return Ok(None),
                Some(false) => {
                    // The end: a base picture still waiting goes out alone.
                    if let Some(lone) = self.base.take() {
                        let tag = software_tag(&lone);
                        if self.show(frame, &lone, Some(&lone), tag)? {
                            return Ok(Some(true));
                        }
                    }
                    return Ok(Some(false));
                }
                Some(true) => {}
            }
            let decoded = Frame(self.scratch.take_raw());
            if self.stills {
                let tag = software_tag(&decoded);
                self.show(frame, &decoded, Some(&decoded), tag)?;
                return Ok(Some(true));
            }
            match self.base.take() {
                Some(base)
                    if view_id(&base) != view_id(&decoded) && time(&base) == time(&decoded) =>
                {
                    // The base view is the left eye unless marked otherwise.
                    let tag = software_tag(&base);
                    let shown = if right_eye(&base) {
                        self.show(frame, &decoded, Some(&base), tag)?
                    } else {
                        self.show(frame, &base, Some(&decoded), tag)?
                    };
                    if shown {
                        return Ok(Some(true));
                    }
                }
                // A picture whose other view never came goes out alone.
                Some(lone) => {
                    self.base = Some(decoded);
                    let tag = software_tag(&lone);
                    if self.show(frame, &lone, Some(&lone), tag)? {
                        return Ok(Some(true));
                    }
                }
                None => self.base = Some(decoded),
            }
        }
    }

    /// Puts out a frame timed as `tag`: `left` already side by side (no
    /// `right`), or `left` and `right` put side by side. False when a
    /// precise seek, or a frame shown before going to software, leaves it
    /// out.
    fn show(
        &mut self,
        out: &mut Frame,
        left: &Frame,
        right: Option<&Frame>,
        tag: Tag,
    ) -> Result<bool> {
        if let Some(s) = self.skip {
            if s.drops(tag.pts, tag.duration) {
                return Ok(false);
            }
            self.skip = None;
        }
        if self.merged.is_none() && self.shown.remove(&tag.pts) {
            return Ok(false);
        }
        match right {
            Some(right) => put_side_by_side(out, left, right)?,
            // SAFETY: both frames are ours; out takes left's reference.
            None => unsafe {
                ff::av_frame_unref(out.as_ptr());
                ff::av_frame_ref(out.as_ptr(), left.as_ptr());
            },
        }
        // SAFETY: out is ours.
        unsafe {
            let o = &mut *out.as_ptr();
            o.pts = tag.pts;
            o.best_effort_timestamp = tag.pts;
            o.duration = tag.duration;
            if let Some(rpu) = &tag.rpu {
                crate::dovi::attach(o, rpu);
                if self.ipt {
                    o.colorspace = ff::AVCOL_SPC_IPT_C2;
                }
            }
        }
        if self.merged.is_some() {
            self.shown.insert(tag.pts);
        }
        Ok(true)
    }

    pub(crate) fn flush(&mut self) {
        self.inner.flush();
        self.queue.clear();
        self.base = None;
        self.shown.clear();
        self.skip = None;
        if let Some(m) = self.merged.as_mut() {
            m.rewriter.restart();
            m.tags.clear();
            m.left = None;
            m.ready.clear();
            m.history.clear();
        }
    }
}

/// A decoded frame's time, for a frame FFmpeg's MV-HEVC decoder gave.
/// A frame FFmpeg decoded, with its RPU: the base view's goes with the
/// pair, whichever eye is put on the left.
fn software_tag(frame: &Frame) -> Tag {
    // SAFETY: a decoded frame.
    let f = unsafe { &*frame.as_ptr() };
    Tag {
        pts: time(frame),
        duration: f.duration,
        au: 0,
        order: (0, 0),
        slot: Slot::Base,
        rpu: crate::dovi::rpu_of(f),
    }
}

/// A packet of `data`, tagged `pts` for the decoder.
fn tagged(data: &[u8], pts: i64, duration: i64, key: bool) -> Result<Packet> {
    let pkt = Packet::new();
    // SAFETY: a fresh packet given a buffer of data's size, filled.
    unsafe {
        let p = pkt.as_ptr();
        crate::check(ff::av_new_packet(p, data.len() as i32), "MV-HEVC packet")?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), (*p).data, data.len());
        (*p).pts = pts;
        (*p).dts = pts;
        (*p).duration = duration;
        if key {
            (*p).flags |= ff::AV_PKT_FLAG_KEY as i32;
        }
    }
    Ok(pkt)
}

/// Puts `left` and `right` side by side into `out`; views of different
/// sizes (which FFmpeg doesn't decode together) as `left` on both sides.
/// The hardware decoder's 10-bit pictures (Q10C), which only the GPU reads,
/// are paired as they are, for the GPU to put side by side.
fn put_side_by_side(out: &mut Frame, left: &Frame, right: &Frame) -> Result<()> {
    // SAFETY: decoded frames of the same stream; out is ours to fill.
    unsafe {
        let (l, r) = (&*left.as_ptr(), &*right.as_ptr());
        let right = if (l.width, l.height, l.format) == (r.width, r.height, r.format) {
            right
        } else {
            left
        };
        if l.format == crate::frame::PIX_FMT_Q10C {
            return crate::frame::set_q10c_pair(out.as_ptr(), left.as_ptr(), right.as_ptr());
        }
        side_by_side(out.as_ptr(), left.as_ptr(), right.as_ptr())
    }
}
