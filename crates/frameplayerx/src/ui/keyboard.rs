//! A virtual keyboard panel for text fields (search, addresses, passwords).

use super::keyboard_layouts::{Layout, upper};
use super::theme::{self, Weight};
use super::{icons, widgets};
use crate::input::ime::Composing;
use crate::input::km_bindings::{InputBind, KeyCode, Modifiers as KeyMods};
use egui::{Align2, Color32, Event, Key, Modifiers, Pos2, Rect, Sense, Vec2};

/// The "#+=" page: every ASCII symbol (`-` stays on the number row), for
/// passwords.
const SYMBOL_ROWS: [&str; 4] = ["1234567890-", "!@#$%^&*()+", "=[]{}\\|;:'\"", "<>,.?/_~`€£"];
const KEY_H: f32 = 60.0;
const GAP: f32 = 7.0;
/// Room over the keys for what is being composed and the characters it may
/// stand for; nothing is there on a keyboard that doesn't compose.
pub const STRIP: f32 = KEY_H + GAP;
/// Room round a word on a key, its shadow's included.
const WORD_PAD: f32 = 22.0;
/// How long a key is held before its accented letters show, seconds.
const HOLD: f64 = 0.4;
/// Shift pressed twice within this long locks capitals, seconds.
const DOUBLE_PRESS: f64 = 0.5;

/// What the Shift key was last set to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shift {
    #[default]
    Off,
    /// The next letter is a capital.
    Next,
    /// Every letter is, until it is pressed again.
    Locked,
}

/// What the keyboard remembers between presses.
#[derive(Debug, Default)]
pub struct Keyboard {
    pub shift: Shift,
    /// When the Shift key was last pressed.
    shift_at: f64,
    /// The left trigger holds Shift.
    pub shift_held: bool,
    /// The symbols page shows.
    pub symbols: bool,
    /// The English keyboard is switched to, where another one is set.
    pub english: bool,
    /// The set one is switched to, in a field that starts with the English
    /// one ([`latin_field`]).
    pub own_in_latin: bool,
    /// The field typed in.
    pub field: Option<egui::Id>,
    pub composing: Composing,
    /// Whether all of it was painted last, and in which language.
    pub painted: Option<(bool, &'static str)>,
    /// For the preview's pictures: keyboards that compose show on a system
    /// that can't.
    pub preview: bool,
    /// Show keyboard was pressed while a keyboard with letter keys is
    /// connected: this one shows anyway, until no text field is being typed
    /// in.
    pub anyway: bool,
    held: Option<Held>,
}

impl Keyboard {
    /// Another field is typed in, or none.
    pub fn enter(&mut self, field: Option<egui::Id>) {
        self.field = field;
        self.shift = Shift::Off;
        self.own_in_latin = false;
        self.composing = Composing::default();
        self.held = None;
    }

    /// Something else typed: the accents offered would take the place of a
    /// letter that may be gone.
    pub fn typed_elsewhere(&mut self) {
        self.held = None;
    }

    fn capitals(&self) -> bool {
        self.shift != Shift::Off || self.shift_held
    }

    fn press_shift(&mut self, now: f64) {
        self.shift = match self.shift {
            Shift::Off => Shift::Next,
            Shift::Next if now - self.shift_at <= DOUBLE_PRESS => Shift::Locked,
            Shift::Next | Shift::Locked => Shift::Off,
        };
        self.shift_at = now;
    }
}

/// A key held down, then its accented letters over it until one is picked.
#[derive(Clone, Copy, Debug)]
struct Held {
    key: char,
    rect: Rect,
    since: f64,
    open: bool,
}

/// Something pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Press {
    /// One of the language's letters.
    Letter(char),
    /// Typed as it is, whatever the language.
    Text(String),
    /// Takes the place of the letter just typed.
    Accent(char),
    Key(Key),
    /// One of the characters offered.
    Pick(usize),
    Page {
        next: bool,
    },
    /// To the English keyboard, or back.
    Switch,
    Copy,
    Paste,
    Close,
}

impl Press {
    /// What it does on a keyboard that doesn't compose, and whether it
    /// closes the keyboard.
    pub fn events(self) -> (Vec<Event>, bool) {
        match self {
            Press::Letter(c) => (vec![Event::Text(c.to_string())], false),
            Press::Text(text) => (vec![Event::Text(text)], false),
            Press::Accent(c) => (
                vec![key_event(Key::Backspace), Event::Text(c.to_string())],
                false,
            ),
            Press::Key(key) => (vec![key_event(key)], key == Key::Enter),
            Press::Close => (Vec::new(), true),
            Press::Pick(_) | Press::Page { .. } | Press::Switch | Press::Copy | Press::Paste => {
                (Vec::new(), false)
            }
        }
    }
}

/// Where the mark of [`latin_field`] is kept.
const LATIN: &str = "latin-field";

