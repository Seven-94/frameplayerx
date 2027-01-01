//! Physical keyboards, mice and gamepads: what is pressed on them, and
//! where it goes.

use super::frame::escape;
use super::{App, FrameInput, MAIN};
use crate::input::evdev::{EvdevReader, KmEvent};
use crate::input::km_bindings::{InputBind, KeyCode, Modifiers};
use crate::input::mouse::{Click, KmCmd, KmControls};
use crate::ui::{Screen, SettingsTab};

#[derive(Default)]
pub(super) struct KeysAndMouse {
    pub(super) reader: Option<EvdevReader>,
    injected: Vec<KmEvent>,
    pub(super) controls: KmControls,
    /// The press that clicks where the head or a controller points.
    pub(super) click: Click,
}

impl App {
    /// Starts reading keyboards, mice and gamepads from `/dev/input/event*`
    /// (called in `headset::run`, left off in unit tests and `--preview` so host
    /// typing never leaks into scripted runs).
    pub fn enable_evdev(&mut self) {
        let reader = EvdevReader::new();
        self.ui.km.status = reader.status();
        self.km.reader = Some(reader);
    }

    /// Queues a synthetic keyboard, mouse or gamepad event (for `--preview`
    /// and tests).
    pub fn push_km(&mut self, event: KmEvent) {
        self.km.injected.push(event);
    }

    /// What was pressed and moved since the last frame, in focus or not.
    pub(super) fn read_devices(&mut self, unfocused: bool) -> Vec<KmEvent> {
        let mut events = Vec::new();
        if let Some(reader) = &mut self.km.reader {
            events = reader.poll(!unfocused);
            let status = reader.status();
            if self.ui.km.status != status {
                self.ui.km.status = status;
                self.panels[MAIN].request_repaint();
            }
        }
        let queued = std::mem::take(&mut self.km.injected);
        if !unfocused {
            events.extend(queued);
        }
        events
    }

