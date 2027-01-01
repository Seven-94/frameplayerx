//! Film light: a cinema's walls, ceiling and seats lit by its screen, in the
//! picture's own colours.
//!
//! The screen is split into [`PARTS`] parts. Screen glow's measurements
//! (`fs_glow_colours`) take each part's mean colour, black where the picture
//! doesn't reach, and it is eased towards as the glow is. How much of each
//! part's light reaches every corner of the room is worked out beforehand
//! (`film.bin`, from `tools/cinema/film_light.py`), so the vertex shader only
//! adds up a few colours, and the textures have how bright the surfaces
//! themselves are. It is matte light: nothing in it moves with the head.

use glam::{Vec2, Vec3};
use std::time::{Duration, Instant};

/// The screen's parts, from the top left, along each row (`FILM_ACROSS` and
/// `FILM_DOWN` in the shaders).
const ACROSS: usize = 3;
const DOWN: usize = 2;
pub(crate) const PARTS: usize = ACROSS * DOWN;
/// What `film.bin` has for each vertex: how much of each part's light reaches
/// it, or of all of theirs a seat, then the red and the blue of its own colour.
pub(crate) const VERTEX_BYTES: usize = 8;
/// The light moves about two thirds of the way to new colours in this time,
/// as screen glow does.
const EASE_SECS: f32 = 0.15;
/// How much of its light a part may be off by in eye pictures shown again.
const OFF: f32 = 0.01;
/// How long eye pictures are shown before they are drawn again for the light
/// alone: longer than a film's frames, which bring it along anyway.
const REDRAW_AFTER: Duration = Duration::from_millis(60);

/// Each part's linear colour.
pub(crate) type Colours = [Vec3; PARTS];

/// The light of the picture that shows, followed as it changes.
#[derive(Default)]
pub(crate) struct FilmLight {
    target: Colours,
    shown: Colours,
    eased_at: Option<Instant>,
    /// The light the last eye pictures were drawn with, and when.
    drawn: Option<(Colours, Instant)>,
}

impl FilmLight {
    /// Forgets the picture's light, for a new video: the room darkens until
    /// that shows.
    pub fn reset(&mut self) {
        self.target = Colours::default();
    }

    /// Takes the parts' colours as measured.
    pub fn measured(&mut self, colours: Colours) {
        self.target = colours;
    }

    /// The light at `now`.
    pub fn step(&mut self, now: Instant) -> Colours {
        let since = self.eased_at.replace(now);
        let dt = since.map_or(f32::INFINITY, |t| {
            now.saturating_duration_since(t).as_secs_f32()
        });
        let k = 1.0 - (-dt / EASE_SECS).exp();
        for (shown, target) in self.shown.iter_mut().zip(self.target) {
            *shown = shown.lerp(target, k);
        }
        self.shown
    }

    /// The eye pictures are drawn with the light as it is.
    pub fn drew(&mut self, now: Instant) {
        self.drawn = Some((self.shown, now));
    }

    /// Whether the eye pictures last drawn are to be drawn again for the
    /// light alone.
    pub fn moved_on(&self, now: Instant) -> bool {
        self.drawn.is_none_or(|(then, at)| {
            now.saturating_duration_since(at) >= REDRAW_AFTER
                && then
                    .iter()
                    .zip(self.shown)
                    .any(|(a, b)| (*a - b).abs().max_element() > OFF)
        })
    }
}

/// The strongest light [`pack`] holds, white on a screen being 1: what a room
/// may ask for at the strongest a viewer can make it.
const MOST: f32 = 8.0 * crate::MOST_FILM_LIGHT;

/// A linear colour as the room's shader reads it (`film_colour`): the square
/// roots of red, green and blue in 10 bits each, which keeps the steps
/// between dark colours small.
pub(crate) fn pack(c: Vec3) -> u32 {
    let bits = |v: f32| ((v / MOST).clamp(0.0, 1.0).sqrt() * 1023.0).round() as u32;
    bits(c.x) | bits(c.y) << 10 | bits(c.z) << 20
}

/// How much light each part gives something at `at` beside what the whole
/// screen gives what is at `known`, all in room metres: by its size as seen
/// from there. The screen is `size` large about `centre` and faces +Z.
pub(crate) fn reaching(centre: Vec3, size: Vec2, at: Vec3, known: Vec3) -> [f32; PARTS] {
    let from = |p: Vec3| {
        std::array::from_fn(|i| {
            let (column, row) = (i % ACROSS, i / ACROSS);
            let x = ((column as f32 + 0.5) / ACROSS as f32 - 0.5) * size.x;
            let y = (0.5 - (row as f32 + 0.5) / DOWN as f32) * size.y;
            let to = p - (centre + Vec3::new(x, y, 0.0));
            to.z.max(0.0) / to.length().max(0.1).powi(3)
        })
    };
    let all: f32 = from(known).iter().sum();
    from(at).map(|part: f32| part / all.max(1e-9))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_light_follows_the_picture_and_asks_for_a_redraw_only_while_it_moves() {
        let mut film = FilmLight::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        film.step(at(0));
        film.drew(at(0));
        assert!(!film.moved_on(at(500)), "nothing changed");
        film.measured([Vec3::ONE; PARTS]);
        let early = film.step(at(50))[0].x;
        assert!((0.2..0.4).contains(&early), "eased: {early}");
        assert!(!film.moved_on(at(50)), "a film's next frame brings it");
        assert!(film.moved_on(at(60)));
        assert!(film.step(at(2000))[0].x > 0.99);
        film.drew(at(2000));
        assert!(!film.moved_on(at(3000)), "it has settled");
        film.reset();
        assert!(film.step(at(4000))[0].x < 0.01, "dark for a new video");
    }

    #[test]
    fn a_seat_gets_most_from_its_own_side_of_the_screen() {
        let (centre, size) = (Vec3::new(0.0, 2.0, -10.0), Vec2::new(12.0, 6.0));
        let known = reaching(centre, size, Vec3::ZERO, Vec3::ZERO);
        assert!((known.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        let left = reaching(centre, size, Vec3::new(-5.0, 0.0, -4.0), Vec3::ZERO);
        assert!(left[3] > 2.0 * left[5], "{left:?}");
        let sum = |p: Vec3| reaching(centre, size, p, Vec3::ZERO).iter().sum::<f32>();
        assert!(sum(Vec3::new(0.0, 0.0, -4.0)) > 1.5, "nearer is brighter");
        assert_eq!(sum(Vec3::new(0.0, 0.0, -11.0)), 0.0, "none behind it");
    }
}