/// Marks a text field that wants plain letters and digits (an address, a
/// password): a keyboard that composes characters starts there as the
/// English one.
pub fn latin_field(field: &egui::Response) {
    if field.has_focus() {
        field
            .ctx
            .data_mut(|d| d.insert_temp(egui::Id::new(LATIN), field.id));
    }
}

/// Whether the field typed in is marked with [`latin_field`].
pub fn in_latin_field(ctx: &egui::Context) -> bool {
    let field = ctx.memory(egui::Memory::focused);
    field.is_some() && ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::new(LATIN))) == field
}

/// How a key looks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Char,
    /// Shift, arrows, delete: a darker key.
    Function,
    /// Enter: the accent.
    Action,
    /// A function key that is on (shift).
    On,
    /// One of the characters offered, and whether it is typed next.
    Choice {
        next: bool,
    },
}

impl Style {
    fn on(self) -> bool {
        matches!(self, Style::On | Style::Choice { next: true })
    }
}

/// The keys of one pass, and what is pressed on them.
struct Keys {
    /// The accented letters lie over the keys here.
    covered: Option<Rect>,
    presses: Vec<Press>,
}

impl Keys {
    /// One key; true on the frame its press begins (rather than release, so
    /// moving on to the next key before letting go never drops the letter).
    /// `label` may be an icon.
    fn key(&self, ui: &mut egui::Ui, label: &str, w: f32, style: Style, icon: bool) -> bool {
        self.key_at(ui, label, w, style, icon).1
    }

    fn key_at(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        w: f32,
        style: Style,
        icon: bool,
    ) -> (Rect, bool) {
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, KEY_H), Sense::click());
        // Raised keys: Enter is the accent, shift glows while it is on, and
        // function keys keep a quieter label.
        let kind = if style == Style::Action {
            widgets::Kind::Primary
        } else {
            widgets::Kind::Secondary
        };
        let (face, fg) = widgets::key_face_kind(ui, &resp, 12.0, style.on(), kind);
        let fg = if style == Style::Function {
            fg.lerp_to_gamma(theme::TEXT_2, 0.5)
        } else {
            fg
        };
        let p = ui.painter();
        let font = if icon {
            theme::icon(26.0)
        } else if matches!(style, Style::Choice { .. }) {
            choice_font()
        } else if label.chars().count() > 1 {
            theme::font(Weight::SemiBold, 19.0)
        } else {
            theme::font(Weight::Medium, 25.0)
        };
        p.text(face.center(), Align2::CENTER_CENTER, label, font, fg);
        let at = ui.input(|i| i.pointer.interact_pos());
        let covered = self
            .covered
            .is_some_and(|c| at.is_some_and(|at| c.contains(at)));
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        (rect, !covered && resp.contains_pointer() && pressed)
    }
}

/// Draws the keyboard `layout`, `own` being the one set: it has the switch
/// between the two, and its language's accents come first. Returns what was
/// pressed.
pub fn keyboard(
    ctx: &egui::Context,
    state: &mut Keyboard,
    layout: &Layout,
    own: &Layout,
) -> Vec<Press> {
    let before = (state.shift, state.symbols);
    let mut room = widgets::SHADOW_ROOM;
    if layout.method.is_none() {
        room.top += STRIP as i8;
    }
    let body = ctx.screen_rect() - room;
    widgets::slab(ctx, body, 24.0);
    let mut keys = Keys {
        covered: None,
        presses: Vec::new(),
    };
    accents_pressed(ctx, state, own, body, &mut keys);
    let frame = egui::Frame::new()
        .outer_margin(room)
        .inner_margin(egui::Margin::same(14));
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(GAP, GAP);
        // 11 keys plus a 1.4-wide function key on the widest row.
        let key_w = (ui.available_width() - GAP * 12.0) / 12.4;
        if let Some(method) = &layout.method {
            composing_strip(ui, &state.composing, method.hint, false, &mut keys);
        }
        key_rows(ui, state, layout, key_w, &mut keys);
        bottom_row(ui, state, layout, own, key_w, &mut keys);
        if let Some(held) = state.held.filter(|h| h.open) {
            draw_accents(ui, &accent_cells(&held, own, body));
        }
    });
    if (state.shift, state.symbols) != before || state.held.is_some_and(|h| h.open) {
        ctx.request_repaint();
    }
    keys.presses
}

/// The part of the panel the keyboard `layout` takes up, when that is less
/// than all of it.
pub fn solid(ctx: &egui::Context, layout: &Layout) -> Option<Rect> {
    let mut rect = ctx.screen_rect();
    rect.min.y += STRIP;
    layout.method.is_none().then_some(rect)
}

