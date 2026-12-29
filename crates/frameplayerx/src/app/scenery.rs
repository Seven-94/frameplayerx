//! The picture and what is round it: a cinema, the aurora or your room, how
//! bright that is, and where its sound is heard from.

use super::{App, FrameInput};
use crate::playback::Playback;
use crate::settings::Settings;
use crate::world::flat_screen_pose;
use fp_core::format::Projection;
use fp_core::view::BackgroundEnvironment;
use fp_media::audio::surround;
use fp_media::{PlayerState, VideoFrame};
use fp_render::{Aurora, CinemaParams, CinemaRoom, Renderer, VideoParams};
use glam::{Mat4, Quat, Vec2, Vec3};
use std::sync::Arc;

/// What is round the picture.
pub(super) struct Scenery {
    pub(super) cinema: Cinema,
    /// The house lights of the aurora or your room (see [`lights_at`]).
    lights: f32,
}

impl Default for Scenery {
    fn default() -> Self {
        Self {
            cinema: Cinema::default(),
            lights: 1.0,
        }
    }
}

/// The cinema round a flat video: whether it showed last frame, and its
/// house lights.
pub(super) struct Cinema {
    pub(super) showing: bool,
    lights: f32,
    /// How far the zoom control has pulled towards the next row, and when
    /// it last did.
    row_pull: f32,
    pulled_at: f64,
}

impl Default for Cinema {
    fn default() -> Self {
        Self {
            showing: false,
            lights: 1.0,
            row_pull: 0.0,
            pulled_at: f64::NEG_INFINITY,
        }
    }
}

/// How much zoom moves a row: half a second of the stick held fully over.
const ROW_PULL: f32 = 0.4;

impl Cinema {
    /// The house lights `dt` seconds on (see [`lights_at`]).
    fn lights_at(&mut self, state: PlayerState, has_frame: bool, dt: f32, dim_secs: f32) -> f32 {
        self.lights = lights_at(self.lights, state, has_frame, dt, dim_secs);
        self.lights
    }

    /// Zoom pulled by `d` at `time`, seconds: whether that is far enough for
    /// the next row. It is at once, then again for each [`ROW_PULL`] held.
    pub(super) fn pull(&mut self, d: f32, time: f64) -> bool {
        if time - self.pulled_at > 0.2 {
            self.row_pull = ROW_PULL.copysign(d);
        } else {
            self.row_pull += d;
        }
        self.pulled_at = time;
        let far = self.row_pull.abs() >= ROW_PULL;
        if far {
            self.row_pull -= ROW_PULL.copysign(self.row_pull);
        }
        far
    }
}

