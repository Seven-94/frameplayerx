//! The open video's subtitles: on a panel in the room, or for ASS and SSA
//! ones drawn onto a flat picture.

use super::panels::panel;
use crate::jobs::Jobs;
use crate::playback::styled_subtitles::StyledSubtitles;
use crate::playback::{self, Playback};
use crate::ui;
use crate::ui::subtitle_text::SubtitleText;
use crate::world::{Panel, place};
use fp_core::format::Projection;
use fp_media::ass::Drawn;
use fp_render::{QuadDraw, Renderer, SubtitleOverlay};
use glam::{Mat4, Vec2};
use std::sync::Arc;

pub(super) struct Subtitles {
    pub(super) panel: Panel,
    /// What the panel was last painted for.
    shown: String,
    textures: Vec<egui::TextureHandle>,
    /// The panel holds a 3D video's pictures, an eye's on each half.
    split: bool,
    /// Sets text in any script, once its fonts have loaded.
    shaper: Option<SubtitleText>,
    fonts: Jobs<SubtitleText>,
    /// ASS or SSA subtitles drawn onto a flat picture.
    styled: Option<StyledSubtitles>,
    /// The opened video and the track `styled` draws.
    styled_for: Option<(u64, Arc<str>)>,
    /// They are on the picture.
    styled_shown: bool,
}

impl Subtitles {
    pub(super) fn new() -> Self {
        let panel = panel([1600, 320], 1.6, 1.0);
        panel
            .ctx
            .style_mut(|s| s.visuals.panel_fill = egui::Color32::TRANSPARENT);
        let fonts = Jobs::new();
        fonts.spawn("fp-fonts", SubtitleText::load);
        Self {
            panel,
            shown: String::new(),
            textures: Vec::new(),
            split: false,
            shaper: None,
            fonts,
            styled: None,
            styled_for: None,
            styled_shown: false,
        }
    }

    /// Another video opened: its first subtitle is painted, whatever it says.
    pub(super) fn new_video(&mut self) {
        self.shown.clear();
    }

    /// Shows none, with no video open.
    pub(super) fn hide(&mut self, renderer: &mut Renderer) {
        self.panel.visible = false;
        self.hide_styled(renderer);
    }

    /// Shows what `p`, the video opened `seq`th, has to show now, placed from
    /// `anchor`.
    pub(super) fn show(
        &mut self,
        p: &Playback,
        seq: u64,
        renderer: &mut Renderer,
        time: f64,
        anchor: Mat4,
        s: &fp_core::view::ViewSettings,
    ) {
        if self.shaper.is_none() {
            self.shaper = self.fonts.poll().pop();
        }
        let cues = p.player.subtitles();
        // ASS and SSA on a flat picture are drawn onto it where their file
        // puts them, and the strip shows nothing of them.
        if let Some(header) = p
            .player
            .ass_header()
            .filter(|_| p.format.projection == Projection::Flat)
        {
            let t = p.player.subtitle_time();
            let fonts = p.player.fonts();
            let video = p
                .player
                .info()
                .video_stream()
                .map(|v| styled_video(v, p.format.stereo, fonts));
            self.panel.visible = false;
            self.draw_styled(renderer, (seq, header), video, &cues, t, s);
            return;
        }
        self.hide_styled(renderer);
        let pictures = cues.iter().any(|c| !c.bitmaps.is_empty());
        let video = p.player.info().video_stream();
        let pixel_aspect = video.map_or(1.0, |v| v.pixel_aspect as f32);
        let stereo = video
            .filter(|_| pictures)
            .and_then(|v| playback::subtitles::StereoSubs::of(v, &p.format, s));
        self.split = stereo.is_some();
        let colour = s
            .subtitle_colour
            .unwrap_or(fp_core::view::SUBTITLE_COLOUR)
            .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        let key: String = cues
            .iter()
            .map(|c| format!("{}|{}|{};", c.start, c.text, c.bitmaps.len()))
            .chain(stereo.map(|s| format!("{s:?}")))
            .chain(std::iter::once(format!("{colour:?}")))
            .collect();
        self.panel.visible = !cues.is_empty();
        let (d, size, y) = subtitle_placement(s);
        self.panel.size = size;
        self.panel.pose = place(anchor, 0.0, d, y, 0.0);
        if key != self.shown && self.panel.visible {
            self.shown = key;
            let textures = &mut self.textures;
            let shaper = &mut self.shaper;
            if let Err(e) = self.panel.paint(renderer, time, |ctx| {
                ui::player::subtitles(
                    ctx,
                    &cues,
                    textures,
                    shaper.as_mut(),
                    stereo.as_ref(),
                    pixel_aspect,
                    egui::Color32::from_rgb(colour[0], colour[1], colour[2]),
                );
            }) {
                log::error!("subtitles: {e}");
            }
        }
    }

