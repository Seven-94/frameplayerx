//! Video decoded by a decoder inside, its pictures reworked here: 3D's eyes
//! paired, or interlaced fields made whole.

use super::open::HwDecode;
use super::owned::Parameters;
use super::{Decoder, Frame, Skip};
use crate::deinterlace::Deinterlacer;
use crate::frame_seq::FrameSeqDecoder;
use crate::mv_hevc::MvHevcDecoder;
use crate::mvc::MvcDecoder;
use crate::nal::NalReader;
use crate::{Error, Result};
use fp_ffmpeg_sys as ff;
use std::sync::Arc;

pub(super) enum Paired {
    /// 3D Blu-ray (MVC).
    Mvc(Box<MvcDecoder>),
    MvHevc(Box<MvHevcDecoder>),
    FrameSequential(Box<FrameSeqDecoder>),
    Deinterlace(Box<Deinterlacer>),
}

impl Paired {
    fn inner(&self) -> &Decoder {
        match self {
            Paired::Mvc(m) => &m.inner,
            Paired::MvHevc(m) => &m.inner,
            Paired::FrameSequential(f) => &f.inner,
            Paired::Deinterlace(d) => &d.inner,
        }
    }

    pub(super) fn inner_mut(&mut self) -> &mut Decoder {
        match self {
            Paired::Mvc(m) => &mut m.inner,
            Paired::MvHevc(m) => &mut m.inner,
            Paired::FrameSequential(f) => &mut f.inner,
            Paired::Deinterlace(d) => &mut d.inner,
        }
    }

    /// What the decoder's name says of it.
    fn what(&self) -> &'static str {
        match self {
            Paired::Mvc(m) if m.two_d.is_some() => "3D Blu-ray as 2D",
            Paired::Mvc(_) => "3D Blu-ray",
            Paired::MvHevc(_) => "MV-HEVC",
            Paired::FrameSequential(_) => "frame sequential 3D",
            Paired::Deinterlace(_) => "deinterlaced",
        }
    }

    pub(super) fn send(&mut self, pkt: *const ff::AVPacket) -> Result<bool> {
        match self {
            Paired::Mvc(m) => m.send(pkt),
            Paired::MvHevc(m) => m.send(pkt),
            Paired::FrameSequential(f) => f.inner.send(pkt),
            Paired::Deinterlace(d) => d.inner.send(pkt),
        }
    }

    pub(super) fn receive(&mut self, frame: &mut Frame) -> Result<Option<bool>> {
        match self {
            Paired::Mvc(m) => m.receive(frame),
            Paired::MvHevc(m) => m.receive(frame),
            Paired::FrameSequential(f) => f.receive(frame),
            Paired::Deinterlace(d) => d.receive(frame),
        }
    }

    /// As [`Decoder::skip_before`], which `skip` is worked out from.
    pub(super) fn skip_before(&mut self, skip: Option<Skip>, target: f64, frame_duration: f64) {
        match self {
            Paired::Mvc(m) => m.skip = skip,
            Paired::MvHevc(m) => m.skip = skip,
            // Half a picture early: the pair showing the target starts with
            // a frame that may be mostly before it.
            Paired::FrameSequential(f) => {
                f.inner
                    .skip_before(target - frame_duration / 2.0, frame_duration);
            }
            // Fields are left out as they come; frames a frame early, as
            // bwdif takes in the frame before the one it makes fields of.
            // `frame_duration` is then a field's.
            Paired::Deinterlace(d) => {
                d.skip = skip;
                d.inner
                    .skip_before(target - 2.0 * frame_duration, 2.0 * frame_duration);
            }
        }
    }

    pub(super) fn flush(&mut self) {
        match self {
            Paired::Mvc(m) => m.flush(),
            Paired::MvHevc(m) => m.flush(),
            Paired::FrameSequential(f) => f.flush(),
            Paired::Deinterlace(d) => d.flush(),
        }
    }
}

/// `par` for the stream its packets are rewritten into, which carries its
/// own headers.
fn rewritten(par: *const ff::AVCodecParameters) -> Result<Parameters> {
    let own = Parameters::copy(par)?;
    // SAFETY: our own copy.
    unsafe {
        let p = own.as_ptr();
        ff::av_freep((&raw mut (*p).extradata).cast());
        (*p).extradata_size = 0;
        (*p).codec_tag = 0;
    }
    Ok(own)
}

impl Decoder {
    fn pairing(paired: Paired, time_base: ff::AVRational) -> Decoder {
        let mut dec = Decoder::empty(time_base);
        dec.origin = paired.inner().origin;
        dec.paired = Some(paired);
        dec.follow_paired();
        dec
    }

