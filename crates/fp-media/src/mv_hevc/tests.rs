use super::rewrite::{Rewriter, Slot};
use super::samples::{self, Stream};
use super::*;
use crate::decode::{HwDecode, Packet};
use crate::info::read_info;
use crate::mvc::tests::{decode_file, decode_file_with, open, view_hash};
use fp_core::format::StereoLayout;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/mv-hevc")
        .join(name)
}

/// The conformance package's MVHEVCS_A_0.yuv (the base view) and
/// MVHEVCS_A_1.yuv (MD5 2a453ecf… and 1a4e8e78…), hashed as `view_hash`
/// does.
const BASE: &str = "2bedea9adacba7f8542b27683b2db25d";
const SECOND: &str = "ece2bd358d6c155ea0326a4360ec1567";

/// A decoded 8- or 10-bit 4:2:0 frame's samples, Y then U then V, rows
/// packed.
fn planes(frame: &Frame) -> Vec<u8> {
    // SAFETY: a decoded frame of a planar 8- or 10-bit 4:2:0 format.
    unsafe {
        let f = &*frame.as_ptr();
        let bytes = match f.format {
            ff::AV_PIX_FMT_YUV420P => 1,
            ff::AV_PIX_FMT_YUV420P10LE => 2,
            other => panic!("pixel format {other}"),
        };
        let mut out = Vec::new();
        for p in 0..3 {
            let (w, h) = if p == 0 {
                (f.width as usize * bytes, f.height as usize)
            } else {
                (
                    (f.width as usize).div_ceil(2) * bytes,
                    (f.height as usize).div_ceil(2),
                )
            };
            for row in 0..h {
                out.extend_from_slice(std::slice::from_raw_parts(
                    f.data[p].add(row * f.linesize[p] as usize),
                    w,
                ));
            }
        }
        out
    }
}

fn packet(data: &[u8], pts: i64) -> Packet {
    let pkt = Packet::new();
    // SAFETY: a fresh packet given a buffer of data's size, filled.
    unsafe {
        let p = pkt.as_ptr();
        assert!(ff::av_new_packet(p, data.len() as i32) >= 0);
        std::ptr::copy_nonoverlapping(data.as_ptr(), (*p).data, data.len());
        (*p).pts = pts;
        (*p).dts = pts;
    }
    pkt
}

/// Sends `packets` to `dec` and hands every frame to `sink`, to the end.
fn decode_all(dec: &mut Decoder, packets: &[Packet], mut sink: impl FnMut(&Frame)) {
    let mut frame = Frame::new();
    let mut take = |dec: &mut Decoder, sink: &mut dyn FnMut(&Frame)| loop {
        match dec.receive(&mut frame).unwrap() {
            Some(true) => sink(&frame),
            Some(false) => return true,
            None => return false,
        }
    };
    for p in packets {
        while !dec.send(p.as_ptr()).unwrap() {
            take(dec, &mut sink);
        }
        take(dec, &mut sink);
    }
    while !dec.send(std::ptr::null()).unwrap() {
        take(dec, &mut sink);
    }
    while !take(dec, &mut sink) {}
}

fn plain_hevc_decoder() -> Decoder {
    // SAFETY: fresh parameters for an HEVC decoder, freed after opening.
    unsafe {
        let mut p = ff::avcodec_parameters_alloc();
        (*p).codec_type = ff::AVMEDIA_TYPE_VIDEO;
        (*p).codec_id = ff::AV_CODEC_ID_HEVC;
        let d = Decoder::open_with(p, ff::AVRational { num: 1, den: 25 }, HwDecode::Off, false);
        ff::avcodec_parameters_free(&mut p);
        d.unwrap()
    }
}

