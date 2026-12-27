//! What the app's window draws besides text.

use super::launcher::{Area, Launcher, Part};
use super::window::{BACKGROUND, TEXT};
use crate::ui::theme;

/// Between a part's sides and what is in it, in points.
const INSIDE: f32 = 14.0;
/// How wide the arrow is that says there is a list.
const ARROW: f32 = 10.0;

pub struct Picture {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<[u8; 3]>,
}

impl Picture {
    pub fn new(width: i32, height: i32) -> Picture {
        Picture {
            width,
            height,
            pixels: vec![BACKGROUND; (width * height) as usize],
        }
    }

    /// Draws one of the launcher's parts at `area`, `scale` pixels to a
    /// point. Gives where its text goes, and in which colour.
    pub fn part(
        &mut self,
        launcher: &Launcher,
        part: Part,
        area: Area,
        scale: f32,
    ) -> (Area, [u8; 3]) {
        let (fill, over, ink) = match part {
            Part::Start => (theme::ACCENT, theme::ACCENT_HOVER, [0xff; 3]),
            _ => (theme::SURFACE_2, theme::SURFACE_3, TEXT),
        };
        // The list is one block.
        let round = if matches!(part, Part::Choice(_)) {
            0.0
        } else {
            8.0
        };
        let fill = if launcher.is_at(part) { over } else { fill };
        self.block(area, round * scale, rgb(fill));
        let inside = INSIDE * scale;
        let mut text = Area {
            left: area.left + inside,
            width: area.width - 2.0 * inside,
            ..area
        };
        if part == Part::Picked {
            let half = ARROW * scale / 2.0;
            let middle = [text.left + text.width - half, area.top + area.height / 2.0];
            self.arrow(middle, half, 1.8 * scale, rgb(theme::TEXT_2));
            text.width -= 2.0 * half + inside;
        }
        (text, ink)
    }

    /// Lays `over` on a pixel, if it is in the picture.
    pub fn mix(&mut self, x: i32, y: i32, over: [u8; 3], share: f32) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            let under = &mut self.pixels[(y * self.width + x) as usize];
            for (c, over) in under.iter_mut().zip(over) {
                let (from, to) = (f32::from(*c), f32::from(over));
                *c = (from + (to - from) * share).round() as u8;
            }
        }
    }

    /// Fills `area`, in pixels, its corners rounded.
    fn block(&mut self, area: Area, round: f32, colour: [u8; 3]) {
        let half = [area.width / 2.0, area.height / 2.0];
        let middle = [area.left + half[0], area.top + half[1]];
        let size = half[0].max(half[1]);
        self.shape(middle, size, colour, |[x, y]| {
            let past = [x.abs() - half[0] + round, y.abs() - half[1] + round];
            let outside = past[0].max(0.0).hypot(past[1].max(0.0));
            outside + past[0].max(past[1]).min(0.0) - round
        });
    }

    /// Draws an arrow down, `half` as wide each way, with lines of `thick`.
    fn arrow(&mut self, middle: [f32; 2], half: f32, thick: f32, colour: [u8; 3]) {
        self.shape(middle, half, colour, |[x, y]| {
            // Both lines meet at the bottom: the nearest point of one of them.
            let (x, y) = (x.abs(), y - half / 2.0);
            let along = ((x - y) / (2.0 * half)).clamp(0.0, 1.0) * half;
            (x - along).hypot(y + along) - thick / 2.0
        });
    }

    /// Fills where `outside`, how far a place is from the shape, is below
    /// zero. The shape is at most `size` from its `middle` each way.
    fn shape(
        &mut self,
        middle: [f32; 2],
        size: f32,
        colour: [u8; 3],
        outside: impl Fn([f32; 2]) -> f32,
    ) {
        let range = |at: f32| (at - size - 2.0) as i32..(at + size + 2.0) as i32;
        for y in range(middle[1]) {
            for x in range(middle[0]) {
                let at = [x as f32 + 0.5 - middle[0], y as f32 + 0.5 - middle[1]];
                let share = (0.5 - outside(at)).clamp(0.0, 1.0);
                if share > 0.0 {
                    self.mix(x, y, colour, share);
                }
            }
        }
    }
}

fn rgb(colour: egui::Color32) -> [u8; 3] {
    [colour.r(), colour.g(), colour.b()]
}
