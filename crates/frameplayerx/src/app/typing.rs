//! The on-screen keyboard: which one shows for the field typed in, and how
//! what is typed on it gets there.

use super::frame::{escape, key};
use super::{ADJUST, App, KEYBOARD, MAIN, TRACKS};
use crate::input::bindings::{Button, ButtonAction, LEFT};
use crate::input::controls::GRIP;
use crate::input::evdev::us_qwerty_text;
use crate::input::hand_buttons::HandButton;
use crate::input::ime::{Ime, Input, Method, Output};
use crate::input::km_bindings::{InputBind, KeyAction, KeyCode, Modifiers};
use crate::input::typing_buttons::{self, TypingButtons};
use crate::platform::clipboard::Clipboard;
use crate::ui::keyboard::{self, Press, STRIP};
use crate::ui::keyboard_layouts::Layout;
use egui::{Event, Key};
use fp_render::Renderer;
use fp_xr::{Controllers, Hand};

/// What is between a pressed key and the field it types in.
#[derive(Default)]
pub(super) struct Typing {
    /// Composes Chinese or Japanese typed on the on-screen keyboard.
    ime: Option<Ime>,
    /// One that couldn't start: its keyboard is the English one from then on.
    failed: Option<Method>,
    clipboard: Clipboard,
    /// The panel and the text field the last paste goes into.
    pasting: Option<(usize, egui::Id)>,
    /// Copy was pressed on the on-screen keyboard this frame.
    copying: bool,
    buttons: TypingButtons,
}

impl Typing {
    /// Another keyboard was chosen: one that couldn't start may now.
    pub(super) fn keyboard_changed(&mut self) {
        self.failed = None;
    }

    pub(super) fn copy(&mut self, text: String) {
        self.clipboard.copy(text);
    }

    /// Whether Copy was pressed on the on-screen keyboard, once.
    pub(super) fn take_copying(&mut self) -> bool {
        std::mem::take(&mut self.copying)
    }
}

impl App {
    /// The visible panel with a text field in focus.
    pub(super) fn keyboard_target(&self) -> Option<usize> {
        [MAIN, ADJUST, TRACKS]
            .into_iter()
            .find(|&i| self.panels[i].visible && self.panels[i].wants_keyboard())
    }

    /// The floating keyboard shows under a text field being typed in, unless
    /// a keyboard with letter keys is connected to type with and Show
    /// keyboard, in its place, wasn't pressed.
    pub(super) fn floating_keyboard_wanted(&self) -> bool {
        self.keyboard_target().is_some() && (!self.ui.km.status.keyboard || self.ui.keyboard.anyway)
    }

    /// X deletes in the field typed in while the floating keyboard shows,
    /// unless it is set to click, as the trigger does.
    pub(super) fn delete_with_button(&mut self, hands: &mut [Hand; 2], dt: f32) {
        let kind = self.ui.controllers;
        let clicks = |&(hand, button): &(usize, Button)| {
            let grip = GRIP.begins(hands[hand].squeeze);
            if kind == Controllers::Frame {
                self.settings.controls.hand(hand).action(button, grip) == ButtonAction::Click
            } else {
                let bind = InputBind::Hand {
                    button: HandButton::X,
                    grip,
                };
                self.settings.keyboard_mouse.does(bind) == Some(KeyAction::Click)
            }
        };
        let button = typing_buttons::delete_button(kind).filter(|b| !clicks(b));
        let target = self
            .keyboard_target()
            .filter(|_| self.floating_keyboard_wanted());
        let typing = target.is_some();
        if self.typing.buttons.deletes(hands, button, typing, dt)
            && let Some(target) = target
        {
            let method = self.keyboard_layouts(target).1.method.as_ref();
            let method = method.map(|m| m.method);
            self.ui.keyboard.typed_elsewhere();
            self.type_press(Press::Key(Key::Backspace), target, method);
            self.activity.note();
        }
    }