    /// Physical keyboard, mouse and gamepad shortcuts, remap capture, and
    /// text-field routing.
    pub(super) fn keyboard_and_mouse(
        &mut self,
        input: &FrameInput,
        events: &[KmEvent],
        mut cmds: Vec<KmCmd>,
        over_ui: bool,
        raw_wheel_dy: f32,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        let on_km_settings = self.panels[MAIN].visible
            && self.ui.screen == Screen::Settings
            && self.ui.settings_page.tab == SettingsTab::InputDevices;
        if !on_km_settings {
            self.ui.km.listening = None;
        }

        if let Some(target_action) = self.ui.km.listening {
            self.km.controls.clear();
            let controllers = self.gestures.changes();
            let mut pressed = events.iter().chain(controllers);
            if let Some(bind) = pressed.find_map(KmEvent::pressed) {
                self.ui.km.listening = None;
                // Esc cancels, as a keyboard user expects.
                let cancel = bind == InputBind::key(KeyCode::Escape);
                let moved = (!cancel)
                    .then(|| self.settings.keyboard_mouse.bind(target_action, bind))
                    .flatten();
                if let Some(prev) = moved {
                    self.ui.toast(tr!(
                        "toast-km-rebound",
                        input = bind.label(self.ui.button_names()),
                        action = prev.label()
                    ));
                }
                self.panels[MAIN].request_repaint();
                self.activity.note();
            }
            for km_cmd in cmds {
                self.run_km_cmd(km_cmd, input, buzz);
            }
            return;
        }

        if let Some(target) = self.keyboard_target() {
            self.km.controls.clear_keys();
            let mut rest = Vec::new();
            for ev in events {
                match ev {
                    KmEvent::Key {
                        code,
                        mods,
                        pressed,
                        repeat,
                        text,
                    } => {
                        self.activity.note();
                        if *pressed && self.compose_key(target, *code, *mods, text.as_deref()) {
                            continue;
                        }
                        if *pressed && *code == KeyCode::Escape && mods.is_empty() {
                            self.panels[target].push(escape());
                            continue;
                        }
                        if *pressed
                            && *mods == Modifiers::CTRL
                            && self.clipboard_key(target, *code, *repeat)
                        {
                            continue;
                        }
                        if let Some(ekey) = code.to_egui_key() {
                            self.panels[target].push(egui::Event::Key {
                                key: ekey,
                                physical_key: None,
                                pressed: *pressed,
                                repeat: *repeat,
                                modifiers: mods.to_egui(),
                            });
                        }
                        if *pressed && let Some(t) = text {
                            self.panels[target].push(egui::Event::Text(t.clone()));
                        }
                    }
                    other => rest.push(other.clone()),
                }
            }
            let playing = self.playback.is_some();
            cmds.extend(self.km.controls.update(
                &rest,
                &self.settings.keyboard_mouse,
                playing,
                over_ui,
                raw_wheel_dy,
                input.dt,
            ));
            if !cmds.is_empty() {
                self.activity.note();
            }
            for km_cmd in cmds {
                self.run_km_cmd(km_cmd, input, buzz);
            }
            return;
        }

        let playing = self.playback.is_some();
        if !playing && self.panels[MAIN].visible {
            for ev in events {
                if let KmEvent::Key {
                    code,
                    mods,
                    pressed: true,
                    ..
                } = *ev
                    && mods.is_empty()
                {
                    let delta = match code {
                        KeyCode::Up => Some(60.0),
                        KeyCode::Down => Some(-60.0),
                        KeyCode::PageUp => Some(self.panels[MAIN].points().y * 0.8),
                        KeyCode::PageDown => Some(-self.panels[MAIN].points().y * 0.8),
                        _ => None,
                    };
                    if let Some(dy) = delta {
                        self.panels[MAIN].push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, dy),
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
            }
        }

        cmds.extend(self.km.controls.update(
            events,
            &self.settings.keyboard_mouse,
            playing,
            over_ui,
            raw_wheel_dy,
            input.dt,
        ));
        if !cmds.is_empty() {
            self.activity.note();
        }
        for km_cmd in cmds {
            self.run_km_cmd(km_cmd, input, buzz);
        }
    }

    pub(super) fn run_km_cmd(
        &mut self,
        cmd: KmCmd,
        input: &FrameInput,
        buzz: &mut Vec<(usize, f32, i64)>,
    ) {
        match cmd {
            KmCmd::Control(c) => self.run_cmd(c, input, buzz),
            KmCmd::Scroll(points) => {
                if let Some(i) = self.pointer.hovered() {
                    let pointable = self.panels.pointable();
                    pointable[i].push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, points),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::km_bindings::KeyAction;
    use crate::settings::Settings;
    use crate::ui;
    use fp_library::Library;
    use fp_xr::{Controllers, Hand};
    use std::time::{Duration, Instant};

    fn test_app() -> App {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let library = Library::open_in_memory().expect("in-memory library");
        App::new(settings, library)
    }

    /// Focuses a text field on the main panel.
    fn focus_field(app: &mut App, latin: bool) {
        app.panels[MAIN].visible = true;
        let mut typed = String::new();
        for _ in 0..2 {
            let raw = app.panels[MAIN].input(0.0);
            let _ = app.panels[MAIN].ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.text_edit_singleline(&mut typed);
                    r.request_focus();
                    if latin {
                        ui::keyboard::latin_field(&r);
                    }
                });
            });
        }
        assert_eq!(app.keyboard_target(), Some(MAIN));
    }

    #[test]
    fn a_real_keyboard_composes_what_the_one_set_does() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let mut app = test_app();
        focus_field(&mut app, false);
        let key = |app: &mut App, code, mods, text| app.compose_key(MAIN, code, mods, text);
        let none = Modifiers::NONE;
        assert!(!key(&mut app, KeyCode::N, none, Some("n")), "English");

        app.settings.keyboard = Some("zh-CN".into());
        app.ui.keyboard.preview = true;
        assert!(key(&mut app, KeyCode::N, none, Some("n")));
        assert!(key(&mut app, KeyCode::Enter, none, None));
        // Shortcuts of the field's, its Esc and selecting are left alone.
        assert!(!key(&mut app, KeyCode::V, ctrl, None));
        assert!(!key(&mut app, KeyCode::Escape, none, None));
        assert!(!key(&mut app, KeyCode::Left, Modifiers::SHIFT, None));
        app.ui.keyboard.composing.typed = "ni".into();
        assert!(key(&mut app, KeyCode::Escape, none, None));
        assert!(key(&mut app, KeyCode::Home, none, None));

        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(!key(&mut app, KeyCode::N, none, Some("n")), "English");
        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(key(&mut app, KeyCode::N, none, Some("n")));