fn key_rows(ui: &mut egui::Ui, state: &mut Keyboard, layout: &Layout, key_w: f32, keys: &mut Keys) {
    let composes = layout.method.is_some();
    let rows = if state.symbols {
        &SYMBOL_ROWS
    } else {
        &layout.rows
    };
    let labels = layout.labels.as_ref().filter(|_| !state.symbols);
    let shifted = state.capitals() && !composes;
    for (i, row) in rows.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.add_space(i as f32 * key_w * 0.2);
            for (c, label) in row.chars().zip(labels.unwrap_or(rows)[i].chars()) {
                let (c, label) = if shifted {
                    (upper(c), upper(label))
                } else {
                    (c, label)
                };
                let (rect, pressed) =
                    keys.key_at(ui, &label.to_string(), key_w, Style::Char, false);
                if !pressed {
                    continue;
                }
                keys.presses.push(if state.symbols {
                    Press::Text(c.to_string())
                } else {
                    Press::Letter(c)
                });
                if state.shift == Shift::Next {
                    state.shift = Shift::Off;
                }
                state.held = (!composes).then(|| Held {
                    key: c,
                    rect,
                    since: ui.input(|i| i.time),
                    open: false,
                });
            }
            if i == 0 && keys.key(ui, icons::BACKSPACE, key_w * 1.4, Style::Function, true) {
                keys.presses.push(Press::Key(Key::Backspace));
            }
            if i == 1 {
                // The Asian keyboards have a key fewer here.
                let w = if row.chars().count() < 11 {
                    ui.available_width()
                } else {
                    key_w * 1.2
                };
                if keys.key(ui, icons::KEY_RETURN, w, Style::Action, true) {
                    keys.presses.push(Press::Key(Key::Enter));
                }
            }
        });
    }
}

fn bottom_row(
    ui: &mut egui::Ui,
    state: &mut Keyboard,
    layout: &Layout,
    own: &Layout,
    key_w: f32,
    keys: &mut Keys,
) {
    ui.horizontal(|ui| {
        // Capitals and addresses are typed on the English keyboard where
        // this one composes.
        let composing = layout.method.as_ref();
        let word_w = |label: &str| {
            let font = theme::font(Weight::SemiBold, 19.0);
            let text = ui
                .painter()
                .layout_no_wrap(label.to_string(), font, Color32::WHITE);
            (text.size().x + WORD_PAD).max(key_w * 1.1)
        };
        let (copy, paste) = (tr!("keyboard-copy"), tr!("keyboard-paste"));
        let done = tr!("common-done");
        let words = [copy, paste, done].map(word_w);
        let shift_style = if state.capitals() {
            Style::On
        } else {
            Style::Function
        };
        let shift = if state.shift == Shift::Locked {
            icons::ARROW_FAT_LINE_UP
        } else {
            icons::ARROW_FAT_UP
        };
        if composing.is_none() && keys.key(ui, shift, key_w * 1.3, shift_style, true) {
            state.press_shift(ui.input(|i| i.time));
        }
        let page = if state.symbols { layout.letters } else { "#+=" };
        if keys.key(ui, page, key_w * 1.2, Style::Function, false) {
            state.symbols = !state.symbols;
        }
        if let Some(back) = own.switch {
            let label = if layout.language == own.language {
                "EN"
            } else {
                back
            };
            if keys.key(ui, label, key_w, Style::Function, false) {
                keys.presses.push(Press::Switch);
            }
        }
        if keys.key(ui, icons::CARET_LEFT, key_w, Style::Function, true) {
            keys.presses.push(Press::Key(Key::ArrowLeft));
        }
        if keys.key(ui, icons::CARET_RIGHT, key_w, Style::Function, true) {
            keys.presses.push(Press::Key(Key::ArrowRight));
        }
        let convert = composing
            .and_then(|m| m.convert)
            .filter(|_| !state.composing.typed.is_empty());
        let label = convert.unwrap_or(tr!("keyboard-space"));
        // The space bar gets the room the keys after it leave.
        let mut after = words.iter().map(|w| w + GAP).sum::<f32>();
        if composing.is_none() {
            after += key_w + GAP;
        }
        let w = (ui.available_width() - after).max(key_w);
        if keys.key(ui, label, w, Style::Char, false) {
            keys.presses.push(if composing.is_some() {
                Press::Key(Key::Space)
            } else {
                Press::Text(" ".into())
            });
        }
        if composing.is_none() && keys.key(ui, ".com", key_w, Style::Function, false) {
            keys.presses.push(Press::Text(".com".into()));
        }
        let presses = [Press::Copy, Press::Paste, Press::Close];
        for ((label, w), press) in [copy, paste, done].into_iter().zip(words).zip(presses) {
            if keys.key(ui, label, w, Style::Function, false) {
                keys.presses.push(press);
            }
        }
    });
}