    /// The panel as the eyes see it, fading in like the others (one that
    /// never fades in is never drawn).
    pub(super) fn quads(&mut self, dt: f32) -> Vec<QuadDraw> {
        self.panel.update_fade(dt);
        let Some(q) = self.panel.quad().filter(|_| self.panel.visible) else {
            return Vec::new();
        };
        if !self.split {
            return vec![q];
        }
        // Each eye sees its half of the panel, as with a 3D video.
        vec![
            QuadDraw {
                uv: [Vec2::ZERO, Vec2::new(0.5, 1.0)],
                eye: Some(0),
                ..q
            },
            QuadDraw {
                uv: [Vec2::new(0.5, 0.0), Vec2::ONE],
                eye: Some(1),
                ..q
            },
        ]
    }

    /// Draws an ASS track (which video's, and its header) onto the picture at
    /// `t` from `cues`, on its own thread, and lays the newest drawing over it.
    fn draw_styled(
        &mut self,
        renderer: &mut Renderer,
        track: (u64, Arc<str>),
        video: Option<StyledVideo>,
        cues: &[fp_media::Cue],
        t: f64,
        s: &fp_core::view::ViewSettings,
    ) {
        let fps = video.as_ref().map_or(0.0, |v| v.fps);
        let current = self
            .styled_for
            .as_ref()
            .is_some_and(|(seq, header)| *seq == track.0 && Arc::ptr_eq(header, &track.1));
        if !current {
            self.hide_styled(renderer);
            let Some(v) = video else {
                return;
            };
            self.styled = Some(StyledSubtitles::start(
                track.1.clone(),
                v.fonts,
                v.picture,
                v.storage,
            ));
            self.styled_for = Some(track);
        }
        let Some(styled) = &mut self.styled else {
            return;
        };
        // Once a frame of the video: drawing more often shows nothing new.
        let t = if fps > 0.0 {
            (t * fps).floor() / fps
        } else {
            t
        };
        let Some(drawn) = styled.draw(cues, t, s.subtitle_size, s.subtitle_height) else {
            return;
        };
        let (fw, fh) = styled.frame();
        let overlay = match &drawn {
            Drawn::Unchanged => return,
            Drawn::Nothing => None,
            Drawn::Picture(p) => Some(SubtitleOverlay {
                rgba: &p.rgba,
                width: p.width,
                height: p.height,
                rect: [
                    p.x as f32 / fw as f32,
                    p.y as f32 / fh as f32,
                    (p.x + p.width) as f32 / fw as f32,
                    (p.y + p.height) as f32 / fh as f32,
                ],
            }),
        };
        self.styled_shown = overlay.is_some();
        if let Err(e) = renderer.set_subtitle_overlay(overlay) {
            log::error!("styled subtitles: {e}");
        }
    }

    /// Takes styled subtitles off the picture and forgets their track.
    fn hide_styled(&mut self, renderer: &mut Renderer) {
        self.styled = None;
        self.styled_for = None;
        if std::mem::take(&mut self.styled_shown)
            && let Err(e) = renderer.set_subtitle_overlay(None)
        {
            log::error!("styled subtitles: {e}");
        }
    }
}

/// What styled subtitles are drawn for: a video's upright picture as
/// shown and its size as stored, in pixels, its frame rate and the fonts it
/// carries.
struct StyledVideo {
    picture: (u32, u32),
    storage: (u32, u32),
    fps: f64,
    fonts: Arc<Vec<fp_media::ass::Font>>,
}

fn styled_video(
    v: &fp_media::StreamInfo,
    stereo: fp_core::format::StereoLayout,
    fonts: Arc<Vec<fp_media::ass::Font>>,
) -> StyledVideo {
    let (picture, storage) = eye_picture(stereo, (v.width, v.height), v.pixel_aspect, v.rotation);
    StyledVideo {
        picture,
        storage,
        fps: v.fps,
        fonts,
    }
}

