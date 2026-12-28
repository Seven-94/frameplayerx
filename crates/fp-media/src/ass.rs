//! Styled ASS and SSA subtitles drawn with libass: a track's styles and
//! events in, a picture of the subtitles at a moment out.

use fp_ffmpeg_sys as ff;
use std::ffi::{CStr, CString, c_char, c_int, c_longlong, c_void};
use std::path::Path;

#[repr(C)]
struct Library {
    _private: [u8; 0],
}

#[repr(C)]
struct Renderer {
    _private: [u8; 0],
}

#[repr(C)]
struct Track {
    _private: [u8; 0],
}

/// `ASS_Image`: one alpha bitmap in one colour.
#[repr(C)]
struct Image {
    w: c_int,
    h: c_int,
    stride: c_int,
    bitmap: *const u8,
    /// RGBA, the alpha inverted (0 opaque).
    color: u32,
    dst_x: c_int,
    dst_y: c_int,
    next: *const Image,
    kind: c_int,
}

type MessageCallback = unsafe extern "C" fn(c_int, *const c_char, ff::LogVaList, *mut c_void);

const FONT_PROVIDER_NONE: c_int = 0;
const SHAPING_COMPLEX: c_int = 1;
/// libass's warnings and worse; it is chatty below.
const MESSAGE_LEVEL_WARN: c_int = 2;

unsafe extern "C" {
    fn ass_library_init() -> *mut Library;
    fn ass_library_done(library: *mut Library);
    fn ass_set_message_cb(library: *mut Library, cb: Option<MessageCallback>, data: *mut c_void);
    fn ass_set_extract_fonts(library: *mut Library, extract: c_int);
    fn ass_add_font(library: *mut Library, name: *const c_char, data: *const c_char, size: c_int);
    fn ass_renderer_init(library: *mut Library) -> *mut Renderer;
    fn ass_renderer_done(renderer: *mut Renderer);
    fn ass_set_frame_size(renderer: *mut Renderer, w: c_int, h: c_int);
    fn ass_set_storage_size(renderer: *mut Renderer, w: c_int, h: c_int);
    fn ass_set_shaper(renderer: *mut Renderer, level: c_int);
    fn ass_set_font_scale(renderer: *mut Renderer, scale: f64);
    fn ass_set_line_position(renderer: *mut Renderer, position: f64);
    fn ass_set_fonts(
        renderer: *mut Renderer,
        default_font: *const c_char,
        default_family: *const c_char,
        provider: c_int,
        config: *const c_char,
        update: c_int,
    );
    fn ass_render_frame(
        renderer: *mut Renderer,
        track: *mut Track,
        now: c_longlong,
        detect_change: *mut c_int,
    ) -> *const Image;
    fn ass_new_track(library: *mut Library) -> *mut Track;
    fn ass_free_track(track: *mut Track);
    fn ass_process_codec_private(track: *mut Track, data: *const c_char, size: c_int);
    fn ass_process_chunk(
        track: *mut Track,
        data: *const c_char,
        size: c_int,
        timecode: c_longlong,
        duration: c_longlong,
    );
}

// Microsoft's C library only has it as an inline function of its headers,
// and in this library beside it.
#[cfg_attr(windows, link(name = "legacy_stdio_definitions"))]
unsafe extern "C" {
    fn vsnprintf(buf: *mut c_char, size: usize, fmt: *const c_char, args: ff::LogVaList) -> c_int;
}

unsafe extern "C" fn message(
    level: c_int,
    fmt: *const c_char,
    args: ff::LogVaList,
    _: *mut c_void,
) {
    if level > MESSAGE_LEVEL_WARN {
        return;
    }
    let mut buf = [0 as c_char; 512];
    // SAFETY: libass passes a format and its arguments; vsnprintf truncates
    // and NUL-terminates.
    let line = unsafe {
        vsnprintf(buf.as_mut_ptr(), buf.len(), fmt, args);
        CStr::from_ptr(buf.as_ptr()).to_string_lossy()
    };
    log::info!(target: "libass", "{}", line.trim_end());
}

/// A font for the subtitles, as a video carries it.
pub struct Font {
    pub name: String,
    pub data: Vec<u8>,
}