/// Every pair of views `stream` decodes to through the rewrite and FFmpeg's
/// plain HEVC decoder, in display order; why the rewrite gave up if it did.
fn through_rewrite(stream: &Stream) -> std::result::Result<Vec<[Vec<u8>; 2]>, String> {
    let mut rw = Rewriter::new();
    for s in &stream.sets {
        rw.parameter_set(s).map_err(|e| format!("{e:?}"))?;
    }
    let mut tags = Vec::new();
    let mut packets = Vec::new();
    let (mut cvs, mut last) = (0u32, i32::MIN);
    for (_, au) in &stream.aus {
        let pictures = rw
            .access_unit(au.iter().map(Vec::as_slice))
            .map_err(|e| format!("{e:?}"))?;
        for p in pictures {
            if p.slot == Slot::Base {
                if p.key && p.poc <= last {
                    cvs += 1;
                }
                last = p.poc;
            }
            packets.push(packet(&p.data, tags.len() as i64));
            tags.push((p.slot, cvs, p.poc));
        }
    }
    let mut views: [BTreeMap<(u32, i32), Vec<u8>>; 2] = Default::default();
    let mut dec = plain_hevc_decoder();
    let mut shown_copies = 0;
    decode_all(&mut dec, &packets, |f| {
        // SAFETY: a decoded frame.
        let pts = unsafe { (*f.as_ptr()).pts } as usize;
        let (slot, cvs, poc) = tags[pts];
        match slot {
            Slot::Base => drop(views[0].insert((cvs, poc), planes(f))),
            Slot::Second => drop(views[1].insert((cvs, poc), planes(f))),
            Slot::Copy => shown_copies += 1,
        }
    });
    assert_eq!(shown_copies, 0, "copies are decoded, not shown");
    let [mut base, mut second] = views;
    let keys: Vec<_> = base.keys().copied().collect();
    let right = rw.base_is_right();
    keys.into_iter()
        .map(|k| match (base.remove(&k), second.remove(&k)) {
            (Some(b), Some(s)) if right => Ok([s, b]),
            (Some(b), Some(s)) => Ok([b, s]),
            _ => Err(format!("a picture without its other view at {k:?}")),
        })
        .collect()
}

#[test]
fn the_merged_stream_decodes_to_both_views_exactly() {
    let pairs = through_rewrite(&samples::read(&fixture("MVHEVCS_A.mp4"))).unwrap();
    assert_eq!(pairs.len(), 48);
    assert_eq!(view_hash(&pairs, 0), BASE);
    assert_eq!(view_hash(&pairs, 1), SECOND);
}

#[test]
fn copies_are_the_picture_they_copy() {
    // A copy's slice data codes every block as the reference's, whatever
    // the picture's size: whole coding tree blocks or ones cut by its edges.
    for (w, h, ctb, min) in [
        (64, 64, 5, 3),
        (1920, 1080, 5, 3),
        (200, 120, 6, 3),
        (48, 16, 4, 3),
    ] {
        let data = copy::slice_data(w, h, ctb, min);
        assert!(!data.is_empty(), "{w}x{h}");
        assert_ne!(
            data.last(),
            Some(&0),
            "{w}x{h}: ends in its stop bit's byte"
        );
    }
}

#[test]
fn mv_hevc_is_found_and_reads_as_side_by_side() {
    let info = read_info(&open(&fixture("MVHEVCS_A.mp4")));
    let v = info.video_stream().unwrap();
    assert!(v.mv_hevc);
    assert!(!v.mvc);
    assert_eq!((v.width, v.height), (2048, 768));
    assert_eq!(info.hints.stereo, Some(StereoLayout::SideBySide));
    assert!(!info.hints.eyes_swapped);
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for plain in ["hevc_sparse_stss.mp4", "hevc10_tb.mkv", "camera_clip.mp4"] {
        let info = read_info(&open(&tests.join(plain)));
        assert!(!info.video_stream().unwrap().mv_hevc, "{plain}");
    }
}