    /// A decoder deinterlacing what `inner` decodes, its pictures timed in
    /// fields.
    pub(super) fn open_deinterlaced(inner: Decoder, frames: crate::deinterlace::Frames) -> Decoder {
        let d = Deinterlacer::new(inner, frames);
        let time_base = d.time_base();
        Self::pairing(Paired::Deinterlace(Box::new(d)), time_base)
    }

    /// A decoder pairing a frame sequential stream's eyes, around `inner`.
    pub(super) fn open_frame_sequential(
        inner: Decoder,
        stream: crate::frame_seq::Stream,
        stills: bool,
    ) -> Decoder {
        let time_base = inner.time_base;
        let f = FrameSeqDecoder::new(inner, stream, stills);
        Self::pairing(Paired::FrameSequential(Box::new(f)), time_base)
    }

    /// A decoder of 3D Blu-ray video (MVC): an H.264 decoder of the stream
    /// [`crate::mvc`] rewrites it into, the same size, without extradata.
    pub(super) fn open_mvc(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hw: HwDecode,
        config: &crate::mvc::Config,
    ) -> Result<Decoder> {
        let own = rewritten(par)?;
        // SAFETY: our own copy.
        unsafe {
            (*own.as_ptr()).profile = ff::AV_PROFILE_H264_HIGH as i32;
            (*own.as_ptr()).level = 51;
        }
        let inner = Self::open_with(own.as_ptr(), time_base, hw, crate::v4l2::enabled())?;
        let mvc = MvcDecoder::new(inner, config);
        Ok(Self::pairing(Paired::Mvc(Box::new(mvc)), time_base))
    }

    /// A decoder of MV-HEVC: rewritten into plain HEVC for a decoder opened
    /// as `hw` allows (the hardware decoder first), or where the rewrite
    /// can't take it, FFmpeg's MV-HEVC decoder in software.
    pub(super) fn open_mv_hevc(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hw: HwDecode,
    ) -> Result<Decoder> {
        let own = rewritten(par)?;
        let inner = Self::open_with(own.as_ptr(), time_base, hw, crate::v4l2::enabled())?;
        match MvHevcDecoder::rewrite(inner, par, time_base) {
            Ok(m) => Ok(Self::paired_mv_hevc(m, par, time_base)),
            Err(why) => {
                log::warn!("MV-HEVC: {why}; decoding in software");
                let inner = Self::open_mv_hevc_views(par, time_base, false)?;
                let m = MvHevcDecoder::software(inner, false, Some(why));
                Ok(Self::paired_mv_hevc(m, par, time_base))
            }
        }
    }

    /// A decoder of MV-HEVC in software: FFmpeg's MV-HEVC decoder, pairing
    /// both views (for stills, the base view alone on both sides).
    pub(crate) fn open_mv_hevc_software(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        stills: bool,
    ) -> Result<Decoder> {
        let inner = Self::open_mv_hevc_views(par, time_base, stills)?;
        let m = MvHevcDecoder::software(inner, stills, None);
        Ok(Self::paired_mv_hevc(m, par, time_base))
    }

    /// FFmpeg's HEVC decoder in software, giving every view of MV-HEVC
    /// (for stills, the base view alone).
    pub(crate) fn open_mv_hevc_views(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        stills: bool,
    ) -> Result<Decoder> {
        // SAFETY: lookup returns a static descriptor or null.
        let codec = unsafe { ff::avcodec_find_decoder(ff::AV_CODEC_ID_HEVC) };
        if codec.is_null() {
            return Err(Error::Unsupported("no HEVC decoder".into()));
        }
        let mut inner = Self::try_open(codec, par, time_base, false, stills, !stills)?;
        // SAFETY: par is valid for the call.
        inner.nal = NalReader::new(
            ff::AV_CODEC_ID_HEVC,
            crate::mvc::extradata(unsafe { &*par }),
        );
        Ok(inner)
    }

    fn paired_mv_hevc(
        mut m: MvHevcDecoder,
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
    ) -> Decoder {
        // SAFETY: par is valid for the call.
        m.ipt = crate::dovi::ipt_stream(unsafe { &*par });
        Self::pairing(Paired::MvHevc(Box::new(m)), time_base)
    }

    /// Takes the pairing decoder's inner decoder's name and hardware state
    /// (which change when the hardware decoder fails and software takes
    /// over).
    pub(super) fn follow_paired(&mut self) {
        let Some(paired) = &self.paired else {
            return;
        };
        let inner = paired.inner();
        self.name = format!("{} ({})", inner.name, paired.what());
        self.hardware = inner.hardware;
        self.hardware_error = inner.hardware_error.clone();
        self.hardware_holders = inner.hardware_holders.clone();
        // MV-HEVC the rewrite gave up: why it isn't hardware decoded.
        if let Paired::MvHevc(m) = paired
            && let Some(why) = &m.software_why
        {
            self.hardware_error = Some(Arc::new(Error::Unsupported(why.clone())));
        }
    }
}
