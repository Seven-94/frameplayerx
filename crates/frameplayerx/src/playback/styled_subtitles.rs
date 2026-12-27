//! ASS and SSA subtitles drawn with libass onto a flat picture, where their
//! file puts them, in their own fonts, colours and effects.

use crossbeam_channel::{Receiver, Sender, unbounded};
use fp_media::ass::{AssRenderer, Drawn, Font};
use fp_media::subtitle::Cue;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

/// The widest or tallest they are drawn, in pixels: finer than the screen
/// shows them.
const MAX_SIDE: u32 = 1920;

/// The highest Subtitle height goes (`ui::player`), which lifts the
/// bottom lines to the top of the picture.
const TOP_HEIGHT: f32 = 40.0;

/// What the frame loop hands the thread that draws.
enum Request {
    Event { line: String, start: f64, end: f64 },
    Style { size: f32, height: f32 },
    Draw(f64),
}

/// One ASS track, drawn on a thread of its own: animated typesetting can
/// take libass longer than a frame.
pub struct StyledSubtitles {
    to: Sender<Request>,
    from: Receiver<Drawn>,
    frame: (u32, u32),
    /// The events handed over, by start and line.
    added: HashSet<u64>,
    style: (f32, f32),
    asked: f64,
}

impl StyledSubtitles {
    /// Starts drawing the track with `header` (its script info and styles)
    /// for a picture `picture` pixels wide and high, the video being stored
    /// at `storage`. The thread first reads the fonts: the video's own,
    /// those its styles name that the headset has, and Noto Sans CJK.
    pub fn start(
        header: Arc<str>,
        video_fonts: Arc<Vec<Font>>,
        picture: (u32, u32),
        storage: (u32, u32),
    ) -> StyledSubtitles {
        let frame = frame_size(picture);
        let (to, requests) = unbounded();
        let (drawn, from) = unbounded();
        let spawned = std::thread::Builder::new()
            .name("fp-libass".into())
            .spawn(move || {
                if let Some(r) = load(&header, &video_fonts, frame, storage) {
                    serve(r, &requests, &drawn);
                }
            });
        if let Err(e) = spawned {
            log::error!("styled subtitles: no thread: {e}");
        }
        StyledSubtitles {
            to,
            from,
            frame,
            added: HashSet::new(),
            style: (f32::NAN, f32::NAN),
            asked: f64::NAN,
        }
    }

    /// The picture's size as drawn.
    pub fn frame(&self) -> (u32, u32) {
        self.frame
    }

    /// Hands over the events of `cues` not seen before, `size` and `height`
    /// (Settings' Subtitle size and height) and the time `t` to draw, and
    /// returns the newest of what has been drawn since the last call.
    pub fn draw(&mut self, cues: &[Cue], t: f64, size: f32, height: f32) -> Option<Drawn> {
        for c in cues {
            for line in c.ass.iter().flat_map(|a| a.split('\n')) {
                let mut key = std::hash::DefaultHasher::new();
                (c.start.to_bits(), line).hash(&mut key);
                if self.added.insert(key.finish()) {
                    let _ = self.to.send(Request::Event {
                        line: line.to_string(),
                        start: c.start,
                        end: c.end,
                    });
                }
            }
        }
        if (size, height) != self.style {
            self.style = (size, height);
            let _ = self.to.send(Request::Style { size, height });
            self.asked = f64::NAN;
        }
        if t != self.asked {
            self.asked = t;
            let _ = self.to.send(Request::Draw(t));
        }
        self.from.try_iter().last()
    }
}

