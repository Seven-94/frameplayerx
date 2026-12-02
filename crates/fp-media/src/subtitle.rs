//! Subtitle cues: decoded from embedded streams or external files.

use crate::decode::{Decoder, HwDecode, Packet};
use crate::input::Input;
use crate::{Result, check};
use fp_core::ByteSource;
use fp_ffmpeg_sys as ff;
use std::ffi::CStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// A bitmap subtitle (PGS, DVD, DVB) in RGBA.
#[derive(Clone, Debug, PartialEq)]
pub struct SubBitmap {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// One timed subtitle.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: f64,
    pub end: f64,
    /// Plain text with line breaks; empty for bitmap cues.
    pub text: String,
    pub bitmaps: Vec<SubBitmap>,
    /// An ASS or SSA track's event as its decoder gives it, for libass
    /// ([`crate::ass`]).
    pub ass: Option<String>,
}

/// A subtitle file's cues, and an ASS or SSA file's script info and styles.
#[derive(Clone, Debug, Default)]
pub struct Subtitles {
    pub cues: Vec<Cue>,
    pub ass_header: Option<Arc<str>>,
}

/// Whether `dec` decodes ASS or SSA, which libass draws.
fn styled(dec: &Decoder) -> bool {
    // SAFETY: the context is open, or null while a native decoder runs.
    unsafe { dec.as_ptr().as_ref() }
        .is_some_and(|c| c.codec_id == ff::AV_CODEC_ID_ASS || c.codec_id == ff::AV_CODEC_ID_SSA)
}

/// An ASS or SSA decoder's script info and styles.
pub(crate) fn ass_header(dec: &Decoder) -> Option<Arc<str>> {
    if !styled(dec) {
        return None;
    }
    // SAFETY: the context is open or null, as above; subtitle_header holds
    // subtitle_header_size bytes.
    let header = unsafe {
        let c = dec.as_ptr().as_ref()?;
        if c.subtitle_header.is_null() || c.subtitle_header_size <= 0 {
            return None;
        }
        std::slice::from_raw_parts(c.subtitle_header, c.subtitle_header_size as usize)
    };
    Some(String::from_utf8_lossy(header).into())
}

/// The fonts a video carries (Matroska attachments), which its ASS
/// subtitles name.
pub(crate) fn attached_fonts(input: &Input) -> Vec<crate::ass::Font> {
    input
        .streams()
        .iter()
        .filter_map(|&s| {
            // SAFETY: the input's streams are valid while it is open.
            let (s, par) = unsafe { (&*s, &*(*s).codecpar) };
            if par.codec_type != ff::AVMEDIA_TYPE_ATTACHMENT
                || par.extradata.is_null()
                || par.extradata_size <= 0
            {
                return None;
            }
            let name = crate::info::dict_get(s.metadata, "filename").unwrap_or_default();
            let mime = crate::info::dict_get(s.metadata, "mimetype").unwrap_or_default();
            let lower = name.to_ascii_lowercase();
            let font = par.codec_id == ff::AV_CODEC_ID_TTF
                || par.codec_id == ff::AV_CODEC_ID_OTF
                || mime.contains("font")
                || mime.contains("opentype")
                || [".ttf", ".otf", ".ttc"].iter().any(|e| lower.ends_with(e));
            // SAFETY: extradata holds extradata_size bytes.
            let data =
                unsafe { std::slice::from_raw_parts(par.extradata, par.extradata_size as usize) };
            font.then(|| crate::ass::Font {
                name,
                data: data.to_vec(),
            })
        })
        .collect()
}

