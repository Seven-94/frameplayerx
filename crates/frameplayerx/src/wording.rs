//! What the app calls things, in the interface's language: times, sizes,
//! dates, video formats, languages and titles.

use fp_core::disc;
use fp_core::format::{Evidence, Projection, StereoLayout, VideoFormat};

/// `h:mm:ss` or `m:ss`.
pub fn fmt_time(t: f64) -> String {
    let t = if t.is_finite() { t.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (t / 3600, (t / 60) % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn fmt_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        tr!("size-gb", n = format!("{:.1}", b / 1e9))
    } else if b >= 1e6 {
        tr!("size-mb", n = format!("{:.0}", b / 1e6))
    } else {
        tr!("size-kb", n = format!("{:.0}", b / 1e3))
    }
}

/// A Unix time as a short date ("12 Oct 2026").
pub fn fmt_date(unix: i64) -> String {
    let (y, m, d) = fp_sources::timeutil::civil_from_days(unix.div_euclid(86_400));
    tr!("date-short", day = d, month = m, year = y)
}

fn projection_name(p: Projection) -> String {
    match p {
        Projection::Flat => tr!("format-flat").to_string(),
        Projection::Equirect { h_fov, .. } => format!("{}°", h_fov.round()),
        Projection::Fisheye { fov } => {
            let fov = format!("{}", fov.round());
            tr!("format-short-fisheye", fov = fov)
        }
        Projection::Eac { h_fov } if h_fov >= 360.0 => "YouTube 360°".to_string(),
        Projection::Eac { h_fov } => format!("EAC {}°", h_fov.round()),
    }
}

/// A video format, as the format panels name it ("180° side by side").
pub fn format_label(f: &VideoFormat) -> String {
    let projection = projection_name(f.projection);
    let stereo = layout_name(f.stereo);
    tr!("format-label", projection = projection, stereo = stereo)
}

/// A stereo layout's full name ("3D side by side").
pub fn layout_name(stereo: StereoLayout) -> &'static str {
    match stereo {
        StereoLayout::Mono => tr!("format-2d"),
        StereoLayout::SideBySide => tr!("format-3d-sbs"),
        StereoLayout::HalfSideBySide => tr!("format-3d-half-sbs"),
        StereoLayout::TopBottom => tr!("format-3d-tb"),
        StereoLayout::HalfTopBottom => tr!("format-3d-half-tb"),
        StereoLayout::FrameSequential => tr!("format-3d-frame-sequential"),
    }
}

/// Where a video's format came from.
pub fn evidence_label(e: Evidence) -> &'static str {
    match e {
        Evidence::User => tr!("evidence-user"),
        Evidence::Metadata => tr!("evidence-metadata"),
        Evidence::FileName => tr!("evidence-file-name"),
        Evidence::Picture => tr!("evidence-picture"),
        Evidence::AspectRatio => tr!("evidence-shape"),
        Evidence::Default => tr!("evidence-default"),
    }
}

/// A video format in a few characters, for badges: "2D", "180° 3D",
/// "360°", "Fisheye 190° 3D".
pub fn format_short(f: &VideoFormat) -> String {
    let stereo = f.stereo != StereoLayout::Mono;
    match (f.projection, stereo) {
        (Projection::Flat, true) => "3D".into(),
        (Projection::Flat, false) => "2D".into(),
        (p, true) => format!("{} 3D", projection_name(p)),
        (p, false) => projection_name(p),
    }
}

/// A video stream's codec, as the player names it.
pub fn video_codec(v: &fp_media::StreamInfo) -> String {
    let codec = match v.codec.as_str() {
        "hevc" => "HEVC",
        "h264" => "H.264",
        "av1" => "AV1",
        "vp9" => "VP9",
        c => c,
    };
    // 3D Blu-ray and spatial video: a second view, decoded side by side.
    if v.mvc {
        format!("{codec} MVC")
    } else if v.mv_hevc {
        "MV-HEVC".to_string()
    } else {
        codec.to_string()
    }
}

/// Words that name a video's format in its file name, dropped from titles
/// ("Aurora Timelapse_360_TB" → "Aurora Timelapse").
const FORMAT_WORDS: &[&str] = &[
    "180",
    "190",
    "200",
    "220",
    "360",
    "2d",
    "3d",
    "3dh",
    "3dv",
    "sbs",
    "hsbs",
    "fsbs",
    "lr",
    "rl",
    "tb",
    "bt",
    "ou",
    "ab",
    "htb",
    "vr",
    "vr180",
    "vr360",
    "mono",
    "stereo",
    "fisheye",
    "fisheye190",
    "fisheye200",
    "mkx200",
    "mkx220",
    "rf52",
    "eac",
    "4k",
    "5k",
    "6k",
    "7k",
    "8k",
    "12k",
    "60fps",
    "30fps",
    "hevc",
    "h265",
    "x265",
    "h264",
    "x264",
    "av1",
];