/// The renderer for the track, with its fonts.
fn load(
    header: &str,
    video_fonts: &[Font],
    frame: (u32, u32),
    storage: (u32, u32),
) -> Option<AssRenderer> {
    let mut fonts: Vec<Font> = Vec::new();
    // A family the video carries comes from its own font, not one installed
    // under the same name.
    let carried = families(video_fonts);
    for name in style_fonts(header) {
        if carried.iter().any(|f| f.eq_ignore_ascii_case(&name)) {
            continue;
        }
        if let Some(f) = installed_font(&name) {
            fonts.push(f);
        }
    }
    let fonts: Vec<&Font> = video_fonts.iter().chain(&fonts).collect();
    let default = default_font();
    let r = AssRenderer::new(header, &fonts, default.as_deref(), frame, storage);
    match &r {
        Some(_) => log::info!(
            "styled subtitles: {} fonts, drawn at {}x{}",
            fonts.len(),
            frame.0,
            frame.1
        ),
        None => log::warn!("styled subtitles: libass could not start"),
    }
    r
}

/// The family names `fonts` give themselves, from their name tables.
fn families(fonts: &[Font]) -> Vec<String> {
    let mut db = cosmic_text::fontdb::Database::new();
    for f in fonts {
        db.load_font_data(f.data.clone());
    }
    db.faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .collect()
}

/// Draws what the frame loop asks for until it lets go, only the latest
/// time of those waiting.
fn serve(mut r: AssRenderer, requests: &Receiver<Request>, drawn: &Sender<Drawn>) {
    while let Ok(first) = requests.recv() {
        let mut at = None;
        for request in std::iter::once(first).chain(requests.try_iter()) {
            match request {
                Request::Event { line, start, end } => r.add_event(&line, start, end),
                Request::Style { size, height } => {
                    r.set_font_scale(f64::from(size));
                    r.set_line_position(line_position(height));
                }
                Request::Draw(t) => at = Some(t),
            }
        }
        if let Some(t) = at {
            let d = r.render(t);
            if d != Drawn::Unchanged && drawn.send(d).is_err() {
                return;
            }
        }
    }
}

/// How far up libass lifts the bottom lines, as a share of the picture's
/// height: from none at the usual Subtitle height to the top at its highest.
fn line_position(height: f32) -> f64 {
    let usual = fp_core::view::ViewSettings::default().subtitle_height;
    f64::from(((height - usual) / (TOP_HEIGHT - usual) * 100.0).clamp(0.0, 100.0))
}