/// Strips an ASS `Dialogue` payload to plain text: drops the leading fields
/// and `{...}` override blocks, turns `\N`/`\n` into newlines, `\h` into spaces.
pub fn ass_to_text(ass: &str) -> String {
    // FFmpeg's ASS packets: ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text
    let text = ass.splitn(9, ',').nth(8).unwrap_or(ass);
    let mut out = String::with_capacity(text.len());
    let mut depth = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            '\\' => match chars.peek() {
                Some('N') | Some('n') => {
                    chars.next();
                    out.push('\n');
                }
                Some('h') => {
                    chars.next();
                    out.push(' ');
                }
                _ => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out.trim().to_string()
}

/// Converts a decoded `AVSubtitle` to cues. `pkt_pts`/`pkt_duration` are in
/// seconds and used when the subtitle carries no end time. One with nothing
/// in it, which picture subtitles send to clear the screen, is an empty cue
/// (see [`add`]).
/// With `keep_ass`, ASS events are kept as they come for libass.
pub(crate) fn convert(
    sub: &ff::AVSubtitle,
    pkt_pts: f64,
    pkt_duration: f64,
    keep_ass: bool,
) -> Option<Cue> {
    let base = if sub.pts != ff::AV_NOPTS_VALUE {
        sub.pts as f64 / ff::AV_TIME_BASE as f64
    } else {
        pkt_pts
    };
    let start = base + sub.start_display_time as f64 / 1000.0;
    if sub.num_rects == 0 {
        return Some(Cue {
            start,
            end: start,
            text: String::new(),
            bitmaps: Vec::new(),
            ass: None,
        });
    }
    let end = if sub.end_display_time > 0 && sub.end_display_time != u32::MAX {
        base + sub.end_display_time as f64 / 1000.0
    } else if pkt_duration > 0.0 {
        pkt_pts + pkt_duration
    } else {
        start + 4.0
    };
    let mut text = Vec::new();
    let mut bitmaps = Vec::new();
    let mut events = Vec::new();
    if sub.rects.is_null() {
        return None;
    }
    // SAFETY: rects holds num_rects valid pointers owned by `sub`.
    for &r in unsafe { std::slice::from_raw_parts(sub.rects, sub.num_rects as usize) } {
        // SAFETY: as above.
        let r = unsafe { &*r };
        match r.type_ {
            ff::SUBTITLE_ASS if !r.ass.is_null() => {
                // SAFETY: non-null, NUL-terminated and owned by `sub`.
                let ass = unsafe { CStr::from_ptr(r.ass) }.to_string_lossy();
                text.push(ass_to_text(&ass));
                if keep_ass {
                    events.push(ass.into_owned());
                }
            }
            ff::SUBTITLE_TEXT if !r.text.is_null() => {
                // SAFETY: non-null, NUL-terminated and owned by `sub`.
                let t = unsafe { CStr::from_ptr(r.text) };
                text.push(t.to_string_lossy().trim().to_string());
            }
            ff::SUBTITLE_BITMAP
                if r.w > 0 && r.h > 0 && !r.data[0].is_null() && !r.data[1].is_null() =>
            {
                let (w, h) = (r.w as usize, r.h as usize);
                // SAFETY: data[0] is w*h palette indices with linesize[0];
                // data[1] is a 256-entry RGBA (native-endian u32) palette.
                let palette = unsafe { std::slice::from_raw_parts(r.data[1] as *const u32, 256) };
                let mut rgba = Vec::with_capacity(w * h * 4);
                for y in 0..h {
                    // SAFETY: row y of data[0], see above.
                    let row = unsafe {
                        std::slice::from_raw_parts(r.data[0].add(y * r.linesize[0] as usize), w)
                    };
                    for &i in row {
                        let c = palette[i as usize];
                        rgba.extend_from_slice(&[
                            (c >> 16) as u8,
                            (c >> 8) as u8,
                            c as u8,
                            (c >> 24) as u8,
                        ]);
                    }
                }
                bitmaps.push(SubBitmap {
                    x: r.x,
                    y: r.y,
                    width: w as u32,
                    height: h as u32,
                    rgba,
                });
            }
            _ => {}
        }
    }
    let text = text
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() && bitmaps.is_empty() && events.is_empty() {
        return None;
    }
    Some(Cue {
        start,
        end,
        text,
        bitmaps,
        ass: (!events.is_empty()).then(|| {
            events.join(
                "
",
            )
        }),
    })
}

pub(crate) fn decode_packet(dec: &mut Decoder, pkt: &Packet) -> Option<Cue> {
    // SAFETY: decoder open for a subtitle stream; sub freed after use.
    unsafe {
        let mut sub: ff::AVSubtitle = std::mem::zeroed();
        let mut got = 0;
        let r = ff::avcodec_decode_subtitle2(dec.as_ptr(), &mut sub, &mut got, pkt.as_ptr());
        if r < 0 || got == 0 {
            return None;
        }
        let tb = crate::q2d(dec.time_base);
        let p = &*pkt.as_ptr();
        let pts = if p.pts != ff::AV_NOPTS_VALUE {
            p.pts as f64 * tb
        } else {
            0.0
        };
        let cue = convert(&sub, pts, p.duration as f64 * tb, styled(dec)).map(|mut c| {
            c.start -= dec.origin;
            c.end -= dec.origin;
            c
        });
        ff::avsubtitle_free(&mut sub);
        cue
    }
}

/// Loads every cue from a subtitle file (SRT, ASS, VTT, SUP) or from the
/// first subtitle stream of any container.
pub fn load_file(src: Arc<dyn ByteSource>, name: &str) -> Result<Subtitles> {
    let mut input = Input::open(src, name, Arc::new(AtomicBool::new(false)))?;
    let idx = input
        .best_stream(ff::AVMEDIA_TYPE_SUBTITLE)
        .ok_or(crate::Error::NoStream("subtitle"))?;
    let mut dec = Decoder::open(&input, idx, HwDecode::Off)?;
    let ass_header = ass_header(&dec);
    let mut decoded = Vec::new();
    let mut pkt = Packet::new();
    while input.read(pkt.as_ptr())? {
        if pkt.stream_index() == idx
            && let Some(c) = decode_packet(&mut dec, &pkt)
        {
            decoded.push(c);
        }
        pkt.unref();
    }
    check(0, "")?;
    // In order first, so each goes on the end: a file out of order would
    // have each one moving all those after it.
    decoded.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut cues = Vec::with_capacity(decoded.len());
    for c in decoded {
        add(&mut cues, c);
    }
    Ok(Subtitles { cues, ass_header })
}

/// Adds a decoded cue to `cues`, kept in order of start. Picture subtitles
/// (PGS, DVD) give no end time: a picture lasts until the empty cue that
/// clears the screen, or until the next picture replaces it.
pub(crate) fn add(cues: &mut Vec<Cue>, cue: Cue) {
    let clear = cue.text.is_empty() && cue.bitmaps.is_empty() && cue.ass.is_none();
    if clear || !cue.bitmaps.is_empty() {
        let before = cues.partition_point(|c| c.start < cue.start);
        for c in &mut cues[..before] {
            let replaced = !cue.bitmaps.is_empty() && !c.bitmaps.is_empty();
            if (clear || replaced) && cue.start < c.end {
                c.end = cue.start;
            }
        }
    }
    if clear {
        return;
    }
    // A seek reads cues again.
    let near = cues.partition_point(|c| c.start < cue.start - 1e-3)
        ..cues.partition_point(|c| c.start <= cue.start + 1e-3);
    if cues[near]
        .iter()
        .any(|c| (c.start - cue.start).abs() < 1e-3 && c.text == cue.text && c.ass == cue.ass)
    {
        return;
    }
    let at = cues.partition_point(|c| c.start <= cue.start);
    cues.insert(at, cue);
}

/// Cues shown at once at most, however many a file has overlap.
const MAX_ACTIVE: usize = 64;

/// Cues visible at time `t`.
pub fn active(cues: &[Cue], t: f64) -> Vec<&Cue> {
    let started = cues.partition_point(|c| c.start <= t);
    cues[..started]
        .iter()
        .filter(|c| t < c.end)
        .take(MAX_ACTIVE)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::source::FileSource;

    #[test]
    fn strips_ass() {
        assert_eq!(
            ass_to_text("0,0,Default,,0,0,0,,Hello {\\i1}world{\\i0}"),
            "Hello world"
        );
        assert_eq!(
            ass_to_text("1,0,Default,,0,0,0,,Line one\\NLine, two\\hok"),
            "Line one\nLine, two ok"
        );
        assert_eq!(ass_to_text("plain"), "plain");
    }

    #[test]
    fn loads_srt_file() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/subs.srt");
        let cues = load_file(Arc::new(FileSource::open(&path).unwrap()), "subs.srt")
            .unwrap()
            .cues;
        assert_eq!(cues.len(), 2);
        assert!(
            (cues[0].start - 0.2).abs() < 1e-6 && (cues[0].end - 1.0).abs() < 1e-6,
            "{:?}",
            cues[0]
        );
        assert_eq!(cues[0].text, "Hello world");
        assert_eq!(cues[1].text, "Second line\nwith break");
        assert_eq!(active(&cues, 0.5).len(), 1);
        assert_eq!(active(&cues, 1.1).len(), 0);
    }

    fn data(name: &str) -> Subtitles {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data")
            .join(name);
        load_file(Arc::new(FileSource::open(&path).unwrap()), name).unwrap()
    }

    #[test]
    fn a_sup_file_shows_as_the_same_pictures_inside_a_video_do() {
        let (sup, mkv) = (data("pgs.sup").cues, data("pgs.mkv").cues);
        assert_eq!(sup.len(), mkv.len());
        for (a, b) in sup.iter().zip(&mkv) {
            assert!(
                (a.start - b.start).abs() < 1e-3 && (a.end - b.end).abs() < 1e-3,
                "{a:?} {b:?}"
            );
            assert_eq!(a.bitmaps, b.bitmaps);
        }
    }

    #[test]
    fn an_ass_file_keeps_its_styles_and_events_for_libass() {
        let subs = data("styled.ass");
        let header = subs.ass_header.expect("its styles");
        assert!(header.contains("Style: Sign,Inter,28"), "{header}");
        let texts: Vec<_> = subs.cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["Hello world", "A sign", "Second line\nwith break"]);
        assert!(
            subs.cues[1]
                .ass
                .as_deref()
                .is_some_and(|a| a.ends_with(r"Sign,,0,0,0,,{\pos(320,40)}A sign")),
            "{:?}",
            subs.cues[1].ass
        );
        let srt = data("subs.srt");
        assert!(srt.ass_header.is_none() && srt.cues.iter().all(|c| c.ass.is_none()));
    }

    #[test]
    fn a_video_carries_its_fonts() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/styled.mkv");
        let input = Input::open(
            Arc::new(FileSource::open(&path).unwrap()),
            "styled.mkv",
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let fonts = attached_fonts(&input);
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].name, "Inter-Regular.ttf");
        // A TrueType file's own first bytes.
        assert_eq!(fonts[0].data[..4], [0, 1, 0, 0]);
    }

    #[test]
    fn mp4_text_subtitles_decode() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/mov_text.mp4");
        let cues = load_file(Arc::new(FileSource::open(&path).unwrap()), "mov_text.mp4")
            .unwrap()
            .cues;
        let texts: Vec<_> = cues
            .iter()
            .map(|c| (c.start, c.end, c.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                (0.2, 1.0, "Hello world"),
                (
                    1.2,
                    1.9,
                    "Second line
with break"
                )
            ]
        );
    }

    #[test]
    fn a_picture_shows_until_cleared_or_replaced() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/pgs.mkv");
        let cues = load_file(Arc::new(FileSource::open(&path).unwrap()), "pgs.mkv")
            .unwrap()
            .cues;
        let times: Vec<_> = cues.iter().map(|c| (c.start, c.end)).collect();
        assert_eq!(times, [(0.5, 1.5), (2.0, 3.0), (3.0, 3.5)]);
        assert!(
            cues.iter()
                .all(|c| c.bitmaps.len() == 1 && c.text.is_empty())
        );
        assert_eq!(active(&cues, 1.0).len(), 1);
        assert_eq!(active(&cues, 1.7).len(), 0);
        assert_eq!(active(&cues, 2.5).len(), 1);
    }

    fn cue(start: f64, end: f64, text: &str) -> Cue {
        Cue {
            start,
            end,
            text: text.into(),
            bitmaps: Vec::new(),
            ass: None,
        }
    }

    #[test]
    fn text_cues_may_overlap() {
        let mut cues = Vec::new();
        add(&mut cues, cue(1.0, 4.0, "Over there"));
        add(&mut cues, cue(2.0, 3.0, "Sign"));
        add(&mut cues, cue(1.0, 4.0, "Over there"));
        assert_eq!(cues, [cue(1.0, 4.0, "Over there"), cue(2.0, 3.0, "Sign")]);
    }

    #[test]
    fn a_file_of_many_cues_loads_without_rescanning_them() {
        let mut cues = Vec::new();
        for i in 0..100_000 {
            add(&mut cues, cue(f64::from(i), f64::from(i) + 0.5, "Line"));
        }
        assert_eq!(cues.len(), 100_000);
        // A seek reading one again adds nothing.
        add(&mut cues, cue(500.0, 500.5, "Line"));
        assert_eq!(cues.len(), 100_000);
        assert_eq!(active(&cues, 500.2).len(), 1);
    }

    #[test]
    fn only_so_many_cues_show_at_once() {
        let mut cues = Vec::new();
        for i in 0..200 {
            add(
                &mut cues,
                cue(f64::from(i) * 0.01, 10.0, &format!("Line {i}")),
            );
        }
        assert_eq!(active(&cues, 5.0).len(), MAX_ACTIVE);
    }

    #[test]
    fn loads_embedded_mkv_subtitles() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hevc10_tb.mkv");
        let cues = load_file(Arc::new(FileSource::open(&path).unwrap()), "hevc10_tb.mkv")
            .unwrap()
            .cues;
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[1].text, "Second line\nwith break");
        assert!((cues[1].end - 1.9).abs() < 1e-3, "{}", cues[1].end);
    }
}
