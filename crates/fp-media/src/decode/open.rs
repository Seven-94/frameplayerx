//! Opening a decoder: the ways of decoding a stream, tried the best first.

use super::on_gpu::{self, Way};
use super::owned::Parameters;
use super::rpus::Rpus;
use super::wrapper::Wrapper;
use super::{Decoder, HW_SESSIONS, hevc_10bit_hardware};
use crate::input::Input;
use crate::nal::NalReader;
use crate::{Error, Result, check};
use fp_ffmpeg_sys as ff;
use std::ffi::{CStr, CString};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Hardware decoding preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HwDecode {
    /// The hardware decoder when it takes the codec, else software.
    #[default]
    Auto,
    Off,
    /// Software, on one thread, keyframes only and without in-loop
    /// filtering: stills for thumbnails, cheap in the background while the
    /// library is browsed.
    Stills,
}

/// FFmpeg's V4L2 decoder for a codec. The Frame's decoder also takes VP9, but
/// its VP9 sessions can bring the firmware down (ValveSoftware/SteamOS#2865).
fn v4l2_name(codec: ff::AVCodecID) -> Option<&'static CStr> {
    match codec {
        ff::AV_CODEC_ID_HEVC => Some(c"hevc_v4l2m2m"),
        ff::AV_CODEC_ID_H264 => Some(c"h264_v4l2m2m"),
        _ => None,
    }
}