/// What is being composed, and the characters it may stand for, each a key,
/// `numbered` as a real keyboard's number keys pick them.
fn composing_strip(
    ui: &mut egui::Ui,
    composing: &Composing,
    hint: &str,
    numbered: bool,
    keys: &mut Keys,
) {
    /// What has been typed shows up to here, its end when it is longer.
    const TYPED: f32 = 230.0;
    const PAD: f32 = 14.0;
    let (strip, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), KEY_H), Sense::hover());
    let mut ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(strip)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let ui = &mut ui;
    let typed = composing.typed.as_str();
    let (label, colour) = if typed.is_empty() {
        (hint, theme::TEXT_3)
    } else {
        (typed, theme::TEXT)
    };
    let font = theme::font(Weight::Medium, 22.0);
    let text = ui.painter().layout_no_wrap(label.to_string(), font, colour);
    // Alone, what is typed has the whole strip.
    let most = if composing.choices.is_empty() {
        strip.width() - 2.0 * PAD
    } else {
        TYPED
    };
    let width = text.size().x.min(most);
    let well = Rect::from_min_size(strip.min, Vec2::new(width + 2.0 * PAD, KEY_H));
    let shown = if composing.choices.is_empty() {
        strip
    } else {
        well
    };
    ui.painter()
        .add(egui::Shape::Vec(super::depth::sunken_shapes(
            shown.shrink2(Vec2::new(0.0, 3.0)),
            12.0,
            widgets::WELL,
        )));
    let left = strip.left() + PAD + width - text.size().x;
    let clip = well.shrink2(Vec2::new(PAD, 0.0));
    ui.painter().with_clip_rect(clip).galley(
        Pos2::new(left, strip.center().y - text.size().y / 2.0),
        text,
        colour,
    );
    if composing.choices.is_empty() {
        return;
    }
    ui.add_space(well.width() + GAP);
    let turn = KEY_H * 0.8;
    let pages = composing.earlier || composing.more;
    let room = ui.available_width() - if pages { 2.0 * (turn + GAP) } else { 0.0 };
    let widths = choice_widths(ui, &composing.choices, room);
    for (i, (choice, w)) in composing.choices.iter().zip(widths).enumerate() {
        let style = Style::Choice {
            next: i == composing.chosen,
        };
        let label = shortened(ui, choice, w - CHOICE_PAD);
        let (rect, pressed) = keys.key_at(ui, &label, w, style, false);
        if pressed {
            keys.presses.push(Press::Pick(i));
        }
        if numbered {
            let corner = rect.left_top() + Vec2::new(9.0, 6.0);
            let font = theme::font(Weight::SemiBold, 12.0);
            let number = (i + 1).to_string();
            ui.painter()
                .text(corner, Align2::LEFT_TOP, number, font, theme::TEXT_2);
        }
    }
    if !pages {
        return;
    }
    ui.add_space((ui.available_width() - 2.0 * turn - GAP).max(0.0));
    for (icon, next, there) in [
        (icons::CARET_LEFT, false, composing.earlier),
        (icons::CARET_RIGHT, true, composing.more),
    ] {
        ui.add_enabled_ui(there, |ui| {
            if keys.key(ui, icon, turn, Style::Function, true) && there {
                keys.presses.push(Press::Page { next });
            }
        });
    }
}

/// Room round a choice's text, inside its key.
const CHOICE_PAD: f32 = 28.0;

fn choice_font() -> egui::FontId {
    theme::font(Weight::Medium, 23.0)
}

fn choice_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_string(), choice_font(), Color32::WHITE)
        .size()
        .x
}

/// How wide each choice's key is: as its text needs, the longest giving way
/// when together they need more than `room`.
fn choice_widths(ui: &egui::Ui, choices: &[String], room: f32) -> Vec<f32> {
    const LEAST: f32 = 56.0;
    let wanted: Vec<f32> = choices
        .iter()
        .map(|c| (choice_width(ui, c) + CHOICE_PAD).max(LEAST))
        .collect();
    let room = room - GAP * choices.len() as f32;
    let mut most = wanted.iter().copied().fold(LEAST, f32::max);
    while most > LEAST && wanted.iter().map(|w| w.min(most)).sum::<f32>() > room {
        most -= 4.0;
    }
    wanted.iter().map(|w| w.min(most.max(LEAST))).collect()
}

/// `text` with its end left out where it is wider than `width`.
fn shortened(ui: &egui::Ui, text: &str, width: f32) -> String {
    if choice_width(ui, text) <= width + 1.0 {
        return text.to_string();
    }
    let mut kept: String = text.to_string();
    while kept.pop().is_some() {
        let short = format!("{kept}…");
        if choice_width(ui, &short) <= width {
            return short;
        }
    }
    String::new()
}