/// A file-derived title as shown in the UI: separators as spaces, trailing
/// format tags dropped. Keeps the original when nothing else would remain.
pub fn display_title(raw: &str) -> String {
    if let Some((film, title)) = disc::split_name(raw) {
        return disc::name(&display_title(film), title);
    }
    let spaced: String = raw
        .chars()
        .map(|c| if c == '_' || c == '.' { ' ' } else { c })
        .collect();
    let is_tag = |w: &&str| {
        let w = w.trim_matches(['-', '(', ')', '[', ']']);
        FORMAT_WORDS.iter().any(|f| f.eq_ignore_ascii_case(w))
    };
    let mut words: Vec<&str> = spaced.split_whitespace().collect();
    if words.iter().all(is_tag) {
        return raw.to_string();
    }
    while words.last().is_some_and(is_tag) {
        words.pop();
    }
    let out = words.join(" ");
    let out = out.trim_end_matches([' ', '-']).to_string();
    if out.is_empty() { raw.to_string() } else { out }
}

/// A language's name in the interface's language, by its code (see
/// [`fp_core::language::LANGUAGES`]).
pub fn language_name(code: &str) -> Option<String> {
    Some(
        match code {
            "sq" => tr!("language-sq"),
            "ar" => tr!("language-ar"),
            "hy" => tr!("language-hy"),
            "eu" => tr!("language-eu"),
            "bn" => tr!("language-bn"),
            "bs" => tr!("language-bs"),
            "bg" => tr!("language-bg"),
            "my" => tr!("language-my"),
            "ca" => tr!("language-ca"),
            "zh" => tr!("language-zh"),
            "hr" => tr!("language-hr"),
            "cs" => tr!("language-cs"),
            "da" => tr!("language-da"),
            "nl" => tr!("language-nl"),
            "en" => tr!("language-en"),
            "et" => tr!("language-et"),
            "tl" => tr!("language-tl"),
            "fi" => tr!("language-fi"),
            "fr" => tr!("language-fr"),
            "gl" => tr!("language-gl"),
            "ka" => tr!("language-ka"),
            "de" => tr!("language-de"),
            "el" => tr!("language-el"),
            "gu" => tr!("language-gu"),
            "he" => tr!("language-he"),
            "hi" => tr!("language-hi"),
            "hu" => tr!("language-hu"),
            "is" => tr!("language-is"),
            "id" => tr!("language-id"),
            "ga" => tr!("language-ga"),
            "it" => tr!("language-it"),
            "ja" => tr!("language-ja"),
            "kn" => tr!("language-kn"),
            "kk" => tr!("language-kk"),
            "km" => tr!("language-km"),
            "ko" => tr!("language-ko"),
            "lo" => tr!("language-lo"),
            "lv" => tr!("language-lv"),
            "lt" => tr!("language-lt"),
            "mk" => tr!("language-mk"),
            "ms" => tr!("language-ms"),
            "ml" => tr!("language-ml"),
            "mr" => tr!("language-mr"),
            "mn" => tr!("language-mn"),
            "ne" => tr!("language-ne"),
            "no" => tr!("language-no"),
            "fa" => tr!("language-fa"),
            "pl" => tr!("language-pl"),
            "pt" => tr!("language-pt"),
            "pa" => tr!("language-pa"),
            "ro" => tr!("language-ro"),
            "ru" => tr!("language-ru"),
            "sr" => tr!("language-sr"),
            "si" => tr!("language-si"),
            "sk" => tr!("language-sk"),
            "sl" => tr!("language-sl"),
            "es" => tr!("language-es"),
            "sw" => tr!("language-sw"),
            "sv" => tr!("language-sv"),
            "ta" => tr!("language-ta"),
            "te" => tr!("language-te"),
            "th" => tr!("language-th"),
            "tr" => tr!("language-tr"),
            "uk" => tr!("language-uk"),
            "ur" => tr!("language-ur"),
            "uz" => tr!("language-uz"),
            "vi" => tr!("language-vi"),
            "cy" => tr!("language-cy"),
            _ => return None,
        }
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_a_track_can_be_in_has_a_name() {
        for (code, english, _) in fp_core::language::LANGUAGES {
            assert!(language_name(code).is_some(), "{english}");
        }
    }

    #[test]
    fn times() {
        assert_eq!(fmt_time(0.0), "0:00");
        assert_eq!(fmt_time(65.4), "1:05");
        assert_eq!(fmt_time(3600.0 + 61.0), "1:01:01");
        assert_eq!(fmt_time(f64::NAN), "0:00");
        assert_eq!(fmt_size(1_500_000_000), "1.5 GB");
        assert_eq!(fmt_date(0), "1 Jan 1970");
        assert_eq!(fmt_date(1_791_763_200), "12 Oct 2026");
    }

    #[test]
    fn titles_drop_format_tags() {
        assert_eq!(display_title("Aurora Timelapse_360_TB"), "Aurora Timelapse");
        assert_eq!(
            display_title("Sunset Beach Walk_180_LR"),
            "Sunset Beach Walk"
        );
        assert_eq!(display_title("my.trip.8K.180.SBS"), "my trip");
        assert_eq!(display_title("Garden Party"), "Garden Party");
        // A tag-only name stays as it was.
        assert_eq!(display_title("180_SBS"), "180_SBS");
        // Tags mid-title stay: only trailing ones are format.
        assert_eq!(display_title("Top 360 Moments_LR"), "Top 360 Moments");
        // A disc title's number comes after them.
        assert_eq!(display_title("My_Film_3D · 00801"), "My Film · 00801");
    }
}
