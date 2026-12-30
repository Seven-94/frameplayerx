//! Two buttons of the controllers while the on-screen keyboard shows, as on
//! Steam's own: the left trigger holds Shift, and X deletes.

use crate::input::bindings::{Button, RIGHT};
use crate::input::controls::{CLICK, GRIP};
use crate::input::hand_buttons::HandButton;
use fp_xr::{Controllers, Hand};

/// X deletes again after being held this long, then this often (seconds).
const REPEAT_DELAY: f32 = 0.45;
const REPEAT_EVERY: f32 = 0.1;

/// A press does one thing until let go: begun while the keyboard shows, it
/// does nothing else as the keyboard closes, and begun before, it doesn't
/// type.
#[derive(Default)]
pub struct TypingButtons {
    /// The left trigger was pulled last frame, and that pull holds Shift.
    pulled: bool,
    shift: bool,
    /// X was held last frame, and how long it has been deleting for.
    held: bool,
    deleting: Option<f32>,
}

/// The button that deletes, and its hand: X, which Vive's wands don't have.
pub fn delete_button(controllers: Controllers) -> Option<(usize, Button)> {
    match controllers {
        Controllers::Frame => Some((RIGHT, Button::West)),
        _ => HandButton::X.button(controllers),
    }
}

/// Its name on `controllers`.
pub fn delete_label(controllers: Controllers) -> Option<String> {
    delete_button(controllers)?;
    Some(match controllers {
        Controllers::Frame => Button::West.label(RIGHT).to_string(),
        _ => HandButton::X.label(controllers),
    })
}

impl TypingButtons {
    /// Whether `button` deletes a letter this frame. One that does is let go
    /// of on `hands`, so it doesn't do what it is set to.
    pub fn deletes(
        &mut self,
        hands: &mut [Hand; 2],
        button: Option<(usize, Button)>,
        typing: bool,
        dt: f32,
    ) -> bool {
        let held = button.is_some_and(|(hand, b)| b.pressed(&hands[hand]));
        let begins = held && !self.held && typing;
        let before = self.deleting.filter(|_| held);
        self.held = held;
        self.deleting = before.map(|t| t + dt).or(begins.then_some(0.0));
        if let (Some(_), Some((hand, b))) = (self.deleting, button) {
            b.let_go(&mut hands[hand]);
        }
        let times = |t: f32| ((t - REPEAT_DELAY) / REPEAT_EVERY).floor().max(-1.0);
        begins || typing && before.is_some_and(|t| times(t + dt) > times(t))
    }

    /// Whether the trigger of `left` holds Shift, and so clicks nothing. It
    /// does when pulled while `typing` with its ray on no panel
    /// (`off_panels`): on a key it types, as the right one does.
    pub fn shift(&mut self, left: &mut Hand, typing: bool, off_panels: bool) -> bool {
        let pulled = CLICK.holds(self.pulled, left.trigger);
        let begins = pulled && !self.pulled && typing && off_panels;
        // With its grip, a trigger swings the picture.
        self.shift = begins && !GRIP.begins(left.squeeze) || pulled && self.shift;
        self.pulled = pulled;
        if self.shift {
            left.trigger = 0.0;
        }
        self.shift
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::bindings::LEFT;

    const X: Option<(usize, Button)> = Some((RIGHT, Button::West));

    /// Holds X (or not) for a tenth of a second: how often it deletes, and
    /// whether it is left to do something else.
    fn x(b: &mut TypingButtons, held: bool, typing: bool) -> (usize, bool) {
        let (mut deleted, mut left) = (0, false);
        for _ in 0..10 {
            let mut hands = [Hand::default(); 2];
            hands[RIGHT].west = held;
            deleted += usize::from(b.deletes(&mut hands, X, typing, 0.01));
            left |= hands[RIGHT].west;
        }
        (deleted, left)
    }

    #[test]
    fn x_deletes_once_then_again_and_again_while_held() {
        let mut b = TypingButtons::default();
        assert_eq!(x(&mut b, true, true), (1, false));
        for _ in 0..3 {
            assert_eq!(x(&mut b, true, true), (0, false));
        }
        for _ in 0..4 {
            assert_eq!(x(&mut b, true, true), (1, false));
        }
        assert_eq!(x(&mut b, false, true), (0, false));
        assert_eq!(x(&mut b, true, true), (1, false));
    }

    #[test]
    fn a_press_of_x_does_one_thing_until_let_go() {
        let mut b = TypingButtons::default();
        assert_eq!(x(&mut b, true, false), (0, true), "no keyboard");
        assert_eq!(x(&mut b, true, true), (0, true), "the keyboard came up");
        x(&mut b, false, true);
        assert_eq!(x(&mut b, true, true), (1, false));
        assert_eq!(x(&mut b, true, false), (0, false), "the keyboard closed");
        x(&mut b, false, false);
        assert_eq!(x(&mut b, true, false), (0, true));
    }

    /// Pulls the left trigger this far: whether it holds Shift, and whether
    /// it still clicks.
    fn pull(b: &mut TypingButtons, trigger: f32, typing: bool, off: bool) -> (bool, bool) {
        let mut left = Hand {
            trigger,
            ..Default::default()
        };
        (b.shift(&mut left, typing, off), left.trigger > 0.0)
    }

    #[test]
    fn the_left_trigger_holds_shift_off_the_panels_and_clicks_on_them() {
        let mut b = TypingButtons::default();
        assert_eq!(pull(&mut b, 1.0, true, true), (true, false));
        // Its ray crosses the keys, and the keyboard closes.
        assert_eq!(pull(&mut b, 1.0, true, false), (true, false));
        assert_eq!(pull(&mut b, 0.5, false, true), (true, false));
        assert_eq!(pull(&mut b, 0.0, false, true), (false, false));

        assert_eq!(pull(&mut b, 1.0, false, true), (false, true));
        pull(&mut b, 0.0, true, true);
        assert_eq!(pull(&mut b, 1.0, true, false), (false, true));
        assert_eq!(pull(&mut b, 1.0, true, true), (false, true), "swept off");
    }

    #[test]
    fn a_left_trigger_pulled_with_its_grip_swings_the_picture() {
        let mut b = TypingButtons::default();
        let mut left = Hand {
            trigger: 1.0,
            squeeze: 1.0,
            ..Default::default()
        };
        assert!(!b.shift(&mut left, true, true));
        assert_eq!(left.trigger, 1.0);
    }

    #[test]
    fn x_is_where_each_controller_has_it() {
        assert_eq!(delete_button(Controllers::Frame), X);
        let south = Some((LEFT, Button::South));
        assert_eq!(delete_button(Controllers::Touch), south);
        assert_eq!(delete_button(Controllers::Vive), None);
        let label = |c| delete_label(c).unwrap_or_default();
        assert_eq!(label(Controllers::Frame), "X");
        assert_eq!(label(Controllers::Touch), "X");
        assert_eq!(label(Controllers::Index), "Left A");
    }
}