impl App {
    /// The video frame and how to draw it, and whether the room shows.
    pub(super) fn video(
        &mut self,
        renderer: &mut Renderer,
        input: &FrameInput,
        anchor: Mat4,
    ) -> (Option<Arc<VideoFrame>>, VideoParams, bool) {
        self.take_in_format();
        let shown = self
            .playback
            .as_ref()
            .map(|p| p.shown_settings(&self.settings.default_view));
        // The open video's, else what videos start with.
        let look = shown.unwrap_or(self.settings.default_view);
        renderer.set_screen_glow(self.settings.screen_glow.look(&look));
        renderer.set_crop_bars(self.settings.crop_bars);
        // It is sRGB; the eyes are cleared in linear light.
        let [r, g, b] = look
            .background
            .map(|c| egui::ecolor::linear_from_gamma(c.clamp(0.0, 1.0)));
        let mut video = VideoParams {
            background: [r, g, b, 1.0],
            ..VideoParams::default()
        };
        let flat_or_none = self
            .playback
            .as_ref()
            .is_none_or(|p| p.format.projection == Projection::Flat);
        // A chroma-keyed or alpha-packed video shows the room where its
        // background was, whatever its projection and whether or not
        // passthrough is on.
        let keyed = shown.is_some_and(|s| s.chroma_key)
            || self
                .playback
                .as_ref()
                .is_some_and(|p| p.format.alpha_pack_scale().is_some());
        let passthrough =
            input.passthrough_available && ((self.settings.passthrough && flat_or_none) || keyed);
        // Round a flat video your room dims as a cinema does while it plays;
        // behind a keyed or masked one it is the scene.
        let dims_room = passthrough && !keyed;
        if passthrough {
            video.background = [0.0; 4];
        }
        let frame = self
            .playback
            .as_ref()
            .and_then(|p| p.player.current_frame());
        // The lights go down as a cinema's do while the video plays. With
        // none they hold while the next opens, as while one buffers, else
        // come up as when one stops.
        let has_aurora = flat_or_none && self.wants_aurora(shown.map(|s| s.environment));
        let (state, has_frame) = match &self.playback {
            Some(p) if has_aurora || dims_room => (p.player.state(), frame.is_some()),
            _ if self.ui.opening.title.is_some() => (PlayerState::Buffering, false),
            _ => (PlayerState::Ended, false),
        };
        let house = self.settings.house_lights.of(&look);
        let dim_secs = house.dim_secs;
        self.scenery.lights = lights_at(self.scenery.lights, state, has_frame, input.dt, dim_secs);
        if has_aurora {
            let room = self.placement.room.surroundings;
            let (centre, turn) = room.unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            video.aurora = Some(Aurora {
                floor: input.floor,
                centre,
                turn,
                lights: self.scenery.lights,
                lights_down: house.playing,
            });
        }
        // The floor a flat screen stays above, as the last frame drew it.
        self.screen.floor = video
            .aurora
            .and_then(|a| a.floor)
            .filter(|_| !passthrough && !self.scenery.cinema.showing);
        if let (Some(p), Some(mut s)) = (&self.playback, shown) {
            let anchor_rot = anchor.to_scale_rotation_translation().1;
            let player = self.picture_anchor(anchor, false);
            video.format = p.format;
            video.lens_spacing = p.lens_spacing;
            let height = if p.format.projection == Projection::Flat {
                s.screen_height + self.floor_lift(anchor, &s)
            } else {
                0.0
            };
            video.screen_pose = flat_screen_pose(anchor, s.yaw, s.pitch, s.screen_distance, height);
            video.anchor = anchor_rot;
            let mut subtitles = self.picture_anchor(anchor, true);
            // Only the room this video wants stays in memory, and it is read
            // while the video opens, to be ready when it shows.
            renderer.keep_cinema(p.wanted_room(&self.settings));
            if let Some(room) = p.room_to_load(&self.settings, input.passthrough_available) {
                renderer.load_cinema(room);
            }
            if let Some(v) = p.player.info().video_stream() {
                video.rotation = v.rotation;
                video.pixel_aspect = v.pixel_aspect as f32;
                if let Some(room) = p.cinema_room(&self.settings, input.passthrough_available) {
                    let state = p.player.state();
                    let lights =
                        self.scenery
                            .cinema
                            .lights_at(state, frame.is_some(), input.dt, dim_secs);
                    let c = seated(p, room, &self.settings, player, lights);
                    let screen = room.screen_centre(c.size);
                    video.screen_pose = c.pose * Mat4::from_translation(screen);
                    // Below the screen's middle as below a flat screen's, and
                    // never behind the screen.
                    let to = screen - c.seat;
                    let flat = Vec2::new(to.x, to.z).length();
                    subtitles = player * Mat4::from_rotation_x(to.y.atan2(flat));
                    s.subtitle_distance = s.subtitle_distance.min(flat);
                    video.cinema = Some(c);
                }
            }
            video.settings = s;
            let sound = self.settings.sound.of(&s);
            p.player.set_sound(sound.into());
            if let Some((at, rot)) = input.head {
                let rel = anchor_rot.inverse() * rot;
                p.player.set_head_orientation(rel.to_array());
                let room = video.cinema.as_ref().map(|c| (c.room, c.pose, c.size));
                p.player
                    .set_listener(listener(room, sound.cinema_speakers, player, at, rot));
            }
            self.subs
                .show(p, self.opening.seq(), renderer, input.time, subtitles, &s);
        } else {
            self.subs.hide(renderer);
        }
        if dims_room {
            video.background[3] = room_shade(self.settings.room_dim, self.scenery.lights);
        }
        if video.cinema.is_none() {
            self.scenery.cinema = Cinema::default();
        }
        self.scenery.cinema.showing = video.cinema.is_some();
        // Once the video plays, so a second read doesn't hold up its start.
        if frame.is_some()
            && let Some(p) = &mut self.playback
        {
            p.search_format(&self.services.opener);
            if p.wants_backdrop(&self.settings.default_view) {
                let duration = p.player.duration();
                p.backdrop.start(self.services.opener.clone(), duration);
            }
        }
        (frame, video, passthrough)
    }