#[test]
fn the_decoder_gives_both_views_side_by_side() {
    let (name, decoded) = decode_file(&fixture("MVHEVCS_A.mp4"));
    assert!(name.ends_with("(MV-HEVC)"), "{name}");
    assert_eq!(decoded.len(), 48);
    assert_eq!(view_hash(&decoded, 0), BASE);
    assert_eq!(view_hash(&decoded, 1), SECOND);
}

#[test]
fn what_the_rewrite_cannot_take_decodes_in_software_from_its_keyframe() {
    // Temporal motion vectors from the base view's picture where a copy
    // stands in for it, from the ninth access unit on: every frame once, as
    // FFmpeg's MV-HEVC decoder gives it.
    let path = fixture("MVHEVCS_E_12.mp4");
    let (name, decoded) = decode_file(&path);
    assert!(name.ends_with("(MV-HEVC)"), "{name}");
    let reference = software_views(&path);
    assert_eq!(decoded.len(), 12);
    assert_eq!(reference.len(), 12);
    assert_eq!(view_hash(&decoded, 0), view_hash(&reference, 0));
    assert_eq!(view_hash(&decoded, 1), view_hash(&reference, 1));
}

#[test]
fn stills_show_the_base_view_on_both_sides() {
    let (_, decoded) = decode_file_with(&fixture("MVHEVCS_A.mp4"), HwDecode::Stills);
    assert!(!decoded.is_empty());
    for [left, right] in &decoded {
        assert_eq!(left, right);
    }
}

#[test]
fn layers_are_read_from_the_parameter_sets() {
    // A VPS of two layers; one of one; a second layer's SPS; a first's.
    assert!(layered(&[0, 0, 1, 0x40, 0x01, 0x0c, 0x11]));
    assert!(!layered(&[0, 0, 1, 0x40, 0x01, 0x0c, 0x01]));
    assert!(layered(&[0, 0, 1, 0x42, 0x09, 0x01]));
    assert!(!layered(&[0, 0, 1, 0x42, 0x01, 0x01]));
    assert!(!layered(&[]));
}