/// The accented letters of a held key and where each is: in a row over it,
/// within the keyboard.
fn accent_cells(held: &Held, own: &Layout, body: Rect) -> Vec<(char, Rect)> {
    let forms = own.accents(held.key);
    let w = held.rect.width() + GAP;
    let width = w * forms.len() as f32;
    let (least, most) = (body.left() + GAP, body.right() - GAP - width);
    let left = (held.rect.center().x - width / 2.0).min(most).max(least);
    let top = held.rect.top() - GAP - KEY_H;
    let cell = |i: usize| Pos2::new(left + w * i as f32, top);
    let cells = forms.iter().enumerate();
    cells
        .map(|(i, &c)| (c, Rect::from_min_size(cell(i), Vec2::new(w, KEY_H))))
        .collect()
}

/// Follows a held key: its accented letters show once it has been held, and
/// one is picked by letting go over it or pressing it.
fn accents_pressed(
    ctx: &egui::Context,
    state: &mut Keyboard,
    own: &Layout,
    body: Rect,
    keys: &mut Keys,
) {
    let Some(mut held) = state.held else {
        return;
    };
    let (at, down, pressed, released, now) = ctx.input(|i| {
        (
            i.pointer.interact_pos(),
            i.pointer.primary_down(),
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.time,
        )
    });
    if !held.open {
        let on_it = at.is_some_and(|at| held.rect.contains(at));
        if !down || !on_it || own.accents(held.key).is_empty() {
            state.held = None;
        } else if now - held.since >= HOLD {
            held.open = true;
            state.held = Some(held);
        } else {
            let left = (HOLD - (now - held.since)).max(0.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
    }
    if !held.open {
        return;
    }
    let cells = accent_cells(&held, own, body);
    keys.covered = cells.iter().map(|c| c.1).reduce(Rect::union);
    let on = at.and_then(|at| cells.iter().find(|(_, r)| r.contains(at)));
    if let Some((c, _)) = on
        && (pressed || released)
    {
        keys.presses.push(Press::Accent(*c));
        state.held = None;
    } else if pressed {
        state.held = None;
        keys.covered = None;
    }
}

fn draw_accents(ui: &egui::Ui, cells: &[(char, Rect)]) {
    let Some(all) = cells.iter().map(|c| c.1).reduce(Rect::union) else {
        return;
    };
    let at = ui.input(|i| i.pointer.interact_pos());
    let p = ui.painter();
    let around = all.expand(4.0);
    p.add(
        egui::epaint::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(170),
        }
        .as_shape(around, egui::CornerRadius::same(14)),
    );
    p.rect(
        around,
        14.0,
        theme::SURFACE_3,
        (1.0, Color32::from_white_alpha(40)),
        egui::StrokeKind::Inside,
    );
    for (c, rect) in cells {
        let on = at.is_some_and(|at| rect.contains(at));
        if on {
            p.rect_filled(rect.shrink(3.0), 11.0, theme::ACCENT);
        }
        let colour = if on { Color32::WHITE } else { theme::TEXT };
        let font = theme::font(Weight::Medium, 25.0);
        p.text(rect.center(), Align2::CENTER_CENTER, c, font, colour);
    }
}

/// Switches a real keyboard to English and back where the one set composes
/// characters, as on a PC.
pub const SWITCH_KEY: InputBind = InputBind::Key {
    code: KeyCode::Space,
    mods: KeyMods {
        shift: false,
        ctrl: true,
        alt: false,
    },
};

/// What shows in the keyboard's place while a real one is connected.
pub struct Beside {
    pub presses: Vec<Press>,
    /// Show keyboard was pressed.
    pub show: bool,
    /// Where it is, the one part of the panel rays stop on.
    pub solid: Option<Rect>,
}

/// In the keyboard's place while a keyboard with letter keys is connected
/// (one can stay paired out of reach): Show keyboard, which brings it up,
/// and where the one set composes characters, the key that switches to
/// English and what is being composed.
pub fn beside_a_real_one(
    ctx: &egui::Context,
    state: &Keyboard,
    layout: &Layout,
    own: &Layout,
) -> Beside {
    const PAD: f32 = 14.0;
    const BUTTON: f32 = 56.0;
    const SWITCH: f32 = 200.0;
    let panel = ctx.screen_rect() - widgets::SHADOW_ROOM;
    let mut keys = Keys {
        covered: None,
        presses: Vec::new(),
    };
    let composes = own.method.is_some();
    let back = own.switch.unwrap_or_default();
    let shortcut = SWITCH_KEY.label(Default::default());
    let switch = if layout.method.is_some() { "EN" } else { back };
    let switch = format!("{switch}   {shortcut}");
    let mut show = false;
    let mut buttons = |ui: &mut egui::Ui, keys: &mut Keys| {
        ui.spacing_mut().item_spacing = Vec2::new(GAP, GAP);
        if composes && keys.key(ui, &switch, SWITCH, Style::Function, false) {
            keys.presses.push(Press::Switch);
        }
        let (icon, label) = (Some(icons::KEYBOARD), tr!("keyboard-show"));
        show = widgets::button_sized(ui, icon, label, widgets::Kind::Secondary, BUTTON).clicked();
    };
    let area = |id: &str| egui::Area::new(egui::Id::new(id.to_string()));
    let Some(method) = &layout.method else {
        // As high as with the row of suggestions over them, where there is
        // one to switch to.
        let pad = if composes { PAD } else { 0.0 };
        let top = panel.top() + pad + STRIP;
        let shown = area("show-keyboard")
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, top))
            .show(ctx, |ui| ui.horizontal(|ui| buttons(ui, &mut keys)));
        return Beside {
            presses: keys.presses,
            show,
            solid: Some(shown.response.rect),
        };
    };
    let mut body = panel;
    body.set_height(PAD + KEY_H + GAP + KEY_H + PAD);
    widgets::slab(ctx, body, 24.0);
    area("composed")
        .fixed_pos(body.min + Vec2::splat(PAD))
        .show(ctx, |ui| {
            ui.set_width(body.width() - 2.0 * PAD);
            ui.spacing_mut().item_spacing = Vec2::new(GAP, GAP);
            composing_strip(ui, &state.composing, method.hint, true, &mut keys);
            // Where they are without the row over them.
            let (icon, label) = (Some(icons::KEYBOARD), tr!("keyboard-show"));
            let button = widgets::button_width_sized(ui, icon, label, BUTTON);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - SWITCH - GAP - button) / 2.0);
                buttons(ui, &mut keys);
            });
        });
    Beside {
        presses: keys.presses,
        show,
        solid: Some(body),
    }
}

