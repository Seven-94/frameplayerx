//! Per-video picture and placement corrections (HereSphere-style).

use crate::format::VideoFormat;
use serde::{Deserialize, Serialize};

/// The colour around a flat screen to start with, a near-black grey.
pub const BACKGROUND: [f32; 3] = [0.086, 0.086, 0.11];

/// Plain text subtitles' colour until one is picked.
pub const SUBTITLE_COLOUR: [f32; 3] = [1.0, 1.0, 1.0];

/// The gamma that shows standard video as a TV does (BT.1886, 2.4): at 1 it
/// is shown at 2.2.
pub const TV_GAMMA: f32 = 2.2 / 2.4;

/// What surrounds a flat video while the room doesn't show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundEnvironment {
    /// A video follows Settings › Environment, its colour included.
    #[default]
    UseGlobal,
    Colour,
    Classic,
    Luxe,
    /// A hall with a giant screen.
    Grand,
    /// The den: a modern flat at night, its lamps on.
    Den,
    /// An open-air cinema in a park under the stars.
    Park,
    /// A night sky with northern lights over a dark floor.
    Aurora,
}

/// How much voices are brought out of a video's sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialogue {
    #[default]
    Off,
    Low,
    High,
}

impl Dialogue {
    pub const ALL: [Dialogue; 3] = [Dialogue::Off, Dialogue::Low, Dialogue::High];
}

