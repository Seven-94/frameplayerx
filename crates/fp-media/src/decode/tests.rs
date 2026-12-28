use super::*;
use crate::frame::{FrameConverter, PixelLayout};
use crate::input::Input;
use fp_core::ByteSource;
use fp_core::source::FileSource;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Software: what no hardware decoder leaves on the machines these tests
/// run on, except on Windows, where the GPU may have one.
const SOFTWARE: HwDecode = if cfg!(windows) {
    HwDecode::Off
} else {
    HwDecode::Auto
};

fn decode_all(name: &str, max: usize) -> (String, Vec<crate::VideoFrame>) {
    decode_all_with(name, max, SOFTWARE)
}

fn decode_all_with(name: &str, max: usize, hw: HwDecode) -> (String, Vec<crate::VideoFrame>) {
    decode_part(name, usize::MAX, max, hw, |_, _| {})
}

/// The first `max` frames of the first `packets` packets. `sent` is told how
/// many the decoder has had after each, and `None` at the end.
fn decode_part(
    name: &str,
    packets: usize,
    max: usize,
    hw: HwDecode,
    mut sent: impl FnMut(&mut Decoder, Option<usize>),
) -> (String, Vec<crate::VideoFrame>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    let mut input = Input::open(
        Arc::new(FileSource::open(&path).unwrap()),
        name,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    let mut dec = Decoder::open(&input, vi, hw).unwrap();
    let mut conv = FrameConverter::default();
    let mut pkt = Packet::new();
    let mut frame = Frame::new();
    let mut out = Vec::new();
    let (mut n, mut eof) = (0, false);
    sent(&mut dec, Some(0));
    while out.len() < max {
        if !eof {
            if n < packets && input.read(pkt.as_ptr()).unwrap() {
                if pkt.stream_index() != vi {
                    pkt.unref();
                    continue;
                }
                dec.send(pkt.as_ptr()).unwrap();
                pkt.unref();
                n += 1;
                sent(&mut dec, Some(n));
            } else {
                eof = true;
                dec.send(std::ptr::null()).unwrap();
                sent(&mut dec, None);
            }
        }
        loop {
            match dec.receive(&mut frame).unwrap() {
                Some(true) => {
                    let t = dec.frame_time(&frame).unwrap_or(0.0);
                    out.push(conv.convert(frame.take_raw(), t, 0.0, 0).unwrap());
                }
                Some(false) => return (dec.name.clone(), out),
                None => break,
            }
        }
    }
    (dec.name.clone(), out)
}

struct Decoded {
    time: f64,
    duration: f64,
    /// A hash of the luma plane.
    luma: u64,
}

/// Every frame `src` decodes to in software, after skipping to `target`
/// as a precise seek does when given, how many packets before the target
/// hold pictures nothing else needs, and how many the decoder left out.
fn decode_skipping(src: Arc<dyn ByteSource>, target: Option<f64>) -> (Vec<Decoded>, u64, u64) {
    use std::hash::{DefaultHasher, Hasher};
    let mut input = Input::open(src, "clip", Arc::new(AtomicBool::new(false))).unwrap();
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    let mut dec = Decoder::open(&input, vi, HwDecode::Off).unwrap();
    let mut nal = dec.nal.unwrap();
    if let Some(t) = target {
        dec.skip_before(t, 1.0 / 30.0);
    }
    let (mut pkt, mut frame) = (Packet::new(), Frame::new());
    let (mut out, mut needless, mut eof) = (Vec::new(), 0, false);
    loop {
        if !eof {
            if input.read(pkt.as_ptr()).unwrap() {
                if pkt.stream_index() != vi {
                    pkt.unref();
                    continue;
                }
                // SAFETY: a packet just read.
                let (pts, data) = unsafe {
                    let p = &*pkt.as_ptr();
                    (p.pts, std::slice::from_raw_parts(p.data, p.size as usize))
                };
                let time = pts as f64 * crate::q2d(dec.time_base) - dec.origin;
                if target.is_some_and(|t| time < t) && nal.disposable(data) {
                    needless += 1;
                }
                dec.send(pkt.as_ptr()).unwrap();
                pkt.unref();
            } else {
                eof = true;
                dec.send(std::ptr::null()).unwrap();
            }
        }
        while let Some(more) = dec.receive(&mut frame).unwrap() {
            if !more {
                return (out, needless, dec.left_out);
            }
            let mut h = DefaultHasher::new();
            // SAFETY: a decoded 8- or 10-bit planar picture.
            unsafe {
                let f = &*frame.as_ptr();
                let sample = if f.format == ff::AV_PIX_FMT_YUV420P {
                    1
                } else {
                    2
                };
                for row in 0..f.height as usize {
                    let line = f.data[0].add(row * f.linesize[0] as usize);
                    h.write(std::slice::from_raw_parts(line, f.width as usize * sample));
                }
            }
            out.push(Decoded {
                time: dec.frame_time(&frame).unwrap(),
                duration: dec.frame_duration(&frame),
                luma: h.finish(),
            });
            // SAFETY: our reference.
            unsafe { ff::av_frame_unref(frame.as_ptr()) };
        }
    }
}

#[test]
fn a_precise_seek_leaves_out_only_what_it_does_not_show() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    // MP4 and MPEG-TS (Annex B) H.264, and HEVC in Matroska.
    for name in ["h264_aac_180_LR.mp4", "x.ts", "hevc10_tb.mkv"] {
        let src = || -> Arc<dyn ByteSource> {
            if name == "x.ts" {
                crate::ts_fixture::h264_aac_ts(10.0)
            } else {
                Arc::new(FileSource::open(&data.join(name)).unwrap())
            }
        };
        let (all, _, _) = decode_skipping(src(), None);
        let target = all[all.len() / 2].time - 0.001;
        let (kept, needless, left_out) = decode_skipping(src(), Some(target));
        assert!(needless > 0, "{name}: nothing to leave out");
        assert_eq!(left_out, needless, "{name}");
        let shown: Vec<_> = all
            .iter()
            .filter(|f| {
                let duration = if f.duration > 0.0 {
                    f.duration
                } else {
                    1.0 / 30.0
                };
                f.time + duration * 0.5 >= target
            })
            .collect();
        assert_eq!(kept.len(), shown.len(), "{name}");
        for (k, s) in kept.iter().zip(shown) {
            assert_eq!((k.time, k.luma), (s.time, s.luma), "{name}");
        }
    }
}