    /// Takes in the format found from the open video's picture, and the
    /// blurred picture for round it.
    fn take_in_format(&mut self) {
        let Some(p) = &mut self.playback else {
            return;
        };
        p.poll_backdrop();
        let was_flat = p.format.projection == Projection::Flat;
        if p.poll_format(&self.services.library) {
            if !was_flat {
                p.place_flat(self.placement.offsets.main[0]);
            }
            self.ui.invalidate();
        }
    }

    /// The aurora is chosen for this video (`own`), or everywhere: round a
    /// flat screen and the menus (never in a cinema or where your room shows:
    /// the renderer leaves it out then).
    fn wants_aurora(&self, own: Option<BackgroundEnvironment>) -> bool {
        let environment = match own {
            Some(BackgroundEnvironment::UseGlobal) | None => self.settings.environment(),
            Some(own) => own,
        };
        environment == BackgroundEnvironment::Aurora
    }
}

/// The cinema `room` with `p`'s seat, screen and curve, standing so that its
/// screen is the way the picture is, `picture` being its anchor.
fn seated(
    p: &Playback,
    room: CinemaRoom,
    settings: &Settings,
    picture: Mat4,
    lights: f32,
) -> CinemaParams {
    let seat = if room.distances().is_some() {
        room.seat_away(p.seat_distance(settings))
    } else {
        room.seat(p.cinema_row(settings, room))
    };
    let house = settings.house_lights.of(&p.settings);
    CinemaParams {
        room,
        pose: room.pose(picture, seat),
        seat,
        lights,
        lights_down: house.playing,
        curvature: room.curvature(p.cinema_curvature(settings)),
        size: p.screen_size(settings),
        film_light: house.film_light(),
    }
}

/// House lights at `lights` (0 down, 1 up) `dt` seconds on: going down over
/// `dim_secs` while a video plays, up when it stops, held while it buffers.
fn lights_at(lights: f32, state: PlayerState, has_frame: bool, dt: f32, dim_secs: f32) -> f32 {
    let dt = dt.max(0.0);
    match state {
        PlayerState::Playing if has_frame => (lights - dt / dim_secs).max(0.0),
        PlayerState::Playing | PlayerState::Buffering => lights,
        PlayerState::Paused | PlayerState::Ended | PlayerState::Failed => {
            (lights + dt / 0.7).min(1.0)
        }
    }
}

/// How opaque the black over your room is, dimmed by `dim` with the house
/// lights at `lights`. The eyes take half the light for far more than half
/// as bright, so the light goes down by the screen's gamma: at 0.5 the room
/// looks half as bright.
fn room_shade(dim: f32, lights: f32) -> f32 {
    let bright = 1.0 - dim.clamp(0.0, 1.0) * (1.0 - lights);
    1.0 - bright.powf(2.2)
}