/// Everything the viewer can adjust about how a video is shown and sounds.
/// Defaults are neutral. Persisted per video by the library and applied by
/// the renderer and the player.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    /// Rotates the whole image: yaw (left/right), pitch (tilt), roll, degrees.
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    /// Magnification; 1.0 is natural size.
    pub zoom: f32,
    /// Moves the viewer inside a 180°/360° video, metres: up, and towards
    /// the front of the picture.
    /// Unlike pitch this shifts near things against far ones, as DeoVR's
    /// height does.
    pub height: f32,
    pub forward: f32,
    /// Software IPD: extra horizontal convergence between eyes, degrees.
    /// Positive pushes the image further away.
    pub ipd_offset: f32,
    /// Per-eye stereo alignment errors from the camera, degrees.
    pub vertical_align: f32,
    pub rotation_align: f32,
    /// Radial lens distortion correction (k1, k2) applied in source space.
    pub lens_k1: f32,
    pub lens_k2: f32,
    /// Fisheye: where each image circle's centre sits, from the centre of
    /// its eye image, as fractions of that image's width (right) and height
    /// (up). The left or top image first; a mono video uses only that one.
    pub lens_centre: [[f32; 2]; 2],
    /// Swap left and right eyes.
    pub swap_eyes: bool,
    /// Shows both eyes the left one's picture (the right one's while they are
    /// swapped), so a 3D video plays in 2D.
    pub in_2d: bool,
    /// Shows a flat 2D video in 3D, and how deep, 1 being gentle.
    pub in_3d: bool,
    pub in_3d_depth: f32,
    /// Comfort focus for stereo 180° and fisheye videos: softens close-up
    /// stereo depth when something in the scene is very near.
    pub comfort_focus: bool,
    /// Whether this video keeps its own comfort focus setting rather than
    /// following the global one (Settings > Picture > VR).
    #[serde(default)]
    pub focus_own: Option<bool>,
    /// Picture: brightness and contrast around 0 and 1, saturation 1,
    /// gamma 1, sharpen 0..1.
    /// Exposure is in stops, doubling the light at 1; warmth (bluer to more
    /// orange) and tint (greener to pinker) run from -1 to 1.
    pub exposure: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub warmth: f32,
    pub tint: f32,
    pub gamma: f32,
    pub sharpen: f32,
    /// Flat screen: distance in metres, width in metres, curvature 0..1.
    pub screen_distance: f32,
    pub screen_width: f32,
    pub screen_curvature: f32,
    /// How far a flat screen is raised (lowered when negative), metres.
    pub screen_height: f32,
    /// The colour around a flat screen and the menus while the room doesn't
    /// show, sRGB 0..1.
    pub background: [f32; 3],
    pub environment: BackgroundEnvironment,
    /// The cinema row to sit in, 1 being the front row; `None` follows
    /// Settings › Environment.
    pub cinema_row: Option<u8>,
    /// The same in the Grand, where every row is much farther from the
    /// screen.
    pub grand_row: Option<u8>,
    /// How much the cinema's screen curves, from 0 (flat) to 1 (as deep as
    /// the room allows); `None` follows Settings › Environment.
    pub cinema_curvature: Option<f32>,
    /// The size of a room's screen that comes in sizes (the den's),
    /// 1 being the smallest; `None` follows Settings › Environment.
    pub screen_size: Option<u8>,
    /// How far from the screen you sit in a room without rows (the park),
    /// metres; `None` follows Settings › Environment.
    pub seat_distance: Option<f32>,
    /// Subtitle depth in metres.
    pub subtitle_distance: f32,
    /// How big subtitles look, 1 being their usual size, at any depth.
    pub subtitle_size: f32,
    /// Where the bottom of the subtitles sits, in degrees above the middle
    /// of the picture (below when negative).
    pub subtitle_height: f32,
    /// The colour of plain text subtitles, sRGB 0..1; `None` follows
    /// Settings › Sound and subtitles (white when that has none). Styled and
    /// picture subtitles keep their own colours.
    pub subtitle_colour: Option<[f32; 3]>,
    /// Screen glow round a flat screen on a colour background, and its
    /// brightness and spread as shares of their most; `None` follows
    /// Settings › Environment.
    pub screen_glow: Option<bool>,
    pub glow_brightness: Option<f32>,
    pub glow_spread: Option<f32>,
    /// How much of the aurora's or a cinema's light stays on while it plays, 0
    /// to 1, how many seconds it takes to go down, and whether and how strongly
    /// the film lights the cinema; `None` follows Settings › Environment.
    pub lights_playing: Option<f32>,
    pub dim_secs: Option<f32>,
    pub film_light: Option<bool>,
    pub film_strength: Option<f32>,
    /// Chroma key: makes one colour of the video see-through (a green or
    /// blue screen), so passthrough or the background shows there.
    pub chroma_key: bool,
    /// The colour to remove, sRGB 0..1.
    pub key_color: [f32; 3],
    /// How far (in chroma) from the key colour a pixel still disappears.
    pub key_similarity: f32,
    /// Width of the soft edge beyond that.
    pub key_smoothness: f32,
    /// How much key-coloured fringe to take out of what stays.
    pub key_spill: f32,
    /// How far the edge of what the key or the video's own mask keeps is
    /// pulled in, in the video's pixels.
    pub key_trim: f32,
    /// Whether this video keeps its own chroma key rather than following the
    /// global one (Settings > Passthrough). `None` for settings saved before
    /// the choice existed: those keep their own if they had the key on.
    #[serde(default)]
    pub key_own: Option<bool>,
    /// Shows the second layer of a video's own mask (see
    /// [`crate::VideoFormat::alpha_packed`]), a part of the body kept apart
    /// so that it can be hidden. Most masks have none.
    pub mask_second: bool,
    /// How the video sounds: its voices brought out, its loud scenes turned
    /// down, its surround from virtual speakers, those standing where a
    /// cinema has them, and the level of its bass channel; `None` follows
    /// Settings › Sound and subtitles.
    pub clearer_dialogue: Option<Dialogue>,
    pub softer_loud_scenes: Option<bool>,
    pub virtual_surround: Option<bool>,
    pub cinema_speakers: Option<bool>,
    pub bass: Option<f32>,
}