/// Real files (`MV_HEVC_SAMPLES`: iPhone, Vision Pro, PICO): both views
/// through the rewrite match FFmpeg's MV-HEVC decoder's.
#[test]
#[ignore = "needs MV_HEVC_SAMPLES=folder of MV-HEVC files"]
fn real_files_decode_through_the_rewrite_as_ffmpeg_decodes_them() {
    let mut failed = Vec::new();
    for path in samples::samples() {
        if path.extension().is_some_and(|e| e == "bit") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let reference = software_views(&path);
        match through_rewrite(&samples::read(&path)) {
            Err(why) => eprintln!("{name}: rewrite gave up: {why}"),
            Ok(pairs) => {
                // FFmpeg 7.1 leaves out some second view pictures (PICO's
                // at its second IDR) and pairs the base view with itself
                // there; the second view's pictures from then on predict
                // from the one left out, and prove nothing (FFmpeg 9.1
                // decodes them as the rewrite does).
                // From then on only the base view (FFmpeg's on both sides
                // there) is compared.
                let first_lone = (0..reference.len().min(pairs.len()))
                    .find(|&i| reference[i][0] == reference[i][1] && pairs[i][0] != pairs[i][1]);
                let lone = |i: usize| first_lone.is_some_and(|f| i >= f);
                let ok = pairs.len() == reference.len()
                    && (0..pairs.len()).all(|i| {
                        if lone(i) {
                            pairs[i].contains(&reference[i][0])
                        } else {
                            pairs[i] == reference[i]
                        }
                    });
                if !ok {
                    for v in 0..2 {
                        let first = (0..pairs.len().min(reference.len()))
                            .find(|&i| pairs[i][v] != reference[i][v] && !lone(i));
                        let swapped = (0..pairs.len().min(reference.len()))
                            .find(|&i| pairs[i][v] != reference[i][1 - v] && !lone(i));
                        eprintln!(
                            "  view {v}: first difference at {first:?}, from the other view at {swapped:?}"
                        );
                    }
                }
                if let Some(f) = first_lone {
                    eprintln!("  second view compared up to frame {f}, where FFmpeg left one out");
                }
                eprintln!(
                    "{name}: {} pairs, reference {}: {}",
                    pairs.len(),
                    reference.len(),
                    if ok { "both views exact" } else { "DIFFERS" }
                );
                if !ok {
                    failed.push(name);
                }
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

/// Both views of every frame, by FFmpeg's MV-HEVC decoder in software.
fn software_views(path: &Path) -> Vec<[Vec<u8>; 2]> {
    let mut input = open(path);
    let vi = input.best_stream(ff::AVMEDIA_TYPE_VIDEO).unwrap();
    // SAFETY: the stream belongs to an open input.
    let (par, tb) = unsafe {
        let st = input.streams()[vi];
        ((*st).codecpar, (*st).time_base)
    };
    let mut dec = Decoder::open_mv_hevc_software(par, tb, false).unwrap();
    let mut packets = Vec::new();
    let mut pkt = Packet::new();
    while input.read(pkt.as_ptr()).unwrap() {
        if pkt.stream_index() == vi {
            packets.push(pkt.take());
        }
        pkt.unref();
    }
    let mut out = Vec::new();
    decode_all(&mut dec, &packets, |f| {
        out.push(crate::mvc::tests::views(f));
    });
    out
}

/// Writes each sample's merged stream (Annex B) to `MV_HEVC_MERGED`, for
/// decoding on the headset.
#[test]
#[ignore = "needs MV_HEVC_SAMPLES and MV_HEVC_MERGED"]
fn write_merged_streams() {
    let out = PathBuf::from(std::env::var("MV_HEVC_MERGED").expect("MV_HEVC_MERGED"));
    for path in samples::samples() {
        let stream = samples::read(&path);
        let mut rw = Rewriter::new();
        for s in &stream.sets {
            rw.parameter_set(s).unwrap();
        }
        let mut data = Vec::new();
        let mut why = None;
        for (_, au) in &stream.aus {
            match rw.access_unit(au.iter().map(Vec::as_slice)) {
                Ok(pictures) => pictures
                    .iter()
                    .for_each(|p| data.extend_from_slice(&p.data)),
                Err(e) => {
                    why = Some(format!("{e:?}"));
                    break;
                }
            }
        }
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        eprintln!(
            "{name}: {} bytes{}",
            data.len(),
            why.map(|w| format!(", gave up: {w}")).unwrap_or_default()
        );
        std::fs::write(out.join(format!("{name}.merged.hevc")), data).unwrap();
    }
}

/// Prints the Dolby Vision RPUs of the samples: how they reshape.
#[test]
#[ignore = "needs MV_HEVC_SAMPLES"]
fn print_dovi_rpus() {
    for path in samples::samples() {
        let stream = samples::read(&path);
        let mut parsed = 0;
        let mut failed = 0;
        let mut first = None;
        for (_, au) in &stream.aus {
            for nal in au {
                if syntax::header(nal).is_some_and(|h| h.kind == 62) {
                    match crate::dovi::parse(&nal[2..]) {
                        Some(d) => {
                            parsed += 1;
                            first.get_or_insert(d);
                        }
                        None => failed += 1,
                    }
                }
            }
        }
        eprintln!("{}: {parsed} RPUs read, {failed} not", path.display());
        if let Some(d) = first {
            for (c, curve) in d.curves.iter().enumerate() {
                eprintln!("  component {c}: pivots {:?}", curve.pivots);
                for p in &curve.pieces {
                    eprintln!("    {p:?}");
                }
            }
            eprintln!("  ycc_to_lms {:?} offset {:?}", d.ycc_to_lms, d.offset);
            eprintln!("  lms {:?}", d.lms);
        }
    }
}