    /// The left trigger holds Shift while the floating keyboard has that key
    /// and its ray is on no panel.
    pub(super) fn hold_shift(&mut self, left: &mut Hand) {
        let typing = self.floating_keyboard_wanted()
            && self
                .keyboard_target()
                .is_some_and(|t| self.keyboard_layouts(t).1.method.is_none());
        let off_panels = self.pointer.aims[LEFT].is_some_and(|a| a.hit.is_none());
        let held = self.typing.buttons.shift(left, typing, off_panels) && typing;
        if held {
            self.activity.note();
        }
        if held != self.ui.keyboard.shift_held {
            self.ui.keyboard.shift_held = held;
            self.panels[KEYBOARD].request_repaint();
        }
    }

    /// The keyboard set, and the one that shows for the field typed in on
    /// `target`: the English one when switched to, or when the field takes
    /// plain letters and the set one composes characters.
    pub(super) fn keyboard_layouts(&self, target: usize) -> (&'static Layout, &'static Layout) {
        let english = Layout::of("en");
        let state = &self.ui.keyboard;
        let set = self.settings.keyboard_language();
        let own = if state.preview {
            Layout::named(&set)
        } else {
            Layout::of(&set)
        };
        let method = own.method.as_ref().map(|m| m.method);
        if method.is_some() && method == self.typing.failed {
            return (english, english);
        }
        let switched = if method.is_some() && keyboard::in_latin_field(&self.panels[target].ctx) {
            !state.own_in_latin
        } else {
            state.english
        };
        let shown = if switched && own.switch.is_some() {
            english
        } else {
            own
        };
        (own, shown)
    }

    /// How far the keyboard's keys are below the middle of its panel, which
    /// has the suggestions over them, and how much of its top shows nothing
    /// because there are none (metres).
    pub(super) fn keyboard_strip(&self, target: Option<usize>) -> (f32, f32) {
        let panel = &self.panels[KEYBOARD];
        let strip = STRIP / panel.points().y * panel.size.y;
        let composes = target.is_some_and(|t| self.keyboard_layouts(t).1.method.is_some());
        (strip / 2.0, if composes { 0.0 } else { strip })
    }

    /// Paints the keyboard for the field in focus on `target`, if there is
    /// one, and types what was pressed into it.
    pub(super) fn paint_keyboard(
        &mut self,
        renderer: &mut Renderer,
        time: f64,
        target: Option<usize>,
    ) {
        self.take_pasted();
        let field = target.and_then(|t| self.panels[t].ctx.memory(egui::Memory::focused));
        if field != self.ui.keyboard.field {
            self.ui.keyboard.enter(field);
            if let Some(ime) = &mut self.typing.ime {
                ime.forget();
            }
            self.panels[KEYBOARD].request_repaint();
        }
        let Some(target) = target else {
            return;
        };
        // The whole keyboard, or with a keyboard connected Show keyboard and
        // what is composed on that one, the only part rays stop on.
        let full = self.floating_keyboard_wanted();
        let (own, shown) = self.keyboard_layouts(target);
        let method = shown.method.as_ref().map(|m| m.method);
        if let Some(method) = method.filter(|_| !self.ui.keyboard.preview) {
            // Before the first key, as it takes a moment.
            self.ime(method);
        }
        self.take_composed(target);
        let painted = Some((full, shown.language));
        if painted != self.ui.keyboard.painted {
            self.ui.keyboard.painted = painted;
            self.panels[KEYBOARD].request_repaint();
        }
        if !self.panels[KEYBOARD].needs_paint() {
            return;
        }
        let mut presses = Vec::new();
        let (mut show, mut solid) = (false, None);
        let state = &mut self.ui.keyboard;
        let panel = &mut self.panels[KEYBOARD];
        let r = panel.paint(renderer, time, |ctx| {
            if full {
                presses = keyboard::keyboard(ctx, state, shown, own);
                solid = keyboard::solid(ctx, shown);
            } else {
                let beside = keyboard::beside_a_real_one(ctx, state, shown, own);
                (presses, show, solid) = (beside.presses, beside.show, beside.solid);
            }
        });
        if let Err(e) = r {
            log::error!("painting the keyboard: {e}");
        }
        panel.solid = solid;
        if show {
            self.ui.keyboard.anyway = true;
            self.panels[KEYBOARD].request_repaint();
        }
        for press in presses {
            self.type_press(press, target, method);
        }
    }