impl Default for ViewSettings {
    fn default() -> Self {
        ViewSettings {
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            zoom: 1.0,
            height: 0.0,
            forward: 0.0,
            ipd_offset: 0.0,
            vertical_align: 0.0,
            rotation_align: 0.0,
            lens_k1: 0.0,
            lens_k2: 0.0,
            lens_centre: [[0.0; 2]; 2],
            swap_eyes: false,
            in_2d: false,
            in_3d: false,
            in_3d_depth: 1.0,
            comfort_focus: false,
            focus_own: Some(false),
            exposure: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            warmth: 0.0,
            tint: 0.0,
            gamma: 1.0,
            sharpen: 0.0,
            screen_distance: 4.0,
            screen_width: 6.0,
            screen_curvature: 0.0,
            screen_height: 0.0,
            background: BACKGROUND,
            environment: BackgroundEnvironment::UseGlobal,
            cinema_row: None,
            grand_row: None,
            cinema_curvature: None,
            screen_size: None,
            seat_distance: None,
            subtitle_distance: 2.5,
            subtitle_size: 1.0,
            subtitle_height: -16.0,
            subtitle_colour: None,
            screen_glow: None,
            glow_brightness: None,
            glow_spread: None,
            lights_playing: None,
            dim_secs: None,
            film_light: None,
            film_strength: None,
            chroma_key: false,
            key_color: [0.08, 0.04, 1.0],
            key_similarity: 0.4,
            key_smoothness: 0.08,
            key_spill: 0.1,
            key_trim: 0.0,
            key_own: Some(false),
            mask_second: true,
            clearer_dialogue: None,
            softer_loud_scenes: None,
            virtual_surround: None,
            cinema_speakers: None,
            bass: None,
        }
    }
}

impl ViewSettings {
    /// Whether the chroma key is this video's own (see [`Self::key_own`]).
    pub fn own_key(&self) -> bool {
        self.key_own.unwrap_or(self.chroma_key)
    }

    /// Whether the comfort focus setting is this video's own (see [`Self::focus_own`]).
    pub fn own_focus(&self) -> bool {
        self.focus_own.unwrap_or(false)
    }

    /// The chroma key settings: on, colour, similarity, smoothness, spill,
    /// trim.
    pub fn key(&self) -> (bool, [f32; 3], f32, f32, f32, f32) {
        (
            self.chroma_key,
            self.key_color,
            self.key_similarity,
            self.key_smoothness,
            self.key_spill,
            self.key_trim,
        )
    }

    /// Copies the chroma key settings of `from`.
    pub fn set_key(&mut self, from: &ViewSettings) {
        (
            self.chroma_key,
            self.key_color,
            self.key_similarity,
            self.key_smoothness,
            self.key_spill,
            self.key_trim,
        ) = from.key();
    }

    /// These settings with `global`'s chroma key and comfort focus, unless the
    /// video has its own.
    pub fn with_global_key(mut self, global: &ViewSettings) -> ViewSettings {
        if !self.own_key() {
            self.set_key(global);
        }
        if !self.own_focus() {
            self.comfort_focus = global.comfort_focus;
        }
        self
    }
}

/// A named set of adjustments any video can take on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    /// The format picked for the video it was saved from; none when that
    /// video was on Automatic, so the format stays the detected one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<VideoFormat>,
    pub view: ViewSettings,
}

impl Preset {
    /// The adjustments it gives a video now showing `current`: all of its
    /// own, but a flat screen stays where it was moved to (its yaw and
    /// pitch), as that isn't saved for a video either.
    pub fn view_for(&self, current: &ViewSettings, flat: bool) -> ViewSettings {
        let mut view = self.view;
        if flat {
            view.yaw = current.yaw;
            view.pitch = current.pitch;
        }
        view
    }