        // An address or a password starts in English.
        focus_field(&mut app, true);
        assert!(!key(&mut app, KeyCode::N, none, Some("n")));
        assert!(key(&mut app, KeyCode::Space, ctrl, None));
        assert!(key(&mut app, KeyCode::N, none, Some("n")));
    }

    #[test]
    fn typing_into_focused_field_suppresses_shortcuts_and_a_keyboard_hides_the_floating_one() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        let mut typed = String::new();

        // Give a TextEdit focus on the main panel.
        let raw = app.panels[MAIN].input(0.0);
        let _ = app.panels[MAIN].ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = ui.text_edit_singleline(&mut typed);
                r.request_focus();
            });
        });
        assert_eq!(app.keyboard_target(), Some(MAIN));
        assert!(app.floating_keyboard_wanted());
        app.ui.km.status.keyboard = true;
        assert!(
            !app.floating_keyboard_wanted(),
            "a connected keyboard hides the floating one"
        );
        // Show keyboard, in its place, brings it up anyway.
        app.ui.keyboard.anyway = true;
        assert!(app.floating_keyboard_wanted());
        app.ui.keyboard.anyway = false;
        assert!(!app.settings.follow);

        // Pressing `F` (normally Screen follows you) types "f" instead of
        // flipping `settings.follow`.
        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::F,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: Some("f".into()),
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );
        assert!(!app.settings.follow, "shortcut must not fire while typing");

        let raw2 = app.panels[MAIN].input(0.016);
        let _ = app.panels[MAIN].ctx.run(raw2, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut typed);
            });
        });
        assert_eq!(typed, "f");

        // Escape blurs the focused field rather than navigating away.
        app.ui.screen = Screen::Settings;
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Escape,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: None,
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );
        assert_eq!(app.ui.screen, Screen::Settings);
    }

    /// The left and right controllers for a frame of `app`, and what is
    /// left of them for everything but typing.
    fn hold(app: &mut App, hands: [Hand; 2]) -> [Hand; 2] {
        let mut input = FrameInput {
            hands,
            dt: 0.011,
            ..Default::default()
        };
        app.steady_hands(&mut input);
        input.hands
    }

    fn deleted(app: &mut App) -> bool {
        let events = app.panels[MAIN].input(0.0).events;
        let backspace = |e: &egui::Event| {
            matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    ..
                }
            )
        };
        events.iter().any(backspace)
    }

    #[test]
    fn x_deletes_while_the_floating_keyboard_shows_whatever_it_is_set_to_but_click() {
        use crate::input::bindings::{ButtonAction, LEFT, RIGHT};
        let mut app = test_app();
        let mut x = [Hand::default(); 2];
        x[RIGHT].west = true;
        assert!(hold(&mut app, x)[RIGHT].west, "nothing is typed in");
        assert!(!deleted(&mut app));
        hold(&mut app, Default::default());

        focus_field(&mut app, false);
        assert!(!hold(&mut app, x)[RIGHT].west);
        assert!(deleted(&mut app));
        hold(&mut app, Default::default());
        // Behind Show keyboard, it is what it always is.
        app.ui.km.status.keyboard = true;
        assert!(hold(&mut app, x)[RIGHT].west);
        assert!(!deleted(&mut app));
        app.ui.km.status.keyboard = false;
        hold(&mut app, Default::default());

        app.settings.controls.right.west = ButtonAction::Click;
        let clicking = hold(&mut app, x)[RIGHT];
        assert_eq!(clicking.trigger, 1.0);
        assert!(!deleted(&mut app));

        // Touch has its X on the left, and lists it elsewhere.
        app.ui.controllers = Controllers::Touch;
        hold(&mut app, Default::default());
        let mut x = [Hand::default(); 2];
        x[LEFT].south = true;
        assert!(!hold(&mut app, x)[LEFT].south);
        assert!(deleted(&mut app));
        assert!(app.gestures.changes().is_empty(), "it does nothing else");
    }

    #[test]
    fn the_left_trigger_is_the_keyboards_shift_while_it_points_at_no_panel() {
        use crate::app::KEYBOARD;
        use crate::input::bindings::LEFT;
        use crate::world::Aim;
        let mut app = test_app();
        focus_field(&mut app, false);
        let mut pulled = [Hand::default(); 2];
        pulled[LEFT].trigger = 1.0;
        app.pointer.aims[LEFT] = Some(Aim::default());
        assert_eq!(hold(&mut app, pulled)[LEFT].trigger, 0.0);
        assert!(app.ui.keyboard.shift_held);
        assert_eq!(hold(&mut app, Default::default())[LEFT].trigger, 0.0);
        assert!(!app.ui.keyboard.shift_held);

        // On a key it types, and where there is no Shift it clicks.
        if let Some(aim) = &mut app.pointer.aims[LEFT] {
            aim.hit = Some((KEYBOARD, 1.0, egui::Pos2::ZERO));
        }
        assert_eq!(hold(&mut app, pulled)[LEFT].trigger, 1.0);
        hold(&mut app, Default::default());
        app.pointer.aims[LEFT] = Some(Aim::default());
        app.settings.keyboard = Some("ja".into());
        app.ui.keyboard.preview = true;
        assert_eq!(hold(&mut app, pulled)[LEFT].trigger, 1.0);
        assert!(!app.ui.keyboard.shift_held);
    }

    #[test]
    fn the_copy_key_copies_the_selection_or_the_whole_field() {
        use crate::ui::keyboard::Press;
        use egui::text::{CCursor, CCursorRange};
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        let mut typed = String::from("https://nas:8096");
        // Presses Copy with this selected: what is copied, and what is
        // selected after.
        let mut copy = |app: &mut App, from: usize, to: usize, hidden: bool| {
            let range = CCursorRange::two(CCursor::new(from), CCursor::new(to));
            let mut copied = None;
            let mut after = None;
            for pass in 0..2 {
                if pass == 1 {
                    app.type_press(Press::Copy, MAIN, None);
                    assert!(app.typing.take_copying());
                }
                let raw = app.panels[MAIN].input(0.0);
                let out = app.panels[MAIN].ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let field = egui::TextEdit::singleline(&mut typed).password(hidden);
                        let mut out = field.show(ui);
                        out.response.request_focus();
                        after = out.cursor_range;
                        if pass == 0 {
                            out.state.cursor.set_char_range(Some(range));
                            out.state.store(ctx, out.response.id);
                        }
                    });
                });
                for command in out.platform_output.commands {
                    if let egui::OutputCommand::CopyText(text) = command {
                        copied = Some(text);
                    }
                }
            }
            (copied, after.map(|r| r.as_sorted_char_range()))
        };
        copy(&mut app, 0, 0, false);
        let part = copy(&mut app, 8, 11, false);
        assert_eq!(part, (Some("nas".into()), Some(8..11)));
        let all = copy(&mut app, 3, 3, false);
        assert_eq!(all, (Some("https://nas:8096".into()), Some(16..16)));
        assert_eq!(copy(&mut app, 3, 3, true).0, None, "a hidden password");
    }

    #[test]
    fn ctrl_c_and_v_copy_and_paste_text() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        // Runs the field, `also` focusing or selecting in it, and hands what
        // was copied in it to the clipboard, as painting does.
        let mut typed = String::from("https://nas:8096");
        let mut run = |app: &mut App, also: &dyn Fn(&egui::Response)| {
            let raw = app.panels[MAIN].input(0.0);
            let out = app.panels[MAIN].ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    also(&ui.text_edit_singleline(&mut typed));
                });
            });
            for command in out.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    app.typing.copy(text);
                }
            }
            typed.clone()
        };
        let press = |app: &mut App, code| {
            let key = KmEvent::Key {
                code,
                mods: Modifiers::CTRL,
                pressed: true,
                repeat: false,
                text: None,
            };
            let input = FrameInput::default();
            app.keyboard_and_mouse(&input, &[key], Vec::new(), true, 0.0, &mut Vec::new());
        };
        run(&mut app, &egui::Response::request_focus);
        press(&mut app, KeyCode::A);
        press(&mut app, KeyCode::X);
        assert_eq!(run(&mut app, &|_| {}), "", "cut");
        let paste = |app: &mut App| {
            press(app, KeyCode::V);
            let asked = Instant::now();
            while app.panels[MAIN].idle() && asked.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
                app.take_pasted();
            }
        };
        for pasted in ["https://nas:8096", "https://nas:8096https://nas:8096"] {
            paste(&mut app);
            assert_eq!(run(&mut app, &|_| {}), pasted);
        }

        // Left before the text came, the field gets none of it.
        app.paste(MAIN);
        run(&mut app, &egui::Response::surrender_focus);
        std::thread::sleep(Duration::from_millis(100));
        app.take_pasted();
        assert!(app.panels[MAIN].idle());
    }

    #[test]
    fn remap_listening_captures_key_and_moves_conflicting_binding() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        app.ui.screen = Screen::Settings;
        app.ui.settings_page.tab = SettingsTab::InputDevices;
        app.ui.km.listening = Some(KeyAction::Mute);

        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Space,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: Some(" ".into()),
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );

        assert_eq!(app.ui.km.listening, None);
        assert_eq!(
            app.settings
                .keyboard_mouse
                .action_for(InputBind::key(KeyCode::Space)),
            Some(KeyAction::Mute)
        );
        assert!(app.ui.toast.is_some(), "reassignment shows a toast");
    }

    #[test]
    fn a_page_waiting_for_a_button_takes_one_with_the_grip_held() {
        use crate::input::hand_buttons::HandButton;
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        app.ui.screen = Screen::Settings;
        app.ui.settings_page.tab = SettingsTab::InputDevices;
        app.ui.controllers = Controllers::Index;
        app.ui.km.listening = Some(KeyAction::Mute);
        let frame = |app: &mut App, squeeze, south| {
            let mut hands = [Hand::default(); 2];
            hands[1].squeeze = squeeze;
            hands[1].south = south;
            app.read_hand_buttons(&mut hands);
            let input = FrameInput {
                hands,
                dt: 0.016,
                ..Default::default()
            };
            let (outside, mut buzz) = ((false, None), Vec::new());
            app.controller(&input, true, outside, glam::Mat4::IDENTITY, &mut buzz);
            app.keyboard_and_mouse(&input, &[], Vec::new(), true, 0.0, &mut buzz);
            hands[1].squeeze
        };
        assert_eq!(frame(&mut app, 1.0, false), 0.0, "the page stays put");
        assert_eq!(app.ui.km.listening, Some(KeyAction::Mute));
        frame(&mut app, 1.0, true);
        assert_eq!(app.ui.km.listening, None);
        let given = InputBind::gripped(HandButton::A);
        let km = &app.settings.keyboard_mouse;
        assert_eq!(km.action_for(given), Some(KeyAction::Mute));
        assert_eq!(km.hands(KeyAction::PlayPause).len(), 1, "A alone is kept");
        assert!(app.ui.toast.is_some(), "it was Bookmark's");
        assert_eq!(frame(&mut app, 1.0, false), 0.0, "still held");
        frame(&mut app, 0.0, false);
        assert_eq!(frame(&mut app, 1.0, false), 1.0);
    }

    #[test]
    fn other_controllers_buttons_do_what_is_listed() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        let press = |app: &mut App, kind| {
            app.ui.controllers = kind;
            app.ui.screen = Screen::Settings;
            app.ui.km.listening = None;
            for east in [true, false] {
                let mut hands = [Hand::default(); 2];
                hands[1].east = east;
                app.read_hand_buttons(&mut hands);
                let input = FrameInput {
                    hands,
                    dt: 0.016,
                    ..Default::default()
                };
                let outside = (false, None);
                app.controller(
                    &input,
                    false,
                    outside,
                    glam::Mat4::IDENTITY,
                    &mut Vec::new(),
                );
            }
            app.ui.screen != Screen::Settings
        };
        assert!(press(&mut app, Controllers::Touch), "B goes back");
        let b = InputBind::hand(crate::input::hand_buttons::HandButton::B);
        app.settings.keyboard_mouse.unbind(KeyAction::Back, b);
        assert!(!press(&mut app, Controllers::Touch));
        // The Frame's own have their own settings.
        app.settings.controls.right.east = crate::input::bindings::ButtonAction::Nothing;
        app.settings.keyboard_mouse = Default::default();
        assert!(press(&mut app, Controllers::Touch));
    }

    #[test]
    fn escape_cancels_waiting_for_a_key() {
        let mut app = test_app();
        app.panels[MAIN].visible = true;
        app.ui.screen = Screen::Settings;
        app.ui.settings_page.tab = SettingsTab::InputDevices;
        app.ui.km.listening = Some(KeyAction::Mute);
        let before = app.settings.keyboard_mouse.clone();

        let mut buzz = Vec::new();
        app.keyboard_and_mouse(
            &FrameInput {
                dt: 0.016,
                ..Default::default()
            },
            &[KmEvent::Key {
                code: KeyCode::Escape,
                mods: Modifiers::NONE,
                pressed: true,
                repeat: false,
                text: None,
            }],
            Vec::new(),
            true,
            0.0,
            &mut buzz,
        );

        assert_eq!(app.ui.km.listening, None);
        assert_eq!(app.settings.keyboard_mouse, before, "nothing bound");
    }
}