/// Subtitles drawn at a moment: premultiplied sRGB RGBA, `width` by
/// `height`, at `x`, `y` in the frame.
#[derive(Debug, PartialEq)]
pub struct Picture {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What [`AssRenderer::render`] drew.
#[derive(Debug, PartialEq)]
pub enum Drawn {
    /// The same as the last time.
    Unchanged,
    /// Nothing shows.
    Nothing,
    Picture(Picture),
}

/// One ASS track and what draws it.
pub struct AssRenderer {
    library: *mut Library,
    renderer: *mut Renderer,
    track: *mut Track,
    frame: (u32, u32),
    /// Nothing drawn yet.
    fresh: bool,
}

// SAFETY: libass objects belong to this value alone, used from one thread
// at a time.
unsafe impl Send for AssRenderer {}

impl AssRenderer {
    /// A renderer for a track with `header` (its script info and styles),
    /// drawing with `fonts` and falling back to `default_font`, at `frame`
    /// pixels for a video stored at `storage`.
    pub fn new(
        header: &str,
        fonts: &[&Font],
        default_font: Option<&Path>,
        frame: (u32, u32),
        storage: (u32, u32),
    ) -> Option<AssRenderer> {
        // SAFETY: plain construction; each object is freed in Drop, and
        // libass copies every buffer it is handed.
        unsafe {
            let library = ass_library_init();
            if library.is_null() {
                return None;
            }
            ass_set_message_cb(library, Some(message), std::ptr::null_mut());
            // Fonts kept in an ASS file's [Fonts] section.
            ass_set_extract_fonts(library, 1);
            for f in fonts {
                let (Ok(name), Ok(size)) =
                    (CString::new(f.name.as_str()), c_int::try_from(f.data.len()))
                else {
                    continue;
                };
                ass_add_font(library, name.as_ptr(), f.data.as_ptr().cast(), size);
            }
            let renderer = ass_renderer_init(library);
            let track = ass_new_track(library);
            let r = AssRenderer {
                library,
                renderer,
                track,
                frame,
                fresh: true,
            };
            if renderer.is_null() || track.is_null() {
                return None;
            }
            let default =
                default_font.and_then(|p| CString::new(p.as_os_str().as_encoded_bytes()).ok());
            ass_set_fonts(
                renderer,
                default.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
                std::ptr::null(),
                FONT_PROVIDER_NONE,
                std::ptr::null(),
                1,
            );
            ass_set_shaper(renderer, SHAPING_COMPLEX);
            ass_set_frame_size(renderer, frame.0 as c_int, frame.1 as c_int);
            ass_set_storage_size(renderer, storage.0 as c_int, storage.1 as c_int);
            ass_process_codec_private(track, header.as_ptr().cast(), header.len() as c_int);
            Some(r)
        }
    }

    /// Text `scale` times the size the track gives it.
    pub fn set_font_scale(&mut self, scale: f64) {
        // SAFETY: a live renderer.
        unsafe { ass_set_font_scale(self.renderer, scale) };
    }

    /// Lifts lines at the bottom `percent` of the way up the frame.
    pub fn set_line_position(&mut self, percent: f64) {
        // SAFETY: a live renderer.
        unsafe { ass_set_line_position(self.renderer, percent.clamp(0.0, 100.0)) };
    }

    /// Adds an event, as FFmpeg's decoders give it ("ReadOrder,Layer,Style,
    /// ..."), shown from `start` to `end` seconds; one already added is
    /// left as it was.
    pub fn add_event(&mut self, line: &str, start: f64, end: f64) {
        let ms = |s: f64| (s * 1000.0).round() as c_longlong;
        // SAFETY: a live track; libass copies the line.
        unsafe {
            ass_process_chunk(
                self.track,
                line.as_ptr().cast(),
                line.len() as c_int,
                ms(start),
                ms(end - start).max(0),
            );
        }
    }