fn key_event(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Panel, Pointer};
    use fp_xr::Hand;
    use glam::{Mat4, Quat, Vec2, Vec3};

    fn find_label(shape: &egui::Shape, want: &str) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == want => Some(t.pos + t.galley.size() * 0.5),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find_label(s, want)),
            _ => None,
        }
    }

    struct Rig {
        kb: Panel,
        field: Panel,
        ptr: Pointer,
        hands: [Hand; 2],
        state: Keyboard,
        /// The keyboard set, and the one that shows.
        own: &'static Layout,
        shown: &'static Layout,
        presses: Vec<Press>,
        text: String,
        shapes: Vec<egui::epaint::ClippedShape>,
        time: f64,
    }

    impl Rig {
        fn new() -> Self {
            Rig::of("en")
        }

        fn of(language: &str) -> Self {
            let mut kb = Panel::new([1240, 560], Vec2::new(1.0, 0.45), 1.0);
            kb.pose = Mat4::from_translation(Vec3::new(0.0, -0.5, -1.0));
            kb.visible = true;
            let mut field = Panel::new([800, 200], Vec2::new(1.2, 0.3), 1.0);
            field.pose = Mat4::from_translation(Vec3::new(0.0, 0.2, -1.5));
            field.visible = true;
            let mut hands = [Hand::default(), Hand::default()];
            hands[1].active = true;
            let mut rig = Self {
                kb,
                field,
                ptr: Pointer::default(),
                hands,
                state: Keyboard::default(),
                own: Layout::named(language),
                shown: Layout::named(language),
                presses: Vec::new(),
                text: String::new(),
                shapes: Vec::new(),
                time: 0.0,
            };
            // Warm up layout and focus the text field.
            rig.step();
            rig.step();
            rig
        }

        fn aim_at(&mut self, label: &str) {
            let pt = self
                .shapes
                .iter()
                .find_map(|c| find_label(&c.shape, label))
                .unwrap_or_else(|| panic!("missing key {label:?}"));
            let dir = self.kb.world_point(pt).normalize();
            self.hands[1].aim = Some((Vec3::ZERO, Quat::from_rotation_arc(Vec3::NEG_Z, dir)));
        }

        fn step(&mut self) {
            self.ptr
                .route(&mut [&mut self.kb, &mut self.field], &self.hands, 0.011);
            self.time += 0.011;
            let kb_in = self.kb.input(self.time);
            let state = &mut self.state;
            let mut presses = Vec::new();
            let out = self.kb.ctx.run(kb_in, |ctx| {
                presses = keyboard(ctx, state, self.shown, self.own);
            });
            self.shapes = out.shapes;
            // Same order as App::paint_panels: what is pressed reaches the
            // focused panel before it paints this frame.
            if self.shown.method.is_none() {
                for e in presses.iter().cloned().flat_map(|p| p.events().0) {
                    self.field.push(e);
                }
            }
            self.presses.extend(presses);
            let field_in = self.field.input(self.time);
            let text = &mut self.text;
            let _ = self.field.ctx.run(field_in, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(text));
                    if !r.has_focus() {
                        r.request_focus();
                    }
                });
            });
        }
    }

    #[test]
    fn fast_single_hand_sweeps_type_every_letter_immediately() {
        let mut r = Rig::new();

        // Press 'f': appears in the text box on the press frame, before the
        // trigger is let go.
        r.aim_at("f");
        r.hands[1].trigger = 1.0;
        r.step();
        assert_eq!(r.text, "f");

        // Whip across the keyboard to 'a' while the trigger is still bottomed
        // out (far past the click distance, turning the hold into a drag), then
        // feather the trigger halfway up and press 'a'.
        r.aim_at("a");
        r.step();
        assert_eq!(r.text, "f", "holding a key while sweeping does not repeat");
        r.hands[1].trigger = 0.4;
        r.step();
        r.hands[1].trigger = 0.65;
        r.step();
        assert_eq!(r.text, "fa");

        // Sweep completely off the keyboard before releasing, then whip to 's'
        // and 't' back-to-back.
        r.hands[1].aim = Some((Vec3::ZERO, Quat::IDENTITY));
        r.step();
        r.hands[1].trigger = 0.0;
        r.step();
        r.aim_at("s");
        r.hands[1].trigger = 0.9;
        r.step();
        assert_eq!(r.text, "fas");
        r.aim_at("t");
        r.step();
        r.hands[1].trigger = 0.42;
        r.step();
        r.hands[1].trigger = 0.8;
        r.step();
        assert_eq!(r.text, "fast");
    }

    /// Every keyboard has the Copy and Paste keys, whole and apart from their
    /// neighbours.
    #[test]
    fn copy_and_paste_are_on_every_keyboard() {
        for layout in &crate::ui::keyboard_layouts::LAYOUTS {
            let mut r = Rig::of(layout.language);
            for shown in [layout, &crate::ui::keyboard_layouts::ENGLISH] {
                r.shown = Layout::named(shown.language);
                r.step();
                for (label, press) in [("Copy", Press::Copy), ("Paste", Press::Paste)] {
                    r.presses.clear();
                    r.aim_at(label);
                    r.hands[1].trigger = 1.0;
                    r.step();
                    assert_eq!(r.presses, [press], "{}", layout.language);
                    r.hands[1].trigger = 0.0;
                    r.step();
                }
                r.aim_at("Done");
                r.hands[1].trigger = 1.0;
                r.step();
                assert_eq!(r.presses.last(), Some(&Press::Close));
                r.hands[1].trigger = 0.0;
                r.step();
            }
        }
    }

    /// Points the hand at a place in the text field, `x` points along.
    fn aim_in_field(r: &mut Rig, x: f32) {
        let dir = r.field.world_point(egui::pos2(x, 18.0)).normalize();
        r.hands[1].aim = Some((Vec3::ZERO, Quat::from_rotation_arc(Vec3::NEG_Z, dir)));
    }

    #[test]
    fn a_click_in_the_text_puts_the_cursor_there() {
        let mut r = Rig::new();
        r.text = "hello world".into();
        r.step();
        aim_in_field(&mut r, 45.0);
        r.step();
        // The pull tips the controller as it goes.
        for tip in 0..12 {
            r.hands[1].trigger = 1.0;
            aim_in_field(&mut r, 45.0 + tip as f32);
            r.step();
        }
        r.hands[1].trigger = 0.0;
        r.step();
        r.aim_at("x");
        r.hands[1].trigger = 1.0;
        r.step();
        assert_eq!(r.text, "hellxo world");
    }

    #[test]
    fn rapid_double_clicks_and_modifiers_work_on_press() {
        let mut r = Rig::new();

        // Shift held across multiple frames toggles once, capitalises the next
        // letter on press, and drops back to lowercase.
        r.aim_at(icons::ARROW_FAT_UP);
        r.hands[1].trigger = 1.0;
        r.step();
        r.step();
        r.hands[1].trigger = 0.0;
        r.step();
        assert_eq!(r.state.shift, Shift::Next);

        r.aim_at("A");
        r.hands[1].trigger = 0.85;
        r.step();
        assert_eq!(r.text, "A");
        assert_eq!(r.state.shift, Shift::Off);
        r.hands[1].trigger = 0.0;
        r.step();

        // Rapid double-pull on the same key without fully lifting the finger.
        r.aim_at("l");
        r.hands[1].trigger = 0.85;
        r.step();
        r.hands[1].trigger = 0.4;
        r.step();
        r.hands[1].trigger = 0.7;
        r.step();
        r.hands[1].trigger = 0.0;
        r.step();
        assert_eq!(r.text, "All");

        // Symbols page toggle and symbol key on press.
        r.aim_at("#+=");
        r.hands[1].trigger = 0.9;
        r.step();
        r.hands[1].trigger = 0.0;
        r.step();
        assert!(r.state.symbols);
        r.aim_at("!");
        r.hands[1].trigger = 0.9;
        r.step();
        assert_eq!(r.text, "All!");
    }

    impl Rig {
        fn press(&mut self, label: &str) {
            self.aim_at(label);
            self.hands[1].trigger = 1.0;
            self.step();
        }

        fn release(&mut self) {
            self.hands[1].trigger = 0.0;
            self.step();
        }

        /// Holds still for `secs`.
        fn wait(&mut self, secs: f64) {
            let until = self.time + secs;
            while self.time < until {
                self.step();
            }
        }

        fn shows(&self, label: &str) -> bool {
            self.shapes
                .iter()
                .any(|c| find_label(&c.shape, label).is_some())
        }
    }

    #[test]
    fn shift_pressed_twice_locks_capitals_until_pressed_again() {
        let mut r = Rig::new();
        r.press(icons::ARROW_FAT_UP);
        r.release();
        r.press(icons::ARROW_FAT_UP);
        r.release();
        assert_eq!(r.state.shift, Shift::Locked);
        for letter in ["N", "A", "S"] {
            r.press(letter);
            r.release();
        }
        r.press(icons::ARROW_FAT_LINE_UP);
        r.release();
        r.press("x");
        r.release();
        assert_eq!(r.text, "NASx");

        // Not twice at once: the second takes the first back.
        r.press(icons::ARROW_FAT_UP);
        r.release();
        r.wait(DOUBLE_PRESS);
        r.press(icons::ARROW_FAT_UP);
        r.release();
        assert_eq!(r.state.shift, Shift::Off);
    }

    #[test]
    fn a_held_shift_makes_capitals_until_let_go() {
        let mut r = Rig::new();
        r.state.shift_held = true;
        r.step();
        for letter in ["T", "V"] {
            r.press(letter);
            r.release();
        }
        r.state.shift_held = false;
        r.step();
        r.press("s");
        assert_eq!(r.text, "TVs");
    }

    #[test]
    fn letting_go_over_an_accent_puts_it_in_the_letters_place() {
        let mut r = Rig::new();
        r.press("e");
        assert_eq!(r.text, "e");
        r.wait(HOLD * 0.5);
        assert!(!r.shows("é"), "a quick press offers none");
        r.wait(HOLD);
        assert!(r.shows("é"));
        r.aim_at("é");
        r.step();
        assert_eq!(r.text, "e", "only letting go picks it");
        r.release();
        assert_eq!(r.text, "é");
        assert!(!r.shows("ê"));
    }

    #[test]
    fn accents_stay_up_to_be_pressed_and_another_key_closes_them() {
        let mut r = Rig::new();
        r.press(icons::ARROW_FAT_UP);
        r.release();
        r.press("O");
        r.wait(HOLD * 1.5);
        r.release();
        assert!(r.shows("Ø"));
        r.press("Ø");
        r.release();
        assert_eq!(r.text, "Ø");
        // The keys under them are not pressed, the others are.
        r.press("a");
        r.wait(HOLD * 1.5);
        r.release();
        assert!(r.shows("å"));
        r.press("x");
        r.release();
        assert_eq!(r.text, "Øax");
        assert!(!r.shows("å"));
    }

    #[test]
    fn moving_off_a_key_offers_no_accents() {
        let mut r = Rig::new();
        r.press("e");
        r.aim_at("t");
        r.wait(HOLD * 2.0);
        assert!(!r.shows("é") && !r.shows("ť"));
        assert_eq!(r.text, "e");
    }

    #[test]
    fn only_a_keyboard_unlike_the_english_one_has_the_switch() {
        for (language, label) in [("de", "EN"), ("fr", "EN"), ("ja", "EN")] {
            let mut r = Rig::of(language);
            assert!(r.shows(label), "{language}");
            r.press(label);
            assert_eq!(r.presses, [Press::Switch]);
        }
        for language in ["en", "es", "pl"] {
            assert!(!Rig::of(language).shows("EN"), "{language}");
        }
        let mut r = Rig::of("de");
        r.shown = Layout::named("en");
        r.step();
        assert!(r.shows("DE") && !r.shows("ü"));
    }

    #[test]
    fn a_composing_keyboard_offers_its_choices() {
        let mut r = Rig::of("zh-TW");
        r.state.composing = Composing {
            typed: "ㄋㄧˇ".into(),
            choices: vec!["你".into(), "妳".into()],
            chosen: 0,
            earlier: false,
            more: true,
        };
        r.step();
        // Its keys are those of the US keyboard, whatever they say.
        r.press("ㄇ");
        r.release();
        r.press("妳");
        r.release();
        r.press(tr!("keyboard-space"));
        assert_eq!(
            r.presses,
            [Press::Letter('a'), Press::Pick(1), Press::Key(Key::Space)]
        );
    }

    #[test]
    fn symbols_are_typed_as_they_are_in_any_language() {
        let mut r = Rig::of("ja");
        r.press("#+=");
        r.release();
        assert!(r.shows("かな"));
        r.press("%");
        assert_eq!(r.presses, [Press::Text("%".into())]);
    }
}
