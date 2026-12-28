//! Buttons that ask again before they delete something.

use super::widgets::Kind;
use std::time::{Duration, Instant};

/// How long one waits for its second press.
const WINDOW: Duration = Duration::from_secs(4);

/// Which button of those that delete a `T` was pressed once, and when.
#[derive(Clone, Debug)]
pub struct Confirm<T = ()>(Option<(T, Instant)>);

impl<T> Default for Confirm<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: PartialEq> Confirm<T> {
    /// The button that deletes `what`, drawn by `draw`: pressed once, it
    /// shows `confirm` in red for [`WINDOW`]. Whether it was pressed again
    /// in that time.
    pub fn button(
        &mut self,
        ui: &mut egui::Ui,
        what: T,
        idle: &str,
        confirm: &str,
        draw: impl FnOnce(&mut egui::Ui, &str, Kind) -> egui::Response,
    ) -> bool {
        let left = self.left(&what);
        let (label, kind) = if left.is_some() {
            (confirm, Kind::Danger)
        } else {
            (idle, Kind::Secondary)
        };
        let pressed = draw(ui, label, kind).clicked();
        if let Some(left) = left {
            ui.ctx().request_repaint_after(left);
        }
        if pressed {
            self.0 = left.is_none().then(|| (what, Instant::now()));
        }
        pressed && left.is_some()
    }

    /// How much longer the button for `what` waits, if it was pressed once.
    fn left(&self, what: &T) -> Option<Duration> {
        let (_, at) = self.0.as_ref().filter(|(pressed, _)| pressed == what)?;
        WINDOW
            .checked_sub(at.elapsed())
            .filter(|left| !left.is_zero())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_is_only_for_its_own_button_and_only_for_a_while() {
        let mut c = Confirm(Some((1, Instant::now())));
        assert!(c.left(&1).is_some());
        assert!(c.left(&2).is_none(), "another row's");
        c.0 = Instant::now().checked_sub(WINDOW).map(|at| (1, at));
        assert!(c.left(&1).is_none(), "too long ago");
    }
}