    /// The subtitles at `t` seconds.
    pub fn render(&mut self, t: f64) -> Drawn {
        let mut change: c_int = 0;
        // SAFETY: live renderer and track; the images stay valid until the
        // next call, and `composite` is done with them before then.
        let images = unsafe {
            ass_render_frame(
                self.renderer,
                self.track,
                (t * 1000.0).round() as c_longlong,
                &mut change,
            )
        };
        if change == 0 && !self.fresh {
            return Drawn::Unchanged;
        }
        self.fresh = false;
        // SAFETY: as above.
        unsafe { composite(images, self.frame) }.map_or(Drawn::Nothing, Drawn::Picture)
    }
}

impl Drop for AssRenderer {
    fn drop(&mut self) {
        // SAFETY: each pointer, where not null, is ours alone.
        unsafe {
            if !self.track.is_null() {
                ass_free_track(self.track);
            }
            if !self.renderer.is_null() {
                ass_renderer_done(self.renderer);
            }
            ass_library_done(self.library);
        }
    }
}

/// The images from `first` on laid over one another in the smallest
/// rectangle of the `frame` that holds them all.
///
/// # Safety
///
/// `first` is null or the head of a valid `ASS_Image` list.
unsafe fn composite(first: *const Image, frame: (u32, u32)) -> Option<Picture> {
    let mut images = Vec::new();
    let mut at = first;
    while !at.is_null() {
        // SAFETY: a node of the list, per the contract.
        let img = unsafe { &*at };
        if img.w > 0 && img.h > 0 && !img.bitmap.is_null() {
            images.push(img);
        }
        at = img.next;
    }
    let (fw, fh) = (frame.0 as i32, frame.1 as i32);
    let clip = |img: &Image| {
        (
            img.dst_x.clamp(0, fw),
            img.dst_y.clamp(0, fh),
            (img.dst_x + img.w).clamp(0, fw),
            (img.dst_y + img.h).clamp(0, fh),
        )
    };
    let (x0, y0, x1, y1) = images
        .iter()
        .map(|i| clip(i))
        .fold((fw, fh, 0, 0), |(a, b, c, d), (x0, y0, x1, y1)| {
            (a.min(x0), b.min(y0), c.max(x1), d.max(y1))
        });
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut rgba = vec![0u8; w * h * 4];
    for img in images {
        let (cx0, cy0, cx1, cy1) = clip(img);
        let [r, g, b, inv_a] = img.color.to_be_bytes().map(u32::from);
        let a = 255 - inv_a;
        if a == 0 {
            continue;
        }
        for y in cy0..cy1 {
            let src_row = (y - img.dst_y) as usize * img.stride as usize;
            let dst_row = (y - y0) as usize * w;
            for x in cx0..cx1 {
                // SAFETY: (x, y) lies within the image's w by h, rows `stride` apart.
                let coverage =
                    u32::from(unsafe { *img.bitmap.add(src_row + (x - img.dst_x) as usize) });
                let k = (coverage * a + 127) / 255;
                if k == 0 {
                    continue;
                }
                let px = &mut rgba[(dst_row + (x - x0) as usize) * 4..][..4];
                let keep = 255 - k;
                let over =
                    |src: u32, dst: u8| ((src * k + u32::from(dst) * keep + 127) / 255) as u8;
                px[0] = over(r, px[0]);
                px[1] = over(g, px[1]);
                px[2] = over(b, px[2]);
                px[3] = (k + (u32::from(px[3]) * keep + 127) / 255) as u8;
            }
        }
    }
    Some(Picture {
        x: x0 as u32,
        y: y0 as u32,
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitle::load_file;
    use fp_core::source::FileSource;
    use std::sync::Arc;

    fn styled() -> AssRenderer {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = dir.join("tests/data/styled.ass");
        let subs = load_file(
            Arc::new(FileSource::open(&path).unwrap()),
            "styled.ass",
            None,
        )
        .unwrap();
        let inter = Font {
            name: "Inter-Regular.ttf".into(),
            data: std::fs::read(dir.join("../frameplayerx/assets/fonts/Inter-Regular.ttf"))
                .unwrap(),
        };
        let header = subs.ass_header.unwrap();
        let mut r = AssRenderer::new(&header, &[&inter], None, (640, 360), (640, 360)).unwrap();
        for c in &subs.cues {
            r.add_event(c.ass.as_deref().unwrap(), c.start, c.end);
        }
        r
    }

    fn picture(d: Drawn) -> Picture {
        match d {
            Drawn::Picture(p) => p,
            other => panic!("drew {other:?}"),
        }
    }

    #[test]
    fn each_line_is_drawn_where_and_as_its_style_puts_it() {
        let mut r = styled();
        // The dialogue alone, white, near the bottom.
        let p = picture(r.render(0.3));
        assert!(p.y > 250 && p.y + p.height <= 360, "{p:?}");
        assert!(
            p.rgba
                .chunks(4)
                .any(|px| px[3] > 240 && px[..3] == [px[3]; 3])
        );
        // The same moment again changes nothing.
        assert_eq!(r.render(0.3), Drawn::Unchanged);
        // With the sign at the top, in yellow.
        let p = picture(r.render(0.6));
        assert!(
            p.y < 60 && p.y + p.height > 300,
            "{:?}",
            (p.x, p.y, p.width, p.height)
        );
        assert!(
            p.rgba
                .chunks(4)
                .any(|px| px[3] > 240 && px[0] > 240 && px[1] > 240 && px[2] < 16)
        );
        // Nothing between lines.
        assert_eq!(r.render(1.95), Drawn::Nothing);
    }

    #[test]
    fn subtitle_size_scales_the_text() {
        let mut r = styled();
        let small = picture(r.render(0.3)).height;
        r.set_font_scale(2.0);
        let big = picture(r.render(0.3)).height;
        assert!(big > small * 3 / 2, "{small} {big}");
    }
}