    /// Whether a video showing `current`, with `picked` its picked format
    /// (none on Automatic), has everything this preset gives it, both seen
    /// through `shown`.
    pub fn matches(
        &self,
        current: &ViewSettings,
        picked: Option<VideoFormat>,
        flat: bool,
        shown: impl Fn(&ViewSettings) -> ViewSettings,
    ) -> bool {
        shown(&self.view_for(current, flat)) == shown(current)
            && self.format.is_none_or(|f| picked == Some(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preset_gives_everything_but_a_flat_screens_place() {
        let saved = ViewSettings {
            yaw: 30.0,
            zoom: 1.4,
            brightness: -0.2,
            lens_k1: 0.1,
            chroma_key: true,
            ..ViewSettings::default()
        };
        let sbs = VideoFormat::new(
            crate::Projection::EQUIRECT_180,
            crate::StereoLayout::SideBySide,
        );
        let preset = Preset {
            name: "Night".into(),
            format: Some(sbs),
            view: saved,
        };
        let moved = ViewSettings {
            yaw: -90.0,
            pitch: 10.0,
            ..ViewSettings::default()
        };
        // A 180° video takes all of it, turn included.
        let vr = preset.view_for(&moved, false);
        assert_eq!(vr, saved);
        let as_is = |v: &ViewSettings| *v;
        assert!(preset.matches(&vr, Some(sbs), false, as_is));
        assert!(
            !preset.matches(&vr, None, false, as_is),
            "its format is part of it"
        );
        // A flat screen keeps where it was moved to.
        let flat = preset.view_for(&moved, true);
        assert_eq!((flat.yaw, flat.pitch, flat.zoom), (-90.0, 10.0, 1.4));
        assert!(flat.chroma_key && flat.lens_k1 == 0.1);
        // Saved on Automatic, it matches whatever the format is.
        let automatic = Preset {
            format: None,
            ..preset.clone()
        };
        assert!(automatic.matches(&vr, None, false, as_is));
        // A preset saved before a field existed reads back with its default.
        let old: Preset = serde_json::from_str(r#"{"name":"Old","view":{"zoom":2.0}}"#).unwrap();
        assert_eq!(
            (old.view.zoom, old.view.contrast, old.format),
            (2.0, 1.0, None)
        );
    }

    #[test]
    fn partial_json_uses_defaults() {
        let v: ViewSettings = serde_json::from_str(r#"{"zoom":1.2}"#).unwrap();
        assert_eq!(v.zoom, 1.2);
        assert_eq!(v.contrast, 1.0);
        assert_eq!((v.exposure, v.warmth, v.tint), (0.0, 0.0, 0.0));
        assert_eq!(v.background, BACKGROUND, "saved before it: today's colour");
    }

    #[test]
    fn videos_follow_the_global_key_unless_they_have_their_own() {
        let global = ViewSettings {
            chroma_key: true,
            key_color: [0.0, 0.0, 1.0],
            key_trim: 2.0,
            ..Default::default()
        };
        let video = ViewSettings::default();
        let shown = video.with_global_key(&global);
        assert_eq!(shown.key(), global.key());

        let own = ViewSettings {
            key_own: Some(true),
            ..video
        };
        assert!(!own.with_global_key(&global).chroma_key);

        // Saved before the choice existed: a keyed video keeps its key, an
        // unkeyed one follows the global setting.
        let old: ViewSettings =
            serde_json::from_str(r#"{"chroma_key":true,"key_color":[1,0,1]}"#).unwrap();
        assert_eq!(old.with_global_key(&global).key_color, [1.0, 0.0, 1.0]);
        let old: ViewSettings = serde_json::from_str(r#"{"zoom":1.2}"#).unwrap();
        assert!(old.with_global_key(&global).chroma_key);
    }

    #[test]
    fn videos_follow_global_comfort_focus_unless_overridden() {
        let global = ViewSettings {
            comfort_focus: true,
            ..Default::default()
        };
        let video = ViewSettings::default();
        assert!(video.with_global_key(&global).comfort_focus);

        let forced_off = ViewSettings {
            comfort_focus: false,
            focus_own: Some(true),
            ..video
        };
        assert!(!forced_off.with_global_key(&global).comfort_focus);

        let global_off = ViewSettings::default();
        let forced_on = ViewSettings {
            comfort_focus: true,
            focus_own: Some(true),
            ..video
        };
        assert!(forced_on.with_global_key(&global_off).comfort_focus);

        let old: ViewSettings = serde_json::from_str(r#"{"zoom":1.2}"#).unwrap();
        assert!(old.with_global_key(&global).comfort_focus);
    }
}