    /// Types a key of a real keyboard into `target` through the input
    /// method, if the keyboard set composes characters; false leaves it to
    /// go there as it is.
    pub(super) fn compose_key(
        &mut self,
        target: usize,
        code: KeyCode,
        mods: Modifiers,
        text: Option<&str>,
    ) -> bool {
        let (own, shown) = self.keyboard_layouts(target);
        let method = shown.method.as_ref().map(|m| m.method);
        if own.method.is_none() {
            return false;
        }
        if keyboard::SWITCH_KEY == (InputBind::Key { code, mods }) {
            self.type_press(Press::Switch, target, method);
            return true;
        }
        let Some(method) = method.filter(|_| !mods.ctrl && !mods.alt) else {
            return false;
        };
        let composing = !self.ui.keyboard.composing.typed.is_empty();
        let input = match code.to_egui_key() {
            Some(Key::Escape) if composing => Input::Cancel,
            Some(
                key @ (Key::Space
                | Key::Enter
                | Key::Backspace
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::PageUp
                | Key::PageDown),
            ) if composing || !mods.shift => Input::Key(key),
            // Would move the cursor from under what is being composed.
            Some(Key::Home | Key::End | Key::Delete | Key::Tab) if composing => return true,
            _ => {
                // Zhuyin goes by where the keys are, not by what they type.
                let us = us_qwerty_text(code, mods, false).filter(|_| method == Method::Zhuyin);
                let Some(text) = us.or_else(|| text.map(str::to_string)) else {
                    return false;
                };
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_graphic() => Input::Letter(c),
                    _ => Input::Text(text),
                }
            }
        };
        self.feed_ime(method, input);
        true
    }

    /// Types one press into `target`, through the input method if the
    /// keyboard composes.
    pub(super) fn type_press(&mut self, press: Press, target: usize, method: Option<Method>) {
        if press == Press::Paste {
            self.paste(target);
            return;
        }
        if press == Press::Copy {
            self.copy_field(target);
            return;
        }
        if press == Press::Switch {
            let state = &mut self.ui.keyboard;
            if keyboard::in_latin_field(&self.panels[target].ctx) {
                state.own_in_latin = !state.own_in_latin;
            } else {
                state.english = !state.english;
            }
            state.symbols = false;
            self.panels[KEYBOARD].request_repaint();
        }
        let Some(method) = method else {
            let (events, close) = press.events();
            for e in events {
                self.panels[target].push(e);
            }
            if close {
                self.panels[target].push(escape());
            }
            return;
        };
        let inputs = match press {
            Press::Letter(c) | Press::Accent(c) => vec![Input::Letter(c)],
            Press::Text(text) => vec![Input::Text(text)],
            Press::Key(key) => vec![Input::Key(key)],
            Press::Pick(choice) => vec![Input::Pick(choice)],
            Press::Page { next } => vec![Input::Page { next }],
            Press::Switch | Press::Copy | Press::Paste => vec![Input::Finish],
            Press::Close => vec![Input::Finish, Input::Key(Key::Escape)],
        };
        for input in inputs {
            self.feed_ime(method, input);
        }
    }

    /// Ctrl with C, X or V on a real keyboard: copies, cuts or pastes in the
    /// field in focus on `target`. False for any other key.
    pub(super) fn clipboard_key(&mut self, target: usize, code: KeyCode, repeat: bool) -> bool {
        match code {
            KeyCode::C => self.panels[target].push(Event::Copy),
            KeyCode::X => self.panels[target].push(Event::Cut),
            KeyCode::V if repeat => {}
            KeyCode::V => self.paste(target),
            _ => return false,
        }
        true
    }

    /// Copies what is selected in the field in focus on `target`, or with
    /// nothing selected all of it.
    fn copy_field(&mut self, target: usize) {
        let panel = &mut self.panels[target];
        let selected = panel
            .ctx
            .memory(egui::Memory::focused)
            .and_then(|field| egui::text_edit::TextEditState::load(&panel.ctx, field))
            .and_then(|state| state.cursor.char_range())
            .is_some_and(|range| !range.is_empty());
        if selected {
            panel.push(Event::Copy);
        } else {
            panel.push(Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            });
            panel.push(Event::Copy);
            // Out of the selection, which the next letter would replace.
            panel.push(key(Key::ArrowRight));
        }
        self.typing.copying = true;
    }

    /// Asks for what was copied last, to go into the field in focus on
    /// `target`.
    pub(super) fn paste(&mut self, target: usize) {
        let field = self.panels[target].ctx.memory(egui::Memory::focused);
        self.typing.pasting = field.map(|field| (target, field));
        self.typing.clipboard.paste();
    }

    /// Types what a paste has brought, unless its field has been left.
    pub(super) fn take_pasted(&mut self) {
        let Some(pasted) = self.typing.clipboard.pasted() else {
            return;
        };
        let Some((target, field)) = self.typing.pasting else {
            return;
        };
        let focused = self.panels[target].ctx.memory(egui::Memory::focused);
        if self.keyboard_target() != Some(target) || focused != Some(field) {
            return;
        }
        let Some(text) = pasted else {
            self.ui.toast(tr!("keyboard-nothing-to-paste"));
            return;
        };
        let composing = !self.ui.keyboard.composing.typed.is_empty();
        match self.typing.ime.as_ref().map(|i| i.method) {
            // After what is being composed, which it ends.
            Some(method) if composing => self.feed_ime(method, Input::Text(text)),
            _ => self.panels[target].push(Event::Paste(text)),
        }
    }

    fn feed_ime(&mut self, method: Method, input: Input) {
        if self.ui.keyboard.preview || self.ime(method).send(input.clone()) {
            return;
        }
        // It had ended, unused for a while.
        self.typing.ime = None;
        self.ui.keyboard.composing = Default::default();
        self.ime(method).send(input);
    }

    /// The input method `method`, started if it isn't running.
    fn ime(&mut self, method: Method) -> &Ime {
        if self.typing.ime.as_ref().is_some_and(|i| i.method != method) {
            self.typing.ime = None;
            self.ui.keyboard.composing = Default::default();
        }
        self.typing.ime.get_or_insert_with(|| Ime::start(method))
    }

    /// Types into `target` what the input method has come up with.
    fn take_composed(&mut self, target: usize) {
        let Some(ime) = &self.typing.ime else {
            return;
        };
        let method = ime.method;
        let on_screen = self.floating_keyboard_wanted();
        for output in ime.poll() {
            match output {
                Output::Text(text) => self.panels[target].push(Event::Text(text)),
                Output::Key(k) => {
                    self.panels[target].push(key(k));
                    if k == Key::Enter && on_screen {
                        self.panels[target].push(escape());
                    }
                }
                Output::Composing(composing) => {
                    self.ui.keyboard.composing = composing;
                    self.panels[KEYBOARD].request_repaint();
                }
                Output::Failed(e) => {
                    log::warn!("{method:?} input method: {e}");
                    self.typing.ime = None;
                    self.typing.failed = Some(method);
                    self.ui.keyboard.composing = Default::default();
                    self.ui.toast(tr!("keyboard-failed"));
                    break;
                }
            }
        }
    }
}