/// `picture` shrunk to at most [`MAX_SIDE`] on its longer side.
fn frame_size(picture: (u32, u32)) -> (u32, u32) {
    let (w, h) = (picture.0.max(1), picture.1.max(1));
    let scale = (MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
    (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    )
}

/// The fonts the track's styles name (`Style:` lines' Fontname).
fn style_fonts(header: &str) -> Vec<String> {
    let mut column = None;
    let mut names: Vec<String> = Vec::new();
    for line in header.lines().map(str::trim) {
        if line.starts_with('[') {
            column = None;
        } else if let Some(format) = line.strip_prefix("Format:") {
            column = format
                .split(',')
                .position(|f| f.trim().eq_ignore_ascii_case("Fontname"));
        } else if let (Some(style), Some(i)) = (line.strip_prefix("Style:"), column)
            && let Some(name) = style.split(',').nth(i)
        {
            // An @ asks for the font turned for vertical text.
            let name = name.trim().trim_start_matches('@');
            if !name.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// fontconfig's file and families for `pattern`.
#[cfg(not(windows))]
fn fc_match(pattern: &str) -> Option<(PathBuf, String)> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{file}\n%{family}", pattern])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (file, families) = text.split_once('\n')?;
    Some((PathBuf::from(file), families.to_string()))
}

/// The file of the installed font of family `name`, only when the headset
/// has that family: fontconfig's nearest other would be read under its own
/// name.
#[cfg(not(windows))]
fn installed_file(name: &str) -> Option<PathBuf> {
    let (file, families) = fc_match(name)?;
    families
        .split(',')
        .any(|f| f.trim().eq_ignore_ascii_case(name))
        .then_some(file)
}

#[cfg(windows)]
use crate::platform::win::fonts::installed as installed_file;

fn installed_font(name: &str) -> Option<Font> {
    let file = installed_file(name)?;
    Some(Font {
        name: file.file_name()?.to_string_lossy().into_owned(),
        data: std::fs::read(&file).ok()?,
    })
}

/// The font for text whose own font is missing: Noto Sans CJK, which has
/// Latin, Greek and Cyrillic too, else the system's sans-serif.
#[cfg(not(windows))]
fn default_font() -> Option<PathBuf> {
    ["Noto Sans CJK JP", "sans-serif"]
        .into_iter()
        .filter_map(fc_match)
        .map(|(file, _)| file)
        .find(|f| f.is_file())
}

/// The font for text whose own font is missing: Microsoft YaHei, which has
/// the most scripts of Windows's own, else Arial.
#[cfg(windows)]
fn default_font() -> Option<PathBuf> {
    ["msyh.ttc", "arial.ttf"]
        .into_iter()
        .find_map(crate::platform::win::fonts::file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_videos_fonts_go_by_the_families_they_name() {
        let inter = Font {
            name: "Inter-Regular.ttf".into(),
            data: crate::ui::theme::INTER_REGULAR.to_vec(),
        };
        assert_eq!(families(&[inter]), ["Inter"]);
        assert!(families(&[]).is_empty());
    }

    #[test]
    fn the_thread_draws_what_the_frame_loop_asks_for() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fp-media/tests/data/styled.ass");
        let source = fp_core::source::FileSource::open(&path).unwrap();
        let subs = fp_media::subtitle::load_file(Arc::new(source), "styled.ass", None).unwrap();
        let inter = Font {
            name: "Inter-Regular.ttf".into(),
            data: crate::ui::theme::INTER_REGULAR.to_vec(),
        };
        let mut styled = StyledSubtitles::start(
            subs.ass_header.unwrap(),
            Arc::new(vec![inter]),
            (640, 360),
            (640, 360),
        );
        let height = fp_core::view::ViewSettings::default().subtitle_height;
        let deadline = Instant::now() + Duration::from_secs(10);
        let drawn = loop {
            if let Some(d) = styled.draw(&subs.cues, 0.3, 1.0, height) {
                break d;
            }
            assert!(Instant::now() < deadline, "nothing drawn");
            std::thread::sleep(Duration::from_millis(10));
        };
        // The dialogue, near the bottom of the picture.
        assert!(
            matches!(&drawn, Drawn::Picture(p) if p.y > 250),
            "{drawn:?}"
        );
    }

    #[test]
    fn the_styles_name_their_fonts_once_each() {
        let header = "[Script Info]\nPlayResX: 1920\n\n[V4+ Styles]\n\
            Format: Name, Fontname, Fontsize, PrimaryColour\n\
            Style: Default,Open Sans Semibold,72,&H00FFFFFF\n\
            Style: Sign,@MS Gothic,48,&H00FFFFFF\n\
            Style: Top,open sans semibold,72,&H00FFFFFF\n\n\
            [Events]\nFormat: Layer, Start, End, Style, Text\n";
        assert_eq!(style_fonts(header), ["Open Sans Semibold", "MS Gothic"]);
    }

    #[test]
    fn subtitle_height_lifts_the_bottom_lines_from_its_usual_place_to_the_top() {
        let usual = fp_core::view::ViewSettings::default().subtitle_height;
        assert_eq!(line_position(usual), 0.0);
        assert_eq!(line_position(usual - 10.0), 0.0);
        assert_eq!(line_position(TOP_HEIGHT), 100.0);
    }

    #[test]
    fn a_large_picture_is_drawn_at_most_1920_across() {
        assert_eq!(frame_size((3840, 2160)), (1920, 1080));
        assert_eq!(frame_size((1280, 720)), (1280, 720));
        assert_eq!(frame_size((1080, 1920)), (1080, 1920));
    }
}
