//! What the app's window shows first on a PC with several graphics chips: a
//! list to pick one from, and Start. SteamVR and the app then run on it.

use super::window::{MARGIN, SIZE};
use crate::input::km_bindings::KeyCode;
use fp_core::sync::lock;
use std::sync::Mutex;
use std::time::Duration;

/// How tall the list's lines and the button are, in points.
const LINE: f32 = 40.0;
const GAP: f32 = 14.0;

/// A part that can be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// What is picked, which opens the list.
    Picked,
    /// One of the open list's.
    Choice(usize),
    Start,
}

/// Where a part is, in points or pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    /// The area in pixels, `scale` to a point. Whole ones, so that the
    /// list's lines meet.
    pub fn scaled(self, scale: f32) -> Area {
        let edge = |at: f32| (at * scale).round();
        let (left, top) = (edge(self.left), edge(self.top));
        Area {
            left,
            top,
            width: edge(self.left + self.width) - left,
            height: edge(self.top + self.height) - top,
        }
    }

    fn has(&self, [x, y]: [f32; 2]) -> bool {
        (self.left..self.left + self.width).contains(&x)
            && (self.top..self.top + self.height).contains(&y)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launcher {
    names: Vec<String>,
    picked: usize,
    /// The part under the mouse, or gone to with the keys.
    at: Option<Part>,
    open: bool,
    started: bool,
}

impl Launcher {
    fn new(names: Vec<String>, picked: usize) -> Launcher {
        Launcher {
            names,
            picked,
            at: None,
            open: false,
            started: false,
        }
    }

    /// The parts, from `top` down, the frontmost last.
    pub fn parts(&self, top: f32) -> Vec<(Part, Area)> {
        let line = |n: usize, gap: f32| Area {
            left: MARGIN as f32,
            top: top + LINE * n as f32 + gap,
            width: (SIZE.0 - 2 * MARGIN) as f32,
            height: LINE,
        };
        let mut parts = vec![(Part::Picked, line(0, 0.0)), (Part::Start, line(1, GAP))];
        if self.open {
            // Over the button.
            let choices = 0..self.names.len();
            parts.extend(choices.map(|n| (Part::Choice(n), line(n + 1, 4.0))));
        }
        parts
    }

    /// How tall they are together, the list open or not.
    pub fn height(&self) -> f32 {
        let list = LINE * (self.names.len() + 1) as f32 + 4.0;
        list.max(2.0 * LINE + GAP)
    }

    pub fn text(&self, part: Part) -> &str {
        match part {
            Part::Picked => &self.names[self.picked],
            Part::Choice(n) => &self.names[n],
            Part::Start => tr!("window-start"),
        }
    }

    pub fn is_at(&self, part: Part) -> bool {
        self.at == Some(part)
    }

    /// The mouse is at `point`, or gone; the parts are drawn from `top` down.
    /// Whether that shows.
    pub fn point(&mut self, top: f32, point: Option<[f32; 2]>) -> bool {
        let parts = self.parts(top);
        let at = point.and_then(|p| parts.iter().rev().find(|(_, a)| a.has(p)));
        let at = at.map(|(part, _)| *part);
        std::mem::replace(&mut self.at, at) != at
    }

    /// The mouse's button went down where it is.
    pub fn press(&mut self) {
        let open = std::mem::take(&mut self.open);
        match self.at {
            Some(Part::Picked) => self.open = !open,
            Some(Part::Choice(n)) => self.picked = n,
            Some(Part::Start) => self.started = true,
            None => {}
        }
    }

    pub fn key(&mut self, key: KeyCode) {
        let last = self.names.len() - 1;
        let from = match self.at {
            Some(Part::Choice(n)) => n,
            _ => self.picked,
        };
        let mut go = |to| {
            if self.open {
                self.at = Some(Part::Choice(to));
            } else {
                self.picked = to;
            }
        };
        match key {
            KeyCode::Up => go(from.saturating_sub(1)),
            KeyCode::Down => go((from + 1).min(last)),
            KeyCode::Enter | KeyCode::KpEnter | KeyCode::Space if self.open => {
                self.picked = from;
                self.open = false;
            }
            KeyCode::Enter | KeyCode::KpEnter | KeyCode::Space => self.started = true,
            KeyCode::Escape => self.open = false,
            _ => {}
        }
    }
}

/// What the window shows while there is something to pick.
static SHOWN: Mutex<Option<Launcher>> = Mutex::new(None);

/// Has the window show `names` when it opens, `picked` picked.
pub fn show(names: Vec<String>, picked: usize) {
    *lock(&SHOWN) = Some(Launcher::new(names, picked));
}

/// Waits for Start and gives what was picked; `None` when `closed` says so
/// first.
pub fn wait(closed: impl Fn() -> bool) -> Option<usize> {
    loop {
        if closed() {
            return None;
        }
        let mut shown = lock(&SHOWN);
        let picked = shown.as_ref().filter(|l| l.started).map(|l| l.picked);
        if picked.is_some() {
            *shown = None;
            return picked;
        }
        drop(shown);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// For the window.
pub fn shown<T>(what: impl FnOnce(&mut Launcher) -> T) -> Option<T> {
    lock(&SHOWN).as_mut().map(what)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher() -> Launcher {
        Launcher::new(vec!["RTX".into(), "Radeon".into()], 0)
    }

    fn click(l: &mut Launcher, x: f32, y: f32) {
        l.point(100.0, Some([x, y]));
        l.press();
    }

    #[test]
    fn a_chip_is_picked_from_the_list_and_started() {
        let mut l = launcher();
        assert_eq!(l.parts(100.0).len(), 2, "the list is closed");
        click(&mut l, 50.0, 110.0);
        assert!(l.open);
        // The second one is over the button.
        click(&mut l, 50.0, 200.0);
        assert_eq!((l.picked, l.open, l.started), (1, false, false));
        click(&mut l, 50.0, 170.0);
        assert!(l.started);
    }

    #[test]
    fn a_press_beside_the_list_closes_it() {
        let mut l = launcher();
        click(&mut l, 50.0, 110.0);
        click(&mut l, 5.0, 5.0);
        assert_eq!((l.picked, l.open, l.started), (0, false, false));
        click(&mut l, 50.0, 110.0);
        click(&mut l, 50.0, 110.0);
        assert!(!l.open, "and so does one on what is picked");
    }

    #[test]
    fn the_keys_pick_and_start() {
        let mut l = launcher();
        l.key(KeyCode::Down);
        l.key(KeyCode::Down);
        assert_eq!(l.picked, 1, "the last one stays");
        l.key(KeyCode::Up);
        assert_eq!(l.picked, 0);
        l.press();
        assert!(!l.started, "the mouse is nowhere");
        l.key(KeyCode::Enter);
        assert!(l.started);

        let mut l = launcher();
        click(&mut l, 50.0, 110.0);
        l.key(KeyCode::Down);
        assert_eq!(l.picked, 0, "only gone to");
        l.key(KeyCode::Enter);
        assert_eq!((l.picked, l.open, l.started), (1, false, false));
        click(&mut l, 50.0, 110.0);
        l.key(KeyCode::Up);
        l.key(KeyCode::Escape);
        assert_eq!((l.picked, l.open), (1, false));
    }

    #[test]
    fn the_open_list_fits_in_the_window() {
        for names in 2..6 {
            let mut l = Launcher::new(vec!["A".into(); names], 0);
            l.open = true;
            let parts = l.parts(0.0);
            let end = parts.iter().map(|(_, a)| a.top + a.height);
            assert!(end.fold(0.0, f32::max) <= l.height(), "{names}");
        }
    }
}