/// One eye's upright picture as shown and its size as stored, in pixels,
/// for a frame of `size` in the `stereo` layout: subtitles are drawn for an
/// eye's picture, not for a frame that holds both side by side or one above
/// the other.
fn eye_picture(
    stereo: fp_core::format::StereoLayout,
    size: (u32, u32),
    pixel_aspect: f64,
    rotation: u32,
) -> ((u32, u32), (u32, u32)) {
    let eyes = playback::subtitles::StereoSubs {
        layout: stereo,
        canvas: size,
        swap_eyes: false,
        in_2d: false,
    };
    let ((w, h), (sx, sy)) = eyes.half();
    let wide = (f64::from(w) * f64::from(sx) * pixel_aspect.max(0.01)).round() as u32;
    let tall = (f64::from(h) * f64::from(sy)).round() as u32;
    if rotation % 180 == 90 {
        ((tall, wide), (h, w))
    } else {
        ((wide, tall), (w, h))
    }
}

/// The subtitles' depth, size and the height of their middle, in metres.
/// Text sits on the panel's bottom edge, so that edge stays put as the size
/// changes.
fn subtitle_placement(s: &fp_core::view::ViewSettings) -> (f32, Vec2, f32) {
    let d = s.subtitle_distance.clamp(0.5, 20.0);
    let w = 0.9 * d * s.subtitle_size.clamp(0.25, 4.0);
    let size = Vec2::new(w, w * 320.0 / 1600.0);
    let bottom = d * s.subtitle_height.clamp(-80.0, 80.0).to_radians().tan();
    (d, size, bottom + size.y / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_subtitles_are_drawn_for_one_eyes_picture() {
        use fp_core::format::StereoLayout as S;
        let at = |s, size| eye_picture(s, size, 1.0, 0);
        assert_eq!(at(S::Mono, (1920, 1080)), ((1920, 1080), (1920, 1080)));
        // Full side by side and top-bottom: half the frame each.
        assert_eq!(
            at(S::SideBySide, (3840, 1080)),
            ((1920, 1080), (1920, 1080))
        );
        assert_eq!(at(S::TopBottom, (1920, 2160)), ((1920, 1080), (1920, 1080)));
        // Half: each eye stored squeezed, shown at the frame's shape.
        assert_eq!(
            at(S::HalfSideBySide, (1920, 1080)),
            ((1920, 1080), (960, 1080))
        );
        assert_eq!(
            at(S::HalfTopBottom, (1920, 1080)),
            ((1920, 1080), (1920, 540))
        );
        // Anamorphic and turned.
        assert_eq!(
            eye_picture(S::Mono, (720, 480), 1.5, 0),
            ((1080, 480), (720, 480))
        );
        assert_eq!(
            eye_picture(S::Mono, (1920, 1080), 1.0, 90),
            ((1080, 1920), (1080, 1920))
        );
    }

    #[test]
    fn subtitles_grow_up_from_their_bottom_and_keep_their_angles_at_any_depth() {
        use fp_core::view::ViewSettings;
        let s = ViewSettings::default();
        let bottom = |(d, size, y): (f32, Vec2, f32)| ((y - size.y / 2.0) / d).atan().to_degrees();
        let width = |(d, size, _): (f32, Vec2, f32)| size.x / d;
        let usual = subtitle_placement(&s);
        assert!((bottom(usual) - s.subtitle_height).abs() < 1e-3);

        let big = subtitle_placement(&ViewSettings {
            subtitle_size: 2.0,
            ..s
        });
        assert!((width(big) - 2.0 * width(usual)).abs() < 1e-5);
        assert!((bottom(big) - bottom(usual)).abs() < 1e-3);

        let far = subtitle_placement(&ViewSettings {
            subtitle_distance: 8.0,
            ..s
        });
        assert!((width(far) - width(usual)).abs() < 1e-5);
        assert!((bottom(far) - bottom(usual)).abs() < 1e-3);

        let raised = subtitle_placement(&ViewSettings {
            subtitle_height: 5.0,
            ..s
        });
        assert!((bottom(raised) - 5.0).abs() < 1e-3);
    }
}