#[test]
fn decodes_h264() {
    let (name, frames) = decode_all("h264_aac_180_LR.mp4", 100);
    assert_eq!(name, "h264", "no V4L2 device here, so software");
    assert_eq!(frames.len(), 60);
    let f = &frames[10];
    assert_eq!(
        (f.width, f.height, f.layout),
        (640, 320, PixelLayout::I420 { bits: 8 })
    );
    assert!((frames[30].pts - 1.0).abs() < 0.04, "{}", frames[30].pts);
    let planes = f.packed_planes();
    assert_eq!(planes[0].len(), 640 * 320);
    assert_eq!(planes[1].len(), 320 * 160);
    // testsrc2 is colourful: luma must vary.
    let (mn, mx) = planes[0]
        .iter()
        .fold((255u8, 0u8), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(mx - mn > 100);
}

#[test]
fn stills_decode_only_keyframes() {
    // Keyframes at 0 and 1 s of 60 frames; one of 25 frames.
    for (name, keyframes) in [("h264_aac_180_LR.mp4", 2), ("hevc10_tb.mkv", 1)] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(name);
        let mut input = Input::open(
            Arc::new(FileSource::open(&path).unwrap()),
            name,
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
        let mut dec = Decoder::open(&input, vi, HwDecode::Stills).unwrap();
        assert!(!dec.hardware);
        let (mut pkt, mut frame) = (Packet::new(), Frame::new());
        let mut frames = 0;
        let mut more = true;
        while more {
            more = input.read(pkt.as_ptr()).unwrap();
            if !more {
                dec.send(std::ptr::null()).unwrap();
            } else if pkt.stream_index() == vi {
                dec.send(pkt.as_ptr()).unwrap();
            }
            pkt.unref();
            while let Some(true) = dec.receive(&mut frame).unwrap() {
                frames += 1;
            }
        }
        assert_eq!(frames, keyframes, "{name}");
    }
}

/// On a PC whose GPU decodes them; elsewhere this compares software
/// with itself.
#[cfg(windows)]
#[test]
fn the_gpu_decodes_the_same_pictures() {
    for name in [
        "h264_aac_180_LR.mp4",
        "hevc10_tb.mkv",
        "av1_opus.webm",
        "vp9.webm",
    ] {
        let (decoder, gpu) = decode_all_with(name, 60, HwDecode::Auto);
        let (_, software) = decode_all(name, 60);
        println!("{name}: {decoder}");
        assert_same(name, &gpu, &software);
    }
}

/// As above: the GPU gives up before its first frame, right after the first
/// packet, or once a stream of a few packets has ended.
#[cfg(windows)]
#[test]
fn what_takes_over_from_the_gpu_shows_every_picture() {
    let why = || Error::Unsupported("a test".into());
    for name in ["h264_aac_180_LR.mp4", "hevc10_tb.mkv", "av1_opus.webm"] {
        let mut names = Vec::new();
        for (packets, at) in [(usize::MAX, Some(1)), (1, None)] {
            let mut left = 0;
            let (decoder, frames) = decode_part(name, packets, 60, HwDecode::Auto, |dec, n| {
                // Every way of decoding on the GPU, one after the other.
                while n == at && dec.gpu.is_some() {
                    dec.leave_gpu(why()).unwrap();
                    left += 1;
                }
            });
            let (_, software) = decode_part(name, packets, 60, HwDecode::Off, |_, _| {});
            assert!(!software.is_empty(), "{name}");
            assert_same(name, &frames, &software);
            names.push(format!("{decoder} after {left}"));
        }
        println!("{name}: {names:?}");
    }
}

/// Software standing in for one of FFmpeg's V4L2 decoders, which need a Steam
/// Frame, as our own decoder left it when it found no room.
fn stand_in(dec: &mut Decoder) {
    // SAFETY: the context is open.
    let par = Parameters::of_context(dec.ctx).unwrap();
    let mut wrapper = Wrapper::new(par.as_ptr()).unwrap();
    let holders = crate::SessionHolders {
        browser_blocks: true,
        ..Default::default()
    };
    wrapper.before = Some((Arc::new(Error::HardwareMemory("no room".into())), holders));
    dec.wrapper = Some(Box::new(wrapper));
    dec.hardware = true;
    HW_SESSIONS.fetch_add(1, Ordering::Relaxed);
}

/// Before its first frame, or once a stream of one packet has ended.
#[test]
fn software_takes_over_from_ffmpegs_hardware_decoder() {
    let why = || Error::Unsupported("a test".into());
    for name in ["h264_aac_180_LR.mp4", "hevc10_tb.mkv"] {
        for (packets, at) in [(usize::MAX, Some(2)), (1, None)] {
            let (_, frames) = decode_part(name, packets, 60, HwDecode::Off, |dec, n| {
                if n == Some(0) {
                    stand_in(dec);
                }
                if n == at {
                    dec.leave_wrapper(why()).unwrap();
                    assert!(!dec.hardware && dec.wrapper.is_none());
                    // What our own decoder said, not this one's failure.
                    assert!(dec.hardware_error.as_ref().unwrap().out_of_room());
                    assert!(dec.hardware_holders.browser_blocks);
                }
            });
            let (_, software) = decode_part(name, packets, 60, HwDecode::Off, |_, _| {});
            assert!(!software.is_empty(), "{name}");
            assert_same(name, &frames, &software);
        }
    }
}

fn assert_same(name: &str, a: &[crate::VideoFrame], b: &[crate::VideoFrame]) {
    assert_eq!(a.len(), b.len(), "{name}");
    for (a, b) in a.iter().zip(b) {
        assert_eq!((a.width, a.height, a.pts), (b.width, b.height, b.pts));
        for (plane, (a, b)) in samples(a).iter().zip(&samples(b)).enumerate() {
            assert!(a == b, "{name}: plane {plane} differs");
        }
    }
}

/// The Y, U and V samples of a frame, however its layout keeps them.
fn samples(f: &crate::VideoFrame) -> [Vec<u16>; 3] {
    let ten_bit = f.layout.bytes_per_sample() == 2;
    let planes: Vec<Vec<u16>> = f
        .packed_planes()
        .iter()
        .map(|p| match ten_bit {
            true => p
                .chunks(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect(),
            false => p.iter().map(|&b| b.into()).collect(),
        })
        .collect();
    match planes.as_slice() {
        [y, u, v] => [y.clone(), u.clone(), v.clone()],
        [y, uv] => {
            // P010 keeps its 10 bits at the top.
            let shift = if ten_bit { 6 } else { 0 };
            let down = |s: &mut dyn Iterator<Item = &u16>| s.map(|v| v >> shift).collect();
            [
                down(&mut y.iter()),
                down(&mut uv.iter().step_by(2)),
                down(&mut uv.iter().skip(1).step_by(2)),
            ]
        }
        other => panic!("{} planes", other.len()),
    }
}

#[test]
fn failed_hardware_opens_hold_no_session() {
    // No V4L2 device here: FFmpeg's hardware decoder is tried and fails,
    // and software decodes. Nothing may stay counted afterwards (other
    // tests open decoders at the same time, so allow them to finish).
    let (name, _) = decode_all("h264_aac_180_LR.mp4", 5);
    assert_eq!(name, "h264");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while hardware_sessions() != 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(hardware_sessions(), 0);
}

#[test]
fn hardware_frames_are_copied_out_unchanged() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/h264_aac_180_LR.mp4");
    let mut input = Input::open(
        Arc::new(FileSource::open(&path).unwrap()),
        "x.mp4",
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    let mut dec = Decoder::open(&input, vi, HwDecode::Off).unwrap();
    let mut pkt = Packet::new();
    let mut frame = Frame::new();
    while dec.receive(&mut frame).unwrap() != Some(true) {
        assert!(input.read(pkt.as_ptr()).unwrap());
        if pkt.stream_index() == vi {
            dec.send(pkt.as_ptr()).unwrap();
        }
        pkt.unref();
    }
    let mut conv = FrameConverter::default();
    let mut copy = Frame::new();
    // SAFETY: both frames are valid allocations; frame holds a decoded
    // picture.
    let before = unsafe {
        ff::av_frame_ref(copy.as_ptr(), frame.as_ptr());
        (*frame.as_ptr()).buf[0]
    };
    copy_out(&mut copy).unwrap();
    // SAFETY: as above.
    let (buf, pts, frame_pts) = unsafe {
        (
            (*copy.as_ptr()).buf[0],
            (*copy.as_ptr()).pts,
            (*frame.as_ptr()).pts,
        )
    };
    assert_ne!(buf, before, "own buffer");
    assert_eq!(pts, frame_pts);
    let a = conv.convert(frame.take_raw(), 0.0, 0.0, 0).unwrap();
    let b = conv.convert(copy.take_raw(), 0.0, 0.0, 0).unwrap();
    assert_eq!((a.width, a.height, a.layout), (b.width, b.height, b.layout));
    assert_eq!(a.packed_planes(), b.packed_planes());
}

#[test]
fn decodes_hevc_10bit() {
    let (_, frames) = decode_all("hevc10_tb.mkv", 5);
    assert_eq!(frames[0].layout, PixelLayout::I420 { bits: 10 });
    let y = &frames[0].packed_planes()[0];
    assert_eq!(y.len(), 512 * 512 * 2);
    let max = y
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .max()
        .unwrap();
    assert!(
        max <= 1023 && max > 600,
        "10-bit values in low bits, got max {max}"
    );
}

#[test]
fn decodes_av1_with_dav1d_and_vp9() {
    let (name, frames) = decode_all("av1_opus.webm", 24);
    assert_eq!(name, "libdav1d");
    assert_eq!(frames.len(), 24);
    let (_, v) = decode_all("vp9.webm", 5);
    assert_eq!(v[0].width, 320);
}

/// How many packets of `name`'s sound decode, and the decoder's name.
fn decode_sound(name: &str) -> (String, usize) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    let mut input = Input::open(
        Arc::new(FileSource::open(&path).unwrap()),
        name,
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let ai = input.best_stream(ff::AVMEDIA_TYPE_AUDIO).unwrap();
    let mut dec = Decoder::open(&input, ai, HwDecode::Auto).unwrap();
    let (mut pkt, mut frame, mut frames) = (Packet::new(), Frame::new(), 0);
    while input.read(pkt.as_ptr()).unwrap() {
        if pkt.stream_index() == ai {
            dec.send(pkt.as_ptr()).unwrap();
            while dec.receive(&mut frame).unwrap() == Some(true) {
                frames += 1;
            }
        }
        pkt.unref();
    }
    (dec.name.clone(), frames)
}

#[test]
fn decodes_wmv_and_mpg_files() {
    for (name, video, sound) in [
        ("wmv2_wmav2.wmv", "wmv2", "wmav2"),
        ("mpeg1_mp2.mpg", "mpeg1video", "mp2"),
    ] {
        let (decoder, frames) = decode_all(name, 25);
        assert_eq!((decoder.as_str(), frames.len()), (video, 25), "{name}");
        assert_eq!((frames[0].width, frames[0].height), (128, 64), "{name}");
        let (decoder, frames) = decode_sound(name);
        assert_eq!(decoder, sound, "{name}");
        assert!(frames > 15, "{name}: {frames} frames of sound");
    }
}

/// No clip here uses these: FFmpeg can encode few of them.
#[test]
fn has_every_windows_media_decoder() {
    for id in [
        ff::AV_CODEC_ID_WMV1,
        ff::AV_CODEC_ID_WMV3,
        ff::AV_CODEC_ID_VC1,
        ff::AV_CODEC_ID_WMAV1,
        ff::AV_CODEC_ID_WMAPRO,
        ff::AV_CODEC_ID_WMALOSSLESS,
        ff::AV_CODEC_ID_WMAVOICE,
    ] {
        // SAFETY: looks an ID up in FFmpeg's static list of decoders.
        assert!(!unsafe { ff::avcodec_find_decoder(id) }.is_null(), "{id}");
    }
}

#[test]
fn annexb_refusal_returns_error_without_falling_back() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/h264_aac_180_LR.mp4");
    let mut input = Input::open(
        Arc::new(FileSource::open(&path).unwrap()),
        "h264_aac_180_LR.mp4",
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    let mut dec = Decoder::open(&input, vi, HwDecode::Off).unwrap();
    dec.enable_annexb_check(&input, vi);
    let name_before = dec.name.clone();

    // Advance to the first video keyframe so we also have a valid packet
    // ready to test recovery after flush.
    let mut good_pkt = Packet::new();
    while input.read(good_pkt.as_ptr()).unwrap() {
        if good_pkt.stream_index() == vi {
            break;
        }
        good_pkt.unref();
    }

    // Send a zeroed non-multiple-of-4 packet refused by h264_mp4toannexb.
    let bad_pkt = Packet::new();
    // SAFETY: allocates and zeroes 65 packet payload bytes.
    unsafe {
        assert_eq!(ff::av_new_packet(bad_pkt.as_ptr(), 65), 0);
        std::ptr::write_bytes((*bad_pkt.as_ptr()).data, 0, 65);
        (*bad_pkt.as_ptr()).flags = ff::AV_PKT_FLAG_KEY as i32;
    }
    let err = dec.send(bad_pkt.as_ptr()).unwrap_err();
    assert!(err.is_annexb_refused(), "got {err:?}");
    assert_eq!(dec.name, name_before);
    assert!(!dec.hardware);

    // Flushing recovers and decodes the subsequent valid packet normally.
    dec.flush();
    assert!(dec.send(good_pkt.as_ptr()).unwrap());
}