/// One way of decoding a stream, in the order [`candidates`] tries them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Candidate {
    /// Our own V4L2 decoder ([`crate::v4l2`]).
    NativeV4l2,
    /// An FFmpeg decoder by name, on a PC's GPU (`on_gpu`).
    Gpu(Way, &'static CStr),
    /// An FFmpeg decoder by name, and whether it is hardware.
    Named(&'static CStr, bool),
    /// FFmpeg's default decoder for the codec (software).
    Default,
}

/// Decoders to try for a stream: the native V4L2 path, FFmpeg's V4L2
/// wrapper, dav1d for AV1, then FFmpeg's default software decoder.
/// `ten_bit_q10c`: whether 10-bit HEVC and AV1 may use the native path
/// ([`hevc_10bit_hardware`]); FFmpeg's wrapper only gets 8-bit streams, as
/// it would ask for NV12, which the decoder fills with clamped samples.
/// `interlaced`: coded as fields ([`crate::info::interlaced`]), which the
/// hardware decoder doesn't take for H.264: FFmpeg's wrapper is refused
/// every packet of 1080i, and the native path gives up after seconds.
fn candidates(
    video: bool,
    codec: ff::AVCodecID,
    format: ff::AVPixelFormat,
    hw: HwDecode,
    native: bool,
    ten_bit_q10c: bool,
    interlaced: bool,
) -> Vec<Candidate> {
    let mut c = Vec::new();
    let hw = if hw == HwDecode::Stills || (interlaced && codec == ff::AV_CODEC_ID_H264) {
        HwDecode::Off
    } else {
        hw
    };
    let eight_bit = matches!(
        format,
        ff::AV_PIX_FMT_NONE | ff::AV_PIX_FMT_YUV420P | ff::AV_PIX_FMT_YUVJ420P
    );
    if video && hw == HwDecode::Auto && eight_bit {
        if native && crate::v4l2::Codec::from_ffmpeg(codec).is_some() {
            c.push(Candidate::NativeV4l2);
        }
        if let Some(n) = v4l2_name(codec) {
            c.push(Candidate::Named(n, true));
        }
    }
    if video
        && hw == HwDecode::Auto
        && native
        && ten_bit_q10c
        && matches!(codec, ff::AV_CODEC_ID_HEVC | ff::AV_CODEC_ID_AV1)
        && format == ff::AV_PIX_FMT_YUV420P10LE
    {
        c.push(Candidate::NativeV4l2);
    }
    if codec == ff::AV_CODEC_ID_AV1 {
        c.push(Candidate::Named(c"libdav1d", false));
    }
    c.push(Candidate::Default);
    c
}

/// Runs `f` with the calling thread allowed on every CPU, so the threads it
/// starts inherit that: a software decoder sizes its pool from the CPUs it
/// may use and starts its workers when opened. Steam launches games on the
/// Frame's five big cores only (`STEAM_LAUNCH_WRAPPER_AFFINITY_LIST=0xf8`),
/// where 8K60 AV1 decodes at 61 fps with nothing else running and falls
/// behind once the compositor and renderer share them; the other three add
/// ~7%. SteamVR's tracking there runs at nice -10, so it still comes first.
pub(crate) fn on_all_cpus<T>(f: impl FnOnce() -> T) -> T {
    #[cfg(target_os = "linux")]
    // SAFETY: plain affinity calls on the calling thread with owned sets.
    unsafe {
        let size = size_of::<libc::cpu_set_t>();
        let mut old: libc::cpu_set_t = std::mem::zeroed();
        if libc::sched_getaffinity(0, size, &mut old) == 0 {
            let mut all: libc::cpu_set_t = std::mem::zeroed();
            let cpus = libc::sysconf(libc::_SC_NPROCESSORS_CONF).clamp(1, 1024) as usize;
            for cpu in 0..cpus {
                libc::CPU_SET(cpu, &mut all);
            }
            if libc::sched_setaffinity(0, size, &all) == 0 {
                let r = f();
                libc::sched_setaffinity(0, size, &old);
                return r;
            }
        }
    }
    f()
}

impl Decoder {
    /// Opens a decoder for stream `index` of `input`. Video tries the
    /// hardware decoders first when `hw` allows, and AV1 uses dav1d in
    /// software. Video to deinterlace decodes in software, as bwdif takes
    /// pictures in memory; stills aren't deinterlaced, being keyframes
    /// alone with no fields around them.
    pub(crate) fn open(input: &Input, index: usize, hw: HwDecode) -> Result<Decoder> {
        let stream = input.streams()[index];
        // SAFETY: stream belongs to an open input.
        let (par, time_base) = unsafe { ((*stream).codecpar, (*stream).time_base) };
        if let Some(config) = crate::mvc::stream_config(input, index) {
            let mut dec = Self::open_mvc(par, time_base, hw, &config)?;
            dec.origin = input.origin();
            return Ok(dec);
        }
        if crate::mv_hevc::stream(input, index) {
            let mut dec = if hw == HwDecode::Stills {
                Self::open_mv_hevc_software(par, time_base, true)?
            } else {
                Self::open_mv_hevc(par, time_base, hw)?
            };
            dec.origin = input.origin();
            return Ok(dec);
        }
        let deinterlace = (hw != HwDecode::Stills)
            .then(|| crate::deinterlace::wanted(input, index))
            .flatten();
        let decode_hw = if deinterlace.is_some() {
            HwDecode::Off
        } else {
            hw
        };
        let mut dec = Self::open_with(par, time_base, decode_hw, crate::v4l2::enabled())?;
        dec.origin = input.origin();
        // SAFETY: as above.
        let par = unsafe { &*par };
        dec.nal = NalReader::new(par.codec_id, crate::mvc::extradata(par));
        dec.rpus = Rpus::of(par, dec.nal.as_ref());
        if let Some(stream) = crate::frame_seq::stream(input, index) {
            return Ok(Self::open_frame_sequential(
                dec,
                stream,
                hw == HwDecode::Stills,
            ));
        }
        if let Some(frames) = deinterlace {
            return Ok(Self::open_deinterlaced(dec, frames));
        }
        Ok(dec)
    }

    pub(crate) fn open_with(
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hw: HwDecode,
        native: bool,
    ) -> Result<Decoder> {
        // SAFETY: par is valid for the call.
        let (codec_id, kind, format) =
            unsafe { ((*par).codec_id, (*par).codec_type, (*par).format) };
        // Those that didn't open, and whether they were hardware.
        let mut failed = Vec::new();
        let video = kind == ff::AVMEDIA_TYPE_VIDEO;
        // SAFETY: as above.
        let interlaced = video && crate::info::interlaced(unsafe { &*par });
        let mut ways = candidates(
            video,
            codec_id,
            format,
            hw,
            native,
            hevc_10bit_hardware(),
            interlaced,
        );
        if video && hw == HwDecode::Auto && !(interlaced && codec_id == ff::AV_CODEC_ID_H264) {
            let (gpu, name) = on_gpu::ways(codec_id);
            ways.splice(0..0, gpu.iter().map(|&way| Candidate::Gpu(way, name)));
        }
        for cand in ways {
            let hardware = !matches!(cand, Candidate::Named(_, false) | Candidate::Default);
            let r = match cand {
                Candidate::NativeV4l2 => Self::open_native(par, time_base, hw),
                Candidate::Gpu(way, name) => Self::open_on_gpu(way, name, par, time_base),
                // FFmpeg's V4L2 decoders; a PC's video devices are webcams.
                Candidate::Named(_, true) if fp_core::on_a_pc() => continue,
                Candidate::Named(name, hardware) => {
                    // SAFETY: lookup returns a static descriptor or null.
                    let c = unsafe { ff::avcodec_find_decoder_by_name(name.as_ptr()) };
                    if c.is_null() {
                        continue;
                    }
                    Self::try_open(c, par, time_base, hardware, hw == HwDecode::Stills, false)
                        .and_then(|mut d| {
                            if hardware {
                                d.wrapper = Some(Box::new(Wrapper::new(par)?));
                            }
                            Ok(d)
                        })
                }
                Candidate::Default => {
                    // SAFETY: as above.
                    let c = unsafe { ff::avcodec_find_decoder(codec_id) };
                    if c.is_null() {
                        continue;
                    }
                    Self::try_open(c, par, time_base, false, hw == HwDecode::Stills, false)
                }
            };
            match r {
                Ok(mut d) => {
                    // The first hardware failure says most (the wrapper
                    // tried next fails the same way, less clearly).
                    if let Some((_, why)) = failed.into_iter().find(|(hardware, _)| *hardware) {
                        let holders = match &why {
                            Error::HardwareBusy(_, holders) => holders.clone(),
                            _ => Default::default(),
                        };
                        d.set_hardware_error(Arc::new(why), holders);
                    }
                    return Ok(d);
                }
                Err(e) => {
                    log::info!("decoder unavailable: {e}");
                    failed.push((hardware, e));
                }
            }
        }
        Err(failed.pop().map_or_else(
            || Error::Unsupported(format!("no decoder for codec id {codec_id}")),
            |(_, e)| e,
        ))
    }

    /// Opens `codec`; `all_views`: an HEVC decoder gives every view of
    /// MV-HEVC, not the base view alone.
    pub(super) fn try_open(
        codec: *const ff::AVCodec,
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hardware: bool,
        stills: bool,
        all_views: bool,
    ) -> Result<Decoder> {
        Self::try_open_with(codec, par, time_base, hardware, stills, all_views, |_| {
            Ok(())
        })
    }

    /// [`Decoder::try_open`], with `prepare` run on the context before it
    /// opens.
    pub(super) fn try_open_with(
        codec: *const ff::AVCodec,
        par: *const ff::AVCodecParameters,
        time_base: ff::AVRational,
        hardware: bool,
        stills: bool,
        all_views: bool,
        prepare: impl FnOnce(*mut ff::AVCodecContext) -> Result<()>,
    ) -> Result<Decoder> {
        // SAFETY: standard decoder setup; ctx freed by Decoder::drop or here.
        unsafe {
            let name = CStr::from_ptr((*codec).name).to_string_lossy().into_owned();
            let ctx = ff::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(Error::Unsupported("avcodec_alloc_context3".into()));
            }
            let mut dec = Decoder::empty(time_base);
            dec.ctx = ctx;
            dec.name = name;
            dec.hardware = hardware;
            if hardware {
                HW_SESSIONS.fetch_add(1, Ordering::Relaxed); // until Drop
            }
            check(
                ff::avcodec_parameters_to_context(ctx, par),
                "decoder parameters",
            )?;
            (*ctx).pkt_timebase = time_base;
            prepare(ctx)?;
            if stills {
                // Only keyframes (the first picture after a seek is one),
                // skipping the rest unparsed past their headers, and no
                // deblocking: invisible once scaled down to a thumbnail.
                // Interlaced streams can code each picture as two separate
                // field packets whose second field is a P-field predicting
                // from the first I-field, so AVDISCARD_NONINTRA would drop
                // the second field and leave every picture incomplete. They
                // skip only B-pictures, which no field pair needs, and which
                // after a seek into an open GOP refer to pictures before it.
                // One thread: frame threads would hold back pictures to
                // decode several at once, for nothing here.
                (*ctx).thread_count = 1;
                (*ctx).skip_frame = if crate::info::interlaced(&*par) {
                    ff::AVDISCARD_BIDIR
                } else {
                    ff::AVDISCARD_NONINTRA
                };
                (*ctx).skip_loop_filter = ff::AVDISCARD_ALL;
                (*ctx).flags2 |= ff::AV_CODEC_FLAG2_FAST as i32;
            } else if !hardware {
                (*ctx).thread_count = 0; // auto
                (*ctx).thread_type = (ff::FF_THREAD_FRAME | ff::FF_THREAD_SLICE) as i32;
            }
            let mut opts: *mut ff::AVDictionary = std::ptr::null_mut();
            if hardware {
                // An 8K capture buffer is 48 MiB and the player's frame queue
                // holds its own copies, so a few beyond the driver's minimum
                // are enough (24 used to exhaust the decoder's memory).
                let k = CString::new("num_capture_buffers").unwrap_or_default();
                let v = CString::new("8").unwrap_or_default();
                ff::av_dict_set(&mut opts, k.as_ptr(), v.as_ptr(), 0);
            }
            if all_views {
                ff::av_dict_set(&mut opts, c"view_ids".as_ptr(), c"-1".as_ptr(), 0);
            }
            let video = (*par).codec_type == ff::AVMEDIA_TYPE_VIDEO;
            let r = if video && !hardware && !stills {
                on_all_cpus(|| ff::avcodec_open2(ctx, codec, &mut opts))
            } else {
                ff::avcodec_open2(ctx, codec, &mut opts)
            };
            ff::av_dict_free(&mut opts);
            check(
                r,
                if hardware {
                    "open hardware decoder"
                } else {
                    "open decoder"
                },
            )?;
            Ok(dec)
        }
    }

    /// Starts a sound decoder over, for a part of a stream encoded in another
    /// way: FFmpeg's AAC decoder keeps to the sample rate it met first.
    pub(crate) fn renew(&mut self) -> Result<()> {
        let par = Parameters::of_context(self.ctx)?;
        let mut opened = Self::open_with(par.as_ptr(), self.time_base, HwDecode::Off, false)?;
        opened.origin = self.origin;
        *self = opened;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_order_and_fallbacks() {
        use Candidate::*;
        let hevc = ff::AV_CODEC_ID_HEVC;
        let yuv420 = ff::AV_PIX_FMT_YUV420P;
        let yuv420p10 = ff::AV_PIX_FMT_YUV420P10LE;
        let auto = HwDecode::Auto;
        assert_eq!(
            candidates(true, hevc, yuv420, auto, true, false, false),
            vec![NativeV4l2, Named(c"hevc_v4l2m2m", true), Default]
        );
        // 10-bit HEVC: the native decoder (Q10C) when the renderer shows it,
        // never FFmpeg's wrapper.
        assert_eq!(
            candidates(true, hevc, yuv420p10, auto, true, false, false),
            vec![Default]
        );
        assert_eq!(
            candidates(true, hevc, yuv420p10, auto, true, true, false),
            vec![NativeV4l2, Default]
        );
        assert_eq!(
            candidates(true, hevc, yuv420p10, auto, false, true, false),
            vec![Default]
        );
        assert_eq!(
            candidates(true, hevc, yuv420p10, HwDecode::Off, true, true, false),
            vec![Default]
        );
        let h264 = ff::AV_CODEC_ID_H264;
        assert_eq!(
            candidates(true, h264, yuv420p10, auto, true, true, false),
            vec![Default]
        );
        // After the native decoder fails (or with it disabled).
        assert_eq!(
            candidates(true, hevc, yuv420, auto, false, false, false),
            vec![Named(c"hevc_v4l2m2m", true), Default]
        );
        assert_eq!(
            candidates(true, h264, yuv420, auto, true, false, false)[0],
            NativeV4l2
        );
        // Interlaced H.264 (1080i): software only.
        assert_eq!(
            candidates(true, h264, yuv420, auto, true, false, true),
            vec![Default]
        );
        assert_eq!(
            candidates(true, hevc, yuv420, HwDecode::Off, true, false, false),
            vec![Default]
        );
        // Only HEVC and H.264 have a hardware path.
        for codec in [
            ff::AV_CODEC_ID_VP9,
            ff::AV_CODEC_ID_VP8,
            ff::AV_CODEC_ID_MPEG4,
        ] {
            assert_eq!(
                candidates(true, codec, yuv420, auto, true, false, false),
                vec![Default]
            );
        }
        assert_eq!(
            candidates(true, ff::AV_CODEC_ID_AV1, yuv420, auto, true, false, false),
            vec![NativeV4l2, Named(c"libdav1d", false), Default]
        );
        assert_eq!(
            candidates(true, ff::AV_CODEC_ID_AV1, yuv420, auto, false, false, false),
            vec![Named(c"libdav1d", false), Default]
        );
        assert_eq!(
            candidates(
                true,
                ff::AV_CODEC_ID_AV1,
                yuv420p10,
                auto,
                true,
                true,
                false
            ),
            vec![NativeV4l2, Named(c"libdav1d", false), Default]
        );
        assert_eq!(
            candidates(
                true,
                ff::AV_CODEC_ID_AV1,
                yuv420p10,
                auto,
                true,
                false,
                false
            ),
            vec![Named(c"libdav1d", false), Default]
        );
        let aac = ff::AV_CODEC_ID_AAC;
        assert_eq!(
            candidates(false, aac, ff::AV_PIX_FMT_NONE, auto, true, false, false),
            vec![Default]
        );
    }
}