/// Where the head at `at`, turned `rot`, is among surround sound's
/// speakers: in a cinema's seats, given with its pose and its screen's size,
/// when they stand `on_walls`, or else, as in a cinema without walls, with
/// the speakers around it and the front ones towards the picture, `picture`
/// being its anchor (turned as the picture is).
fn listener(
    cinema: Option<(CinemaRoom, Mat4, u8)>,
    on_walls: bool,
    picture: Mat4,
    at: Vec3,
    rot: Quat,
) -> surround::Listener {
    let turned = |to: Mat4| (to.to_scale_rotation_translation().1.inverse() * rot).to_array();
    if let Some((room, pose, size)) = cinema
        && let Some(walls) = room.walls().filter(|_| on_walls)
    {
        return surround::Listener {
            position: pose.inverse().transform_point3(at).to_array(),
            rotation: turned(pose),
            stage: surround::Stage::Cinema(surround::Cinema {
                screen_centre: room.screen_centre(size).to_array(),
                screen_width: room.screen_width(size),
                side_wall_x: walls.side_x,
                back_wall_z: walls.back_z,
                ceiling_y: walls.ceiling_y,
                front_seat: room.seat(1).to_array(),
                back_seat: room.seat(room.rows()).to_array(),
            }),
        };
    }
    surround::Listener {
        position: [0.0; 3],
        rotation: turned(cinema.map_or(picture, |(_, pose, _)| pose)),
        stage: surround::Stage::Around,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_hears_from_the_seat_in_the_cinema() {
        let room = CinemaRoom::Classic;
        if !room.is_available() {
            return;
        }
        let seat = room.seat(3);
        let viewer = Mat4::from_translation(Vec3::new(1.0, 1.6, 2.0));
        let pose = room.pose(viewer, seat);
        // The head where the viewer is, looking at the screen: in the
        // room, at the seat's eyes and turned to face -Z.
        let towards = (pose.transform_point3(room.screen_centre(1)) - Vec3::new(1.0, 1.6, 2.0))
            .with_y(0.0)
            .normalize();
        let rot = Quat::from_rotation_arc(Vec3::NEG_Z, towards);
        let hears = |on_walls| {
            let at = Vec3::new(1.0, 1.6, 2.0);
            listener(Some((room, pose, 1)), on_walls, viewer, at, rot)
        };
        let l = hears(true);
        assert!(Vec3::from_array(l.position).distance(seat) < 1e-3, "{l:?}");
        let ahead = Quat::from_array(l.rotation) * Vec3::NEG_Z;
        let to_screen = (room.screen_centre(1) - seat).with_y(0.0).normalize();
        assert!(ahead.dot(to_screen) > 0.999, "{ahead} {to_screen}");
        // Off the walls, every seat hears the same, still towards the screen.
        let same = hears(false);
        assert_eq!(
            (same.stage, same.position),
            (surround::Stage::Around, [0.0; 3])
        );
        assert_eq!(same.rotation, l.rotation);
    }

    #[test]
    fn the_sound_turns_with_the_picture_outside_the_cinema() {
        // A picture turned 40° left, the head turned 40° left: facing it.
        let turn = Quat::from_rotation_y(40f32.to_radians());
        let l = listener(None, true, Mat4::from_quat(turn), Vec3::ZERO, turn);
        let ahead = Quat::from_array(l.rotation) * Vec3::NEG_Z;
        assert!(ahead.dot(Vec3::NEG_Z) > 0.999, "{ahead}");
    }

    #[test]
    fn your_room_dims_as_dark_as_it_looks() {
        assert_eq!(room_shade(0.0, 0.0), 0.0, "untouched at 0%");
        assert_eq!(room_shade(1.0, 0.0), 1.0, "black at 100%");
        assert_eq!(room_shade(1.0, 1.0), 0.0, "back with the lights up");
        assert!((room_shade(0.5, 0.0) - 0.782).abs() < 1e-3);
        assert_eq!(room_shade(0.5, 0.5), room_shade(0.25, 0.0));
    }

    #[test]
    fn house_lights_dim_for_playback_hold_through_buffering_and_rise_on_pause() {
        let mut cinema = Cinema::default();
        let at = |c: &mut Cinema, state, frame, dt| c.lights_at(state, frame, dt, 1.4);
        assert_eq!(at(&mut cinema, PlayerState::Buffering, false, 0.5), 1.0);
        assert_eq!(at(&mut cinema, PlayerState::Playing, false, 0.7), 1.0);
        assert!((at(&mut cinema, PlayerState::Playing, true, 0.7) - 0.5).abs() < 1e-6);
        assert!((at(&mut cinema, PlayerState::Buffering, true, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(at(&mut cinema, PlayerState::Playing, true, 0.7), 0.0);
        assert!((at(&mut cinema, PlayerState::Paused, true, 0.35) - 0.5).abs() < 1e-6);
        assert_eq!(at(&mut cinema, PlayerState::Ended, true, 1.0), 1.0);
        // Dimming over 8 s takes as long; coming back up doesn't change.
        assert!((cinema.lights_at(PlayerState::Playing, true, 2.0, 8.0) - 0.75).abs() < 1e-6);
        assert!((cinema.lights_at(PlayerState::Paused, true, 0.07, 8.0) - 0.85).abs() < 1e-6);
    }
}
