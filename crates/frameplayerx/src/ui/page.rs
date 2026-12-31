//! What every browsing page is made of: headers, search fields, sort bars,
//! picture cards in grids and rows, banners and empty states.

use super::icons;
use super::theme::{self, Weight};
use super::thumbs::{Thumbs, paint_cover_rounded, paint_cover_tinted};
use super::widgets::{self, ListArea, Tip};
use crate::services::card_clip::SceneRef;
use egui::{Align, Align2, Color32, Layout, RichText, Sense, Vec2};
use fp_core::letters::LETTERS;

/// Picture of a landscape card.
pub const LANDSCAPE: Vec2 = Vec2::new(256.0, 144.0);
/// Picture of a poster card.
pub const PORTRAIT: Vec2 = Vec2::new(168.0, 252.0);
/// Space under a card's picture for its title and facts.
pub const CARD_TEXT: f32 = 56.0;
/// Between cards.
pub const GAP: f32 = 20.0;
/// Room a pointed-at card grows into (its lift, ring and shadow), kept
/// inside scrolling areas so it isn't cut off at their edges.
const LIFT_ROOM: i8 = 16;

/// A page that scrolls down, reaching [`LIFT_ROOM`] past `ui`'s sides with
/// the same room inside: what is on it stays in line, and a card lifted at
/// its edge shows whole. Pages take turns in the same place, so each keeps
/// how far down it is by `place`, naming it: going back to one, or to its
/// tab, finds it there, and one opened anew starts at its top.
pub fn scroll<R>(
    ui: &mut egui::Ui,
    place: impl std::hash::Hash,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    scroll_from(ui, place, None, add)
}

/// [`scroll`], from `offset` down when there is one: a list sorted or
/// filtered anew starts at its top, one skipped through at a letter.
pub fn scroll_from<R>(
    ui: &mut egui::Ui,
    place: impl std::hash::Hash,
    offset: Option<f32>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .outer_margin(egui::Margin {
            left: -LIFT_ROOM,
            right: -LIFT_ROOM,
            ..Default::default()
        })
        .show(ui, |ui| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt(place)
                .auto_shrink(false);
            if let Some(offset) = offset {
                area = area.vertical_scroll_offset(offset);
            }
            area.show_list(ui, |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(LIFT_ROOM, 0))
                    .show(ui, add)
                    .inner
            })
            .inner
        })
        .inner
}

/// A page title with a back arrow and a line under it, actions on the
/// right; true when the arrow was clicked.
pub fn header(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: Option<&str>,
    actions: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut back = false;
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        back = widgets::icon_button(ui, icons::ARROW_LEFT, 48.0, false)
            .tip(tr!("common-back"))
            .clicked();
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(
                RichText::new(title)
                    .font(theme::font(Weight::Bold, 26.0))
                    .color(theme::TEXT),
            );
            if let Some(s) = subtitle.filter(|s| !s.is_empty()) {
                ui.label(
                    RichText::new(s)
                        .font(theme::font(Weight::Regular, 15.0))
                        .color(theme::TEXT_3),
                );
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
        });
    });
    ui.add_space(8.0);
    back
}

/// What was pressed on a [`trail_header`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    /// The back arrow: one place back.
    Back,
    /// The place at this index of the trail.
    To(usize),
}

/// A crumb's height, and how wide its name gets before it is cut short.
const CRUMB_HEIGHT: f32 = 40.0;
const CRUMB_MAX: f32 = 240.0;
const CRUMB_PAD: f32 = 16.0;
/// How wide where you are gets when deciding which places fit.
const HERE_MAX: f32 = 360.0;

/// A page header whose title is the way there, `trail`: the places before
/// the last are keys back to them, the last (where you are) in bold, with
/// a back arrow before them, `subtitle` under them and actions on the
/// right. When they don't all fit, places after the second give way, from
/// the first of them, to "…".
pub fn trail_header(
    ui: &mut egui::Ui,
    trail: &[String],
    subtitle: Option<&str>,
    actions: impl FnOnce(&mut egui::Ui),
) -> Option<Go> {
    let mut go = None;
    let subtitle = subtitle.filter(|s| !s.is_empty());
    let sub_font = theme::font(Weight::Regular, 15.0);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if widgets::icon_button(ui, icons::ARROW_LEFT, 48.0, false)
            .tip(tr!("common-back"))
            .clicked()
        {
            go = Some(Go::Back);
        }
        // The actions first, from the right, so the trail knows its room.
        let sub_height = subtitle.map_or(0.0, |_| ui.fonts(|f| f.row_height(&sub_font)));
        let height = (CRUMB_HEIGHT + sub_height).max(48.0);
        let rest =
            egui::Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), height));
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rest)
                .layout(Layout::right_to_left(Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 8.0;
        actions(&mut right);
        let room = (rest.width() - right.min_rect().width() - 24.0).max(120.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                if let Some(i) = trail_row(ui, trail, room) {
                    go = Some(Go::To(i));
                }
            });
            if let Some(s) = subtitle {
                widgets::title_line(ui, s, sub_font, theme::TEXT_3, room);
            }
        });
    });
    ui.add_space(8.0);
    go
}

/// The places of `trail` that fit in `room`, with carets between them; the
/// place pressed.
fn trail_row(ui: &mut egui::Ui, trail: &[String], room: f32) -> Option<usize> {
    ui.spacing_mut().item_spacing.x = 8.0;
    let crumb_font = theme::font(Weight::SemiBold, 16.0);
    let here_font = theme::font(Weight::Bold, 24.0);
    let caret = |ui: &mut egui::Ui| {
        ui.label(
            RichText::new(icons::CARET_RIGHT)
                .font(theme::icon(16.0))
                .color(theme::TEXT_3),
        )
    };
    let width = |text: &str, font: egui::FontId| {
        ui.painter()
            .layout_no_wrap(text.to_string(), font, Color32::WHITE)
            .size()
            .x
    };
    let gap = width(icons::CARET_RIGHT, theme::icon(16.0)) + 2.0 * ui.spacing().item_spacing.x;
    let dots = width("…", crumb_font.clone());
    let last = trail.len().saturating_sub(1);
    let widths: Vec<f32> = trail
        .iter()
        .enumerate()
        .map(|(i, name)| {
            if i == last {
                width(name, here_font.clone()).min(HERE_MAX)
            } else {
                width(name, crumb_font.clone()).min(CRUMB_MAX) + 2.0 * CRUMB_PAD
            }
        })
        .collect();
    let start = ui.cursor().min.x;
    let mut pressed = None;
    for (n, place) in fitting(&widths, gap, dots, room).into_iter().enumerate() {
        if n > 0 {
            caret(ui);
        }
        match place {
            None => {
                ui.label(
                    RichText::new("…")
                        .font(crumb_font.clone())
                        .color(theme::TEXT_3),
                );
            }
            Some(i) if i == last => {
                let left = room - (ui.cursor().min.x - start);
                widgets::title_line(
                    ui,
                    &trail[i],
                    here_font.clone(),
                    theme::TEXT,
                    left.max(60.0),
                );
            }
            Some(i) => {
                if crumb(ui, &trail[i], &crumb_font).clicked() {
                    pressed = Some(i);
                }
            }
        }
    }
    pressed
}

/// Which places of a trail `widths` wide show in `room`, with `gap` between
/// two and `dots` for "…" (a `None`): the first two and the last always,
/// the others from the end while they fit.
fn fitting(widths: &[f32], gap: f32, dots: f32, room: f32) -> Vec<Option<usize>> {
    let n = widths.len();
    if n <= 3 {
        return (0..n).map(Some).collect();
    }
    let mut used = widths[0] + widths[1] + widths[n - 1] + 2.0 * gap;
    let mut tail = vec![n - 1];
    for i in (2..n - 1).rev() {
        // Room for "…" as well, unless this is the last that could give way.
        let more = if i > 2 { dots + gap } else { 0.0 };
        if used + widths[i] + gap + more > room {
            break;
        }
        used += widths[i] + gap;
        tail.push(i);
    }
    tail.reverse();
    let mut shown = vec![Some(0), Some(1)];
    if tail[0] > 2 {
        shown.push(None);
    }
    shown.extend(tail.into_iter().map(Some));
    shown
}

/// A place on a trail to go back to: a raised key with its name, cut short
/// (and then whole in a tip) past [`CRUMB_MAX`].
fn crumb(ui: &mut egui::Ui, name: &str, font: &egui::FontId) -> egui::Response {
    let g = widgets::one_line(
        ui.painter(),
        name.to_string(),
        font.clone(),
        theme::TEXT_2,
        CRUMB_MAX,
    );
    let cut = g.elided;
    let size = Vec2::new(g.size().x + 2.0 * CRUMB_PAD, CRUMB_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let (face, fg) = widgets::key_face_kind(
            ui,
            &resp,
            CRUMB_HEIGHT * 0.25,
            false,
            widgets::Kind::Secondary,
        );
        ui.painter()
            .galley_with_override_text_color(face.center() - g.size() / 2.0, g, fg);
    }
    if cut { resp.tip(name) } else { resp }
}

/// The search field: a sunken box with a magnifying glass; true when the
/// text changed.
pub fn search_field(ui: &mut egui::Ui, text: &mut String, hint: &str, width: f32) -> bool {
    let mut changed = false;
    // Exactly its own room, left to right inside, so among right-aligned
    // actions it sits beside them rather than at the far left.
    let glass = ui.painter().layout_no_wrap(
        icons::MAGNIFYING_GLASS.into(),
        theme::icon(20.0),
        theme::TEXT_2,
    );
    let gap = ui.spacing().item_spacing.x;
    let clear = if text.is_empty() { 0.0 } else { gap + 30.0 };
    let size = Vec2::new(28.0 + glass.size().x + gap + width + clear, 44.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        let slot = ui.painter().add(egui::Shape::Noop);
        let field = egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(14, 0))
            .show(ui, |ui| {
                ui.set_height(44.0);
                ui.label(
                    RichText::new(icons::MAGNIFYING_GLASS)
                        .font(theme::icon(20.0))
                        .color(theme::TEXT_2),
                );
                let r = ui.add(
                    egui::TextEdit::singleline(text)
                        .hint_text(hint)
                        .frame(false)
                        .font(theme::font(Weight::Regular, 17.0))
                        .desired_width(width),
                );
                changed |= r.changed();
                if !text.is_empty()
                    && widgets::icon_button(ui, icons::X, 30.0, false)
                        .tip(tr!("common-clear"))
                        .clicked()
                {
                    text.clear();
                    changed = true;
                }
            });
        let r = field.response.rect;
        ui.painter().set(
            slot,
            egui::Shape::Vec(super::depth::sunken_shapes(r, 12.0, widgets::WELL)),
        );
    });
    changed
}

/// The orders a list offers as ghost buttons, the chosen one underlined;
/// true when it changed. Lay it out in a horizontal ui.
pub fn sort_bar<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    items: &[(T, &str)],
    selected: &mut T,
) -> bool {
    let mut changed = false;
    ui.spacing_mut().item_spacing.x = 2.0;
    ui.label(
        RichText::new(icons::SORT_ASCENDING)
            .font(theme::icon(20.0))
            .color(theme::TEXT_3),
    );
    ui.add_space(4.0);
    for (s, label) in items {
        let r = widgets::button_sized(ui, None, label, widgets::Kind::Ghost, 38.0);
        if *selected == *s {
            let bar = egui::Rect::from_center_size(
                egui::pos2(r.rect.center().x, r.rect.bottom() - 2.0),
                Vec2::new(r.rect.width() - 28.0, 2.5),
            );
            ui.painter()
                .rect_filled(bar, egui::CornerRadius::same(1), theme::ACCENT);
        }
        if r.clicked() && *selected != *s {
            *selected = *s;
            changed = true;
        }
    }
    changed
}

/// Which way a list is sorted: a caret that flips it, its tip saying the
/// way it goes (`tips`: largest first, smallest first); true when flipped.
pub fn direction(ui: &mut egui::Ui, descending: &mut bool, tips: [&str; 2]) -> bool {
    let (icon, tip) = if *descending {
        (icons::CARET_DOWN, tips[0])
    } else {
        (icons::CARET_UP, tips[1])
    };
    let flipped = widgets::icon_button(ui, icon, 38.0, false)
        .tip(tip)
        .clicked();
    if flipped {
        *descending = !*descending;
    }
    flipped
}

/// Shuffle again, beside a shuffled list's sorts: true for a new order.
pub fn shuffle_again(ui: &mut egui::Ui) -> bool {
    ui.add_space(8.0);
    widgets::button_sized(
        ui,
        Some(icons::SHUFFLE),
        tr!("sort-shuffle-again"),
        widgets::Kind::Secondary,
        36.0,
    )
    .clicked()
}

/// A list sorted by title offers its letters when it is longer than this,
/// which a few flicks go through.
const LETTERS_FROM: usize = 60;

/// The setting `show` for the A–Z button of a list of `total` items: none for
/// one not sorted by title or too short to need its letters.
pub fn letters_for(by_title: bool, total: usize, show: &mut bool) -> Option<&mut bool> {
    (by_title && total > LETTERS_FROM).then_some(show)
}

/// The button that shows and hides a list's [`letters`], `gap` before what
/// the row's right end has already; whether they show. In a row too full for
/// it, at a large interface size, they always do.
fn letters_button(ui: &mut egui::Ui, show: &mut bool, gap: f32) -> bool {
    let label = "A–Z";
    if ui.available_width() < widgets::chip_width(ui, label) + gap {
        return true;
    }
    if widgets::chip(ui, label, *show)
        .tip(tr!("letters-tip"))
        .clicked()
    {
        *show = !*show;
    }
    ui.add_space(gap);
    *show
}

/// The letters a list can skip to, across the page; the one pressed.
pub fn letters(ui: &mut egui::Ui) -> Option<char> {
    let width = ui.available_width() / LETTERS.len() as f32;
    let mut pressed = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for letter in LETTERS {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::click());
            let t = ui
                .ctx()
                .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
            let painter = ui.painter();
            painter.rect_filled(
                rect.shrink2(Vec2::new(1.0, 0.0)),
                egui::CornerRadius::same(10),
                Color32::from_white_alpha((t * 24.0) as u8),
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                letter,
                theme::font(Weight::SemiBold, 17.0),
                theme::TEXT_2.lerp_to_gamma(Color32::WHITE, t),
            );
            if resp.clicked() {
                pressed = Some(letter);
            }
        }
    });
    pressed
}

/// Height of the browse panel's navigation, over the page.
pub const NAV_HEIGHT: f32 = 76.0;
/// Width of the filters drawer.
pub const FILTERS_WIDTH: f32 = 470.0;
/// What a drawer's width takes beyond what it shows: its sides and the
/// scroll bar's room.
pub const DRAWER_MARGIN: f32 = 64.0;
/// Corners of the browse panel's body (see [`widgets::panel_slab`]).
const PANEL_RADIUS: u8 = 28;

/// The Filters button, lit and counting the filters that are `on`, which its
/// tip lists.
pub fn filters_button(ui: &mut egui::Ui, on: &[String]) -> egui::Response {
    let icon = Some(icons::SLIDERS_HORIZONTAL);
    if on.is_empty() {
        return widgets::chip_icon(ui, icon, tr!("filters"), false);
    }
    let label = format!("{}  {}", tr!("filters"), on.len());
    widgets::chip_icon(ui, icon, &label, true).tip(&on.join("\n"))
}

/// What a press on the filters that are on asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterEdit {
    /// Take the filter at this place off.
    Remove(usize),
    Clear,
}

/// A line of the filters that are on, and the gap between two chips of them.
const ON_LINE: f32 = 40.0;
const ON_GAP: f32 = 8.0;

/// How the filters that are on wrap: the places in `widths` each line holds,
/// `room` wide.
fn on_lines(widths: &[f32], room: f32) -> Vec<std::ops::Range<usize>> {
    let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
    let mut x = 0.0;
    for (i, w) in widths.iter().enumerate() {
        match lines.last_mut() {
            Some(line) if x + ON_GAP + w <= room => {
                line.end = i + 1;
                x += ON_GAP + w;
            }
            _ => {
                lines.push(i..i + 1);
                x = *w;
            }
        }
    }
    lines
}

/// The height of that many lines; with no filter on, a line says where they
/// will be.
fn on_height(lines: usize) -> f32 {
    let lines = lines.max(1) as f32;
    lines * ON_LINE + (lines - 1.0) * ON_GAP
}

/// The filters that are on go from `height` to the `needed` one in a list
/// scrolled to `offset`: their height and the offset that leave what is under
/// them where it is. Near the top there may be too little to scroll back, and
/// they keep some of their height until there is.
fn hold_still(height: f32, needed: f32, offset: f32) -> (f32, f32) {
    let less = (height - needed).min(offset);
    (height - less, offset - less)
}

/// The filters that are on as chips, each cut to `room`.
struct OnChips {
    labels: Vec<String>,
    lines: Vec<std::ops::Range<usize>>,
}

impl OnChips {
    fn new(ui: &egui::Ui, on: &[String], room: f32) -> Self {
        let chip = |name: &str| format!("{name}  {}", icons::X);
        let labels: Vec<String> = on
            .iter()
            .map(|name| {
                let (mut kept, mut label) = (name.clone(), chip(name));
                while widgets::chip_width(ui, &label) > room && kept.pop().is_some() {
                    label = chip(&format!("{kept}…"));
                }
                label
            })
            .collect();
        let widths: Vec<f32> = labels.iter().map(|l| widgets::chip_width(ui, l)).collect();
        let lines = on_lines(&widths, room);
        Self { labels, lines }
    }

    fn height(&self) -> f32 {
        on_height(self.lines.len())
    }

    /// Draws them at the top of a space `height` tall; the place of the one
    /// pressed.
    fn show(&self, ui: &mut egui::Ui, height: f32) -> Option<usize> {
        let size = Vec2::new(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let line = egui::Rect::from_min_size(rect.min, Vec2::new(size.x, ON_LINE));
        if self.lines.is_empty() {
            ui.painter().text(
                line.left_center(),
                Align2::LEFT_CENTER,
                tr!("filters-none-on"),
                theme::font(Weight::Medium, 16.0),
                theme::TEXT_3,
            );
        }
        let mut pressed = None;
        for (n, places) in self.lines.iter().enumerate() {
            let down = Vec2::new(0.0, n as f32 * (ON_LINE + ON_GAP));
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("filters-on", n))
                    .max_rect(line.translate(down))
                    .layout(Layout::left_to_right(Align::Min)),
            );
            ui.spacing_mut().item_spacing.x = ON_GAP;
            for i in places.clone() {
                if widgets::chip(&mut ui, &self.labels[i], true).clicked() {
                    pressed = Some(i);
                }
            }
        }
        pressed
    }
}

/// The height the filters that are on had in the drawer's last pass.
#[derive(Clone, Copy)]
struct OnHeight {
    pass: u64,
    height: f32,
}

/// The filters drawer ([`drawer`]), which opens at its top: `count` says how
/// many the filters keep, `on` are the filters that are on, listed first (a
/// press takes one off), and `add` draws the sections ([`filter_section`])
/// under them and returns the filters on after it. A choice pressed there
/// stays under the pointer when that list grows or shrinks.
pub fn filter_drawer(
    ui: &egui::Ui,
    open: &mut bool,
    count: &str,
    on: &[String],
    add: impl FnOnce(&mut egui::Ui) -> Vec<String>,
) -> Option<FilterEdit> {
    let ctx = ui.ctx();
    let key = egui::Id::new("filters-on");
    let pass = ctx.cumulative_pass_nr();
    let last = ctx
        .data(|d| d.get_temp::<OnHeight>(key))
        .filter(|l| l.pass + 1 == pass);
    let room = FILTERS_WIDTH - DRAWER_MARGIN;
    let chips = OnChips::new(ui, on, room);
    let height = last.map_or(0.0, |l| l.height).max(chips.height());
    let (mut clear, mut remove) = (false, None);
    let mut out = drawer(
        ui,
        "filters",
        FILTERS_WIDTH,
        open,
        tr!("filters"),
        |ui| {
            if widgets::button_sized(
                ui,
                None,
                tr!("filters-clear-all"),
                widgets::Kind::Ghost,
                40.0,
            )
            .clicked()
            {
                clear = true;
            }
        },
        last.is_none(),
        |ui| {
            // Few sections still scroll past every line but the first, or
            // they couldn't be held still.
            ui.set_min_height(ui.available_height() + height - ON_LINE);
            ui.add_space(4.0);
            remove = chips.show(ui, height);
            add(ui)
        },
        count,
    );
    let edit = if clear {
        Some(FilterEdit::Clear)
    } else {
        remove.map(FilterEdit::Remove)
    };
    // Taking one off there, the chips stay under the pointer instead.
    let height = if edit.is_some() {
        0.0
    } else {
        let needed = OnChips::new(ui, &out.inner, room).height();
        let (height, offset) = hold_still(height, needed, out.state.offset.y);
        if offset != out.state.offset.y {
            out.state.offset.y = offset;
            out.state.store(ctx, out.id);
            ctx.request_repaint();
        }
        height
    };
    ctx.data_mut(|d| d.insert_temp(key, OnHeight { pass, height }));
    edit
}

/// A drawer `width` wide over the right of the browse panel, with the page
/// dimmed beside it; a press there, ✕ or Done closes it. Its `title` has
/// `actions` beside ✕, `add` draws what scrolls under it (from its top when
/// `top`), and `note` sits beside Done at its foot.
#[allow(clippy::too_many_arguments)]
pub fn drawer<R>(
    ui: &egui::Ui,
    id: &str,
    width: f32,
    open: &mut bool,
    title: &str,
    actions: impl FnOnce(&mut egui::Ui),
    top: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
    note: &str,
) -> egui::scroll_area::ScrollAreaOutput<R> {
    let ctx = ui.ctx().clone();
    let body = ctx.screen_rect() - widgets::SHADOW_ROOM;
    let page = egui::Rect::from_min_max(egui::pos2(body.left(), body.top() + NAV_HEIGHT), body.max);
    let drawer = egui::Rect::from_min_max(egui::pos2(body.right() - width, page.top()), body.max);
    egui::Area::new(egui::Id::new(id).with("scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(page.min)
        .show(&ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(page.size(), Sense::click());
            let corners = egui::CornerRadius {
                sw: PANEL_RADIUS,
                se: PANEL_RADIUS,
                ..Default::default()
            };
            ui.painter()
                .rect_filled(r, corners, Color32::from_black_alpha(130));
            if resp.clicked() {
                *open = false;
            }
        });
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(drawer.min)
        .show(&ctx, |ui| {
            // Its parts are placed, not laid out: the area claims the whole
            // drawer, so the thumbstick's scrolling comes to it, not to the
            // dimmed page under it.
            ui.set_min_size(drawer.size());
            let corners = egui::CornerRadius {
                se: PANEL_RADIUS,
                ..Default::default()
            };
            let p = ui.painter();
            p.add(
                egui::epaint::Shadow {
                    offset: [-10, 0],
                    blur: 30,
                    spread: 0,
                    color: Color32::from_black_alpha(150),
                }
                .as_shape(drawer, corners),
            );
            p.rect_filled(drawer, corners, theme::SURFACE);
            let inner = drawer.shrink2(Vec2::new(24.0, 18.0));
            let head = egui::Rect::from_min_size(inner.min, Vec2::new(inner.width(), 48.0));
            let footer = egui::Rect::from_min_max(
                egui::pos2(inner.left(), inner.bottom() - 52.0),
                inner.max,
            );
            let sections = egui::Rect::from_min_max(
                egui::pos2(inner.left(), head.bottom() + 6.0),
                egui::pos2(inner.right(), footer.top() - 10.0),
            );
            p.hline(
                drawer.left()..=drawer.right(),
                footer.top() - 5.0,
                egui::Stroke::new(1.0_f32, theme::STROKE),
            );
            let mut part = |rect: egui::Rect| {
                ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(Layout::top_down(Align::Min)),
                )
            };
            part(head).horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .font(theme::font(Weight::Bold, 24.0))
                        .color(theme::TEXT),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::icon_button(ui, icons::X, 40.0, false)
                        .tip(tr!("player-close"))
                        .clicked()
                    {
                        *open = false;
                    }
                    actions(ui);
                });
            });
            let mut area = egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(sections.height())
                .auto_shrink([false, false]);
            if top {
                area = area.vertical_scroll_offset(0.0);
            }
            let out = area.show_list(&mut part(sections), |ui| {
                ui.set_width(ui.available_width());
                let r = add(ui);
                ui.add_space(12.0);
                r
            });
            part(footer).horizontal(|ui| {
                ui.set_height(footer.height());
                ui.label(
                    RichText::new(note)
                        .font(theme::font(Weight::Medium, 16.0))
                        .color(theme::TEXT_2),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button_sized(
                        ui,
                        None,
                        tr!("common-done"),
                        widgets::Kind::Primary,
                        44.0,
                    )
                    .clicked()
                    {
                        *open = false;
                    }
                });
            });
            out
        })
        .inner
}

/// A section of the filters drawer: its title over its choices, which wrap.
pub fn filter_section(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(14.0);
    widgets::section_label(ui, title);
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        add(ui);
    });
}

/// A list section of the filters drawer as narrowed: what its box says,
/// and whether all of its choices show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListState {
    pub query: String,
    pub all: bool,
}

/// Sections with more choices than this get a box, and show [`FEW`] of them
/// until Show all, so the drawer's other sections stay near.
const LONG_LIST: usize = 12;
const FEW: usize = 8;

/// What a list section shows of its choices.
#[derive(Debug, PartialEq, Eq)]
pub struct ListView {
    /// Places of the choices shown, in their order.
    pub shown: Vec<usize>,
    /// Matching ones left out until Show all.
    pub hidden: usize,
    /// All show, and Show fewer would leave some out.
    pub can_fold: bool,
}

/// Which of `names` a list section shows: those matching its box (a long
/// list's), the chosen always, and at most [`FEW`] others until Show all.
pub fn list_view(names: &[&str], chosen: impl Fn(&str) -> bool, state: &ListState) -> ListView {
    let long = names.len() > LONG_LIST;
    let text = if long {
        state.query.trim().to_lowercase()
    } else {
        String::new()
    };
    let (mut shown, mut hidden, mut others) = (Vec::new(), 0, 0);
    for (i, name) in names.iter().enumerate() {
        let on = chosen(name);
        if !on && !text.is_empty() && !name.to_lowercase().contains(&text) {
            continue;
        }
        if on {
            shown.push(i);
        } else if !long || state.all || others < FEW {
            others += 1;
            shown.push(i);
        } else {
            hidden += 1;
        }
    }
    ListView {
        shown,
        hidden,
        can_fold: long && state.all && others > FEW,
    }
}

/// A section of the filters drawer listing `choices`, each a name and how
/// many have it when that is known. A long one has a box (`hint`) and shows
/// a few, those chosen kept in sight, with Show all. Returns the choice
/// pressed.
pub fn filter_list<'a>(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    choices: &[(&'a str, Option<usize>)],
    chosen: impl Fn(&str) -> bool,
    state: &mut ListState,
) -> Option<&'a str> {
    let names: Vec<&str> = choices.iter().map(|c| c.0).collect();
    ui.add_space(14.0);
    widgets::section_label(ui, title);
    ui.add_space(2.0);
    if names.len() > LONG_LIST {
        search_field(ui, &mut state.query, hint, 300.0);
        ui.add_space(4.0);
    }
    let view = list_view(&names, &chosen, state);
    let mut pressed = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        for &i in &view.shown {
            let (name, count) = choices[i];
            if filter_chip(ui, name, count, chosen(name)) {
                pressed = Some(name);
            }
        }
        let more = |ui: &mut egui::Ui, label: &str| {
            widgets::button_sized(ui, None, label, widgets::Kind::Ghost, 40.0).clicked()
        };
        if view.hidden > 0 {
            let n = view.shown.len() + view.hidden;
            let all = tr!("filters-show-all", count = n);
            if more(ui, &all) {
                state.all = true;
            }
        } else if view.can_fold && more(ui, tr!("filters-show-fewer")) {
            state.all = false;
        }
    });
    pressed
}

/// A choice in the filters drawer, with how many it keeps when that is
/// known; true when pressed.
pub fn filter_chip(ui: &mut egui::Ui, label: &str, count: Option<usize>, on: bool) -> bool {
    let text = match count {
        Some(n) => format!("{label}  {n}"),
        None => label.to_string(),
    };
    widgets::chip(ui, &text, on).clicked()
}

/// Under a list that has more to show: true once it comes into view, to
/// load the next lot; a spinner while that is on its way (`loading`).
pub fn load_more(ui: &mut egui::Ui, loading: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 64.0), Sense::hover());
    if loading {
        let r = egui::Rect::from_center_size(rect.center(), Vec2::splat(28.0));
        ui.put(r, egui::Spinner::new().size(28.0));
        return false;
    }
    let seen = ui.is_rect_visible(rect);
    if seen {
        // The next lot is drawn on the next pass, and may want another.
        ui.ctx().request_repaint();
    }
    seen
}

/// Quiet text at the right end of a horizontal ui ("12 videos"), with the
/// A–Z button after it when there is one (see [`letters_for`]); whether the
/// [`letters`] show.
pub fn count_label(ui: &mut egui::Ui, text: &str, letters: Option<&mut bool>) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        // Clear of a scroll bar along the edge.
        ui.add_space(10.0);
        let shown = letters.is_some_and(|show| letters_button(ui, show, 8.0));
        first_that_fits(ui, [text]);
        shown
    })
    .inner
}

/// The first of `texts` that the rest of a right to left ui has room for,
/// quietly; none when even the last is too wide.
fn first_that_fits<'a>(ui: &mut egui::Ui, texts: impl IntoIterator<Item = &'a str>) {
    // Clear of what the row starts with.
    let room = ui.available_width() - 12.0;
    let font = theme::font(Weight::Medium, 15.0);
    let fits = texts
        .into_iter()
        .map(|t| {
            ui.painter()
                .layout_no_wrap(t.to_string(), font.clone(), theme::TEXT_3)
        })
        .find(|t| t.size().x <= room);
    if let Some(text) = fits {
        ui.label(text);
    }
}

/// "1 video", "12 videos".
/// A title over a row or grid, with a count beside it.
pub fn section_title(ui: &mut egui::Ui, title: &str, count: Option<usize>) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(theme::font(Weight::SemiBold, 22.0))
                .color(theme::TEXT),
        );
        if let Some(n) = count {
            ui.label(
                RichText::new(n.to_string())
                    .font(theme::font(Weight::Medium, 16.0))
                    .color(theme::TEXT_3),
            );
        }
    });
    ui.add_space(6.0);
}

/// A centred message with an icon and actions, for empty screens.
pub fn empty_state(
    ui: &mut egui::Ui,
    icon: &str,
    title: &str,
    body: &str,
    add_actions: impl FnOnce(&mut egui::Ui),
) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(96.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 48.0, theme::SURFACE_2);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(44.0),
            theme::ACCENT_HOVER,
        );
        ui.add_space(14.0);
        ui.label(
            RichText::new(title)
                .font(theme::font(Weight::Bold, 30.0))
                .color(theme::TEXT),
        );
        ui.add_space(4.0);
        ui.set_max_width(640.0);
        ui.label(RichText::new(body).color(theme::TEXT_2));
        ui.add_space(18.0);
        add_actions(ui);
    });
}

/// A spinner and a word while a page loads, or what went wrong.
pub fn status(ui: &mut egui::Ui, loading: bool, error: Option<&str>) {
    if loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(tr!("common-loading")).color(theme::TEXT_2));
        });
    }
    if let Some(e) = error {
        ui.label(RichText::new(format!("{}  {e}", icons::WARNING_CIRCLE)).color(theme::ERROR));
    }
}

/// Paints a picture (or a placeholder icon) into `rect`, a little above
/// the page.
pub fn picture(
    ui: &egui::Ui,
    thumbs: &mut Thumbs,
    key: Option<&str>,
    rect: egui::Rect,
    radius: u8,
    placeholder: &str,
) {
    picture_tinted(ui, thumbs, key, rect, radius, placeholder, theme::TEXT_3);
}

/// [`picture`] with the placeholder icon in `tint`.
pub fn picture_tinted(
    ui: &egui::Ui,
    thumbs: &mut Thumbs,
    key: Option<&str>,
    rect: egui::Rect,
    radius: u8,
    placeholder: &str,
    tint: Color32,
) {
    let painter = ui.painter();
    painter.add(
        egui::Shadow {
            offset: [0, 6],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(130),
        }
        .as_shape(rect, egui::CornerRadius::same(radius)),
    );
    match key.and_then(|k| thumbs.get(k)) {
        Some(tex) => paint_cover_rounded(painter, rect, &tex, radius),
        None => {
            painter.rect_filled(rect, egui::CornerRadius::same(radius), theme::SURFACE_2);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                placeholder,
                theme::icon((rect.height() * 0.28).clamp(24.0, 56.0)),
                tint,
            );
        }
    }
}

/// A picture card with a title and a line of facts under it.
pub struct Card<'a> {
    /// Size of the picture.
    pub size: Vec2,
    pub thumb: Option<&'a str>,
    /// The scene whose clip plays over the picture while pointed at.
    pub clip: Option<SceneRef<'a>>,
    /// Icon shown while there is no picture, and its colour.
    pub placeholder: &'static str,
    pub tint: Color32,
    pub title: &'a str,
    pub facts: &'a str,
    /// Text on the top-left corner of the picture (the format).
    pub badge: Option<&'a str>,
    /// Icon on the top-right corner (haptics, a lock).
    pub corner: Option<&'static str>,
    /// Watched fraction, drawn as a bar along the bottom.
    pub progress: Option<f32>,
    /// A check on the top-right corner.
    pub watched: bool,
    /// A heart before the title.
    pub favorite: bool,
    /// Greyed title (a missing file).
    pub dim: bool,
    /// Details: its title and facts open them, a "…" beside the title
    /// says so.
    pub more: bool,
    /// A play mark over the picture while pointed at.
    pub play: bool,
    /// A round button on the picture's top-right corner: icon and tip.
    pub action: Option<(&'static str, &'static str)>,
    /// Show [`Card::action`] all the time, not only while pointed at.
    pub action_always: bool,
}

impl Default for Card<'_> {
    fn default() -> Self {
        Card {
            size: LANDSCAPE,
            thumb: None,
            clip: None,
            placeholder: icons::FILM_STRIP,
            tint: theme::TEXT_3,
            title: "",
            facts: "",
            badge: None,
            corner: None,
            progress: None,
            watched: false,
            favorite: false,
            dim: false,
            more: false,
            play: true,
            action: None,
            action_always: false,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct CardResponse {
    /// The card was clicked.
    pub open: bool,
    /// Its "…" was clicked.
    pub more: bool,
    /// Its corner button ([`Card::action`]) was clicked.
    pub action: bool,
    /// It is on screen.
    pub visible: bool,
}

/// The marks over a card's picture `img`, at `scale` times a card's size:
/// the corner icon or watched check top right (with `corner`; without, a
/// button has the corner) and the watched bar along the bottom.
fn picture_marks(painter: &egui::Painter, c: &Card, img: egui::Rect, scale: f32, corner: bool) {
    if let Some(icon) = c.corner.filter(|_| corner) {
        widgets::badge(
            painter,
            icon,
            img.right_top() + Vec2::new(-10.0, 10.0) * scale,
            Align2::RIGHT_TOP,
        );
    } else if corner && c.watched {
        let center = img.right_top() + Vec2::new(-22.0, 22.0) * scale;
        painter.circle_filled(center, 14.0 * scale, Color32::from_black_alpha(170));
        painter.text(
            center,
            Align2::CENTER_CENTER,
            icons::CHECK_CIRCLE,
            theme::icon_fill(24.0 * scale),
            theme::ACCENT_HOVER,
        );
    }
    if let Some(p) = c.progress.filter(|p| *p > 0.005) {
        let bar = egui::Rect::from_min_max(
            egui::pos2(img.left() + 12.0 * scale, img.bottom() - 10.0 * scale),
            egui::pos2(img.right() - 12.0 * scale, img.bottom() - 6.0 * scale),
        );
        painter.rect_filled(
            bar,
            egui::CornerRadius::same(2),
            Color32::from_black_alpha(140),
        );
        let mut done = bar;
        done.set_width(bar.width() * p.min(1.0));
        painter.rect_filled(done, egui::CornerRadius::same(2), theme::ACCENT);
    }
}

/// The card's clip over its picture `img`, when it is `pointed` at and has
/// one: how far it covers the picture, 0 to 1.
fn picture_clip(
    ui: &egui::Ui,
    thumbs: &mut Thumbs,
    c: &Card,
    img: egui::Rect,
    radius: u8,
    pointed: bool,
) -> f32 {
    let scene = c.clip.filter(|_| pointed);
    let Some((tex, covers)) = scene.and_then(|s| thumbs.clips.show(ui.ctx(), s)) else {
        return 0.0;
    };
    let tint = Color32::WHITE.gamma_multiply(covers);
    paint_cover_tinted(ui.painter(), img, &tex, radius, tint);
    covers
}

/// A picture card: lifts when pointed at; see [`Card`].
pub fn card(ui: &mut egui::Ui, thumbs: &mut Thumbs, c: &Card) -> CardResponse {
    let (rect, resp) = ui.allocate_exact_size(c.size + Vec2::new(0.0, CARD_TEXT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardResponse::default();
    }
    let base = egui::Rect::from_min_size(rect.min, c.size);
    // With details, the title and facts open them; the picture plays.
    let text_area = egui::Rect::from_min_max(egui::pos2(rect.left(), base.bottom()), rect.max);
    let on_text = c.more && ui.rect_contains_pointer(text_area);
    // Pointed at, also while over one of its buttons.
    let pointed = ui.rect_contains_pointer(rect) && !on_text;
    let t = ui.ctx().animate_bool_with_time(resp.id, pointed, 0.14);
    // Lift: grows a little, casts a shadow, gains a ring.
    let img = egui::Rect::from_center_size(
        base.center() - Vec2::new(0.0, 3.0 * t),
        c.size * (1.0 + 0.04 * t),
    );
    widgets::shadow(ui.painter(), img, 12, t);
    picture_tinted(ui, thumbs, c.thumb, img, 12, c.placeholder, c.tint);
    let clip = picture_clip(ui, thumbs, c, img, 12, pointed);
    let painter = ui.painter();
    if let Some(b) = c.badge {
        widgets::badge(
            painter,
            b,
            img.left_top() + Vec2::new(10.0, 10.0),
            Align2::LEFT_TOP,
        );
    }
    let action = c.action.filter(|_| c.action_always || pointed);
    // The button below takes the corner.
    picture_marks(painter, c, img, 1.0, action.is_none());
    if t > 0.01 {
        painter.rect_stroke(
            img,
            egui::CornerRadius::same(12),
            egui::Stroke::new(2.5_f32, Color32::from_white_alpha((t * 230.0) as u8)),
            egui::StrokeKind::Outside,
        );
        // Out of the way of a clip.
        let t = t * (1.0 - clip);
        if c.play && t > 0.01 {
            painter.circle_filled(
                img.center(),
                28.0,
                Color32::from_black_alpha((t * 150.0) as u8),
            );
            widgets::play_mark(
                painter,
                img.center(),
                24.0,
                Color32::from_white_alpha((t * 255.0) as u8),
            );
        }
    }

    // Title and facts.
    let text_top = base.bottom() + 10.0;
    let title_color = if c.dim { theme::TEXT_3 } else { theme::TEXT };
    let mut title = c.title.to_string();
    if c.favorite {
        title = format!("{}  {title}", icons::HEART);
    }
    let room = rect.width() - if c.more { 40.0 } else { 4.0 };
    let line = |text: String, font: egui::FontId, color: Color32, ellipsis: Option<char>| {
        let mut job =
            egui::text::LayoutJob::single_section(text, egui::TextFormat::simple(font, color));
        job.wrap = egui::text::TextWrapping {
            overflow_character: ellipsis,
            ..egui::text::TextWrapping::truncate_at_width(room)
        };
        ui.fonts(|f| f.layout_job(job))
    };
    // Cut short without "…", which beside the "⋯" read as a second one.
    let title = line(
        title,
        theme::font(Weight::SemiBold, 16.0),
        title_color,
        None,
    );
    let cut = title.elided.then_some(c.title);
    let facts = line(
        c.facts.to_string(),
        theme::font(Weight::Regular, 14.0),
        theme::TEXT_2,
        Some('…'),
    );
    let title_at = egui::Rect::from_min_size(egui::pos2(rect.left() + 2.0, text_top), title.size());
    let painter = ui.painter();
    painter.galley(title_at.min, title, title_color);
    painter.galley(
        egui::pos2(rect.left() + 2.0, text_top + 24.0),
        facts,
        theme::TEXT_2,
    );
    let mut more_clicked = false;
    if c.more {
        let more_resp = ui.interact(text_area, resp.id.with("more"), Sense::click());
        let m = ui
            .ctx()
            .animate_bool_with_time(more_resp.id, more_resp.hovered(), 0.12);
        let painter = ui.painter();
        painter.rect_filled(
            text_area.expand2(Vec2::new(4.0, 0.0)),
            egui::CornerRadius::same(10),
            Color32::from_white_alpha((m * 14.0) as u8),
        );
        let dots_at = egui::pos2(rect.right() - 18.0, text_top + 14.0);
        painter.text(
            dots_at,
            Align2::CENTER_CENTER,
            icons::DOTS_THREE,
            theme::icon(24.0),
            theme::TEXT_2.lerp_to_gamma(Color32::WHITE, m.max(t * 0.6)),
        );
        // The whole strip opens the details, but its tip is for the part
        // pointed at, and stands over it: the dots say so, a title cut
        // short shows whole.
        let dots = egui::Rect::from_min_max(
            egui::pos2(rect.right() - 40.0, text_area.top()),
            text_area.max,
        );
        let on_dots = more_resp.hover_pos().is_some_and(|p| dots.contains(p));
        more_clicked = match (on_dots, cut) {
            (true, _) => more_resp.tip_over(
                tr!("jf-details"),
                egui::Rect::from_center_size(dots_at, Vec2::splat(28.0)),
            ),
            (false, Some(title)) => more_resp.tip_over(title, title_at),
            (false, None) => more_resp,
        }
        .clicked();
    } else if let Some(title) = cut {
        ui.interact(text_area, resp.id.with("title"), Sense::hover())
            .tip_over(title, title_at);
    }
    let mut action_clicked = false;
    if let Some((icon, tip)) = action {
        let r = egui::Rect::from_center_size(
            img.right_top() + Vec2::new(-26.0, 26.0),
            Vec2::splat(40.0),
        );
        let a = ui.interact(r, resp.id.with("action"), Sense::click());
        let h = ui.ctx().animate_bool_with_time(a.id, a.hovered(), 0.12);
        let painter = ui.painter();
        painter.circle_filled(
            r.center(),
            20.0,
            Color32::from_black_alpha(180).lerp_to_gamma(theme::ACCENT, h),
        );
        painter.text(
            r.center(),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(22.0),
            Color32::WHITE,
        );
        action_clicked = a.tip(tip).clicked();
    }
    CardResponse {
        open: resp.clicked() && !more_clicked && !action_clicked,
        more: more_clicked,
        action: action_clicked,
        visible: true,
    }
}

/// Height of a card shown as a row of a list ([`card_row`]).
pub const ROW: f32 = 96.0;
/// The picture of a row: a landscape card's, smaller.
const ROW_PICTURE: Vec2 = Vec2::new(128.0, 72.0);
/// The marks on a row's picture, against a card's ([`picture_marks`]).
const ROW_MARKS: f32 = 0.6;

/// What a row says under its title: the card's badge, as a small picture
/// has no room for it, then its facts.
fn row_facts(c: &Card) -> String {
    let parts = [c.badge.unwrap_or_default(), c.facts];
    parts
        .into_iter()
        .filter(|f| !f.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
}

/// A [`Card`] as a row the width of the page: a small picture with the
/// card's marks, the title on up to two lines and its badge and facts under
/// it, then its corner button, its "…" and what a click does.
pub fn card_row(ui: &mut egui::Ui, thumbs: &mut Thumbs, c: &Card) -> CardResponse {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click());
    if !ui.is_rect_visible(rect) {
        return CardResponse::default();
    }
    let pointed = ui.rect_contains_pointer(rect);
    let t = ui.ctx().animate_bool_with_time(resp.id, pointed, 0.12);
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(14),
        theme::SURFACE.gamma_multiply(t),
    );
    // Posters are as tall as wide pictures, centred where those are.
    let size = if c.size.y > c.size.x {
        Vec2::new(ROW_PICTURE.y * c.size.x / c.size.y, ROW_PICTURE.y)
    } else {
        ROW_PICTURE
    };
    let slot = egui::Rect::from_min_size(
        rect.left_center() + Vec2::new(12.0, -ROW_PICTURE.y / 2.0),
        ROW_PICTURE,
    );
    let pic = egui::Rect::from_center_size(slot.center(), size);
    picture_tinted(ui, thumbs, c.thumb, pic, 10, c.placeholder, c.tint);
    picture_clip(ui, thumbs, c, pic, 10, pointed);
    // The corner button sits at the row's end, so the mark keeps its corner.
    picture_marks(ui.painter(), c, pic, ROW_MARKS, true);
    let painter = ui.painter();

    // From the right: what a click does, the details' "…", the corner
    // button, each 56 wide.
    painter.text(
        rect.right_center() - Vec2::new(28.0, 0.0),
        Align2::CENTER_CENTER,
        if c.play {
            icons::PLAY
        } else {
            icons::CARET_RIGHT
        },
        theme::icon(22.0),
        theme::TEXT_3.lerp_to_gamma(Color32::WHITE, t),
    );
    let mut x = rect.right() - 56.0;
    let mut button = |icon: &str, tip: &str, id: &str, fill: Color32| -> bool {
        x -= 56.0;
        let r =
            egui::Rect::from_center_size(egui::pos2(x + 28.0, rect.center().y), Vec2::splat(44.0));
        let b = ui.interact(r, resp.id.with(id), Sense::click());
        let h = ui.ctx().animate_bool_with_time(b.id, b.hovered(), 0.12);
        ui.painter().circle_filled(
            r.center(),
            22.0,
            fill.lerp_to_gamma(Color32::from_white_alpha(30), h),
        );
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(22.0),
            theme::TEXT_2.lerp_to_gamma(Color32::WHITE, h.max(t * 0.6)),
        );
        b.tip(tip).clicked()
    };
    let more = c.more
        && button(
            icons::DOTS_THREE,
            tr!("jf-details"),
            "more",
            Color32::TRANSPARENT,
        );
    let action = c
        .action
        .filter(|_| c.action_always || t > 0.01)
        .is_some_and(|(icon, tip)| button(icon, tip, "action", Color32::from_black_alpha(120)));
    // Room is kept for every button, shown or not, so titles don't jump.
    let buttons = 56.0 * (1 + usize::from(c.more) + usize::from(c.action.is_some())) as f32;

    let left = slot.right() + 18.0;
    let room = (rect.right() - buttons - 8.0 - left).max(40.0);
    let title_color = if c.dim { theme::TEXT_3 } else { theme::TEXT };
    let mut title = c.title.to_string();
    if c.favorite {
        title = format!("{}  {title}", icons::HEART);
    }
    let mut job = egui::text::LayoutJob::single_section(
        title,
        egui::TextFormat::simple(theme::font(Weight::SemiBold, 18.0), title_color),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: room,
        max_rows: 2,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    let title = ui.fonts(|f| f.layout_job(job));
    let mut job = egui::text::LayoutJob::single_section(
        row_facts(c),
        egui::TextFormat::simple(theme::font(Weight::Regular, 15.0), theme::TEXT_2),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let facts = ui.fonts(|f| f.layout_job(job));
    let cut = title.elided;
    let top = rect.center().y - (title.size().y + 4.0 + facts.size().y) / 2.0;
    let title_at = egui::Rect::from_min_size(egui::pos2(left, top), title.size());
    let painter = ui.painter();
    painter.galley(title_at.min, title, title_color);
    painter.galley(
        egui::pos2(left, title_at.bottom() + 4.0),
        facts,
        theme::TEXT_2,
    );
    // Past two lines, the whole title stands over it while the title is
    // pointed at, as on a card.
    if cut {
        ui.interact(title_at, resp.id.with("title"), Sense::hover())
            .tip_over(c.title, title_at);
    }
    CardResponse {
        open: resp.clicked() && !more && !action,
        more,
        action,
        visible: true,
    }
}

/// [`card`], or with `list` [`card_row`].
pub fn tile(ui: &mut egui::Ui, thumbs: &mut Thumbs, c: &Card, list: bool) -> CardResponse {
    if list {
        card_row(ui, thumbs, c)
    } else {
        card(ui, thumbs, c)
    }
}

/// [`grid`], or with `list` one [`card_row`] under another; how they are
/// laid out, unless there are none.
pub fn tiles(
    ui: &mut egui::Ui,
    list: bool,
    n: usize,
    width: f32,
    mut add: impl FnMut(&mut egui::Ui, usize),
) -> Option<Rows> {
    if !list {
        return grid(ui, n, width, add);
    }
    let top = ui.cursor().top();
    let mut rows = None;
    for i in 0..n {
        add(ui, i);
        ui.add_space(6.0);
        rows.get_or_insert(Rows {
            per_row: 1,
            pitch: ui.cursor().top() - top,
        });
    }
    rows
}

/// How tiles are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rows {
    pub per_row: usize,
    /// From the top of a row to the next one's.
    pub pitch: f32,
}

impl Rows {
    /// The same layout: far down a list, rounding measures the same rows a
    /// little differently.
    fn same(self, other: Rows) -> bool {
        self.per_row == other.per_row && (self.pitch - other.pitch).abs() < 1.0
    }

    /// How far under the first row item `i`'s is.
    fn down_to(self, i: usize) -> f32 {
        (i / self.per_row) as f32 * self.pitch
    }

    /// The first item of `i`'s row.
    fn start_of(self, i: usize) -> usize {
        i - i % self.per_row
    }

    /// What to load of a list loaded from item `first` on, when `at` is the
    /// first item in view: the `page` before `first`, or from further up
    /// than that, a page from there.
    fn missing(self, first: usize, at: usize, page: usize) -> std::ops::Range<usize> {
        let before = self.start_of(first.saturating_sub(page));
        if at >= before {
            before..first
        } else {
            at..self.start_of(at + page + self.per_row - 1).min(first)
        }
    }
}

/// The part of a long list that is loaded: from item `first` on, with empty
/// room for those before it, so the list scrolls as if it had them.
#[derive(Clone, Debug)]
pub struct Window {
    pub first: usize,
    rows: Rows,
    /// The item to scroll to next.
    go_to: Option<usize>,
}

impl Default for Window {
    fn default() -> Self {
        Window {
            first: 0,
            rows: Rows {
                per_row: 1,
                pitch: 0.0,
            },
            go_to: None,
        }
    }
}

impl Window {
    /// Back at the top of the list, sorted or filtered anew.
    pub fn restart(&mut self) {
        self.first = 0;
        self.go_to = Some(0);
    }

    pub fn per_row(&self) -> usize {
        self.rows.per_row
    }

    /// Where loading starts for item `i` to be at the top: its row's first.
    pub fn start_of(&self, i: usize) -> usize {
        self.rows.start_of(i)
    }

    /// Loaded from item `first` on, to be scrolled to item `at`.
    pub fn skip(&mut self, first: usize, at: usize) {
        self.first = first;
        self.go_to = Some(at);
    }

    /// Where the page scrolls to (see [`scroll_from`]), once.
    pub fn take_offset(&mut self) -> Option<f32> {
        self.go_to.take().map(|i| self.rows.down_to(i))
    }

    /// [`tiles`] of the `n` items loaded, under the room of those before
    /// them; the items to load when some of that room is in view, `page` at
    /// a time, unless some are `loading`.
    #[allow(clippy::too_many_arguments)]
    pub fn tiles(
        &mut self,
        ui: &mut egui::Ui,
        list: bool,
        n: usize,
        width: f32,
        page: usize,
        loading: bool,
        add: impl FnMut(&mut egui::Ui, usize),
    ) -> Option<std::ops::Range<usize>> {
        let top = ui.cursor().top();
        let room = self.rows.down_to(self.first);
        ui.add_space(room);
        let view = ui.clip_rect();
        // The gap over a row in view isn't the row above it.
        let from = view.top() + GAP;
        let at_top = |rows: Rows| {
            let row = ((from - top) / rows.pitch).max(0.0) as usize;
            row * rows.per_row
        };
        let mut missing = None;
        if self.first > 0 && top + room > from {
            if loading {
                let foot = egui::pos2(ui.max_rect().center().x, top + room - 32.0);
                egui::Spinner::new()
                    .paint_at(ui, egui::Rect::from_center_size(foot, Vec2::splat(28.0)));
            } else {
                let at = at_top(self.rows).min(self.first);
                missing = Some(self.rows.missing(self.first, at, page));
                ui.ctx().request_repaint();
            }
        }
        if let Some(rows) = tiles(ui, list, n, width, add)
            && !rows.same(self.rows)
        {
            // Laid out anew (as a list, say), it stays at the same item.
            if self.rows.pitch > 0.0 && self.go_to.is_none() {
                self.go_to = Some(at_top(self.rows));
                ui.ctx().request_repaint();
            }
            self.rows = rows;
        }
        missing
    }
}

/// The grid and list buttons choosing how tiles are shown, the one in use
/// lit; true when `list` changed.
pub fn view_toggle(ui: &mut egui::Ui, list: &mut bool) -> bool {
    let before = *list;
    ui.spacing_mut().item_spacing.x = 4.0;
    // Right to left in a header or the sort bar's right end.
    let buttons = [
        (true, icons::LIST, tr!("view-list")),
        (false, icons::SQUARES_FOUR, tr!("view-grid")),
    ];
    for (as_list, icon, tip) in buttons {
        if widgets::icon_button(ui, icon, 40.0, *list == as_list)
            .tip(tip)
            .clicked()
        {
            *list = as_list;
        }
    }
    *list != before
}

/// [`count_label`] with the [`view_toggle`] at the end. In a tight row the
/// number `n` stands for `text`.
pub fn count_and_view(
    ui: &mut egui::Ui,
    n: usize,
    text: &str,
    letters: Option<&mut bool>,
    list: &mut bool,
) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        // Clear of a scroll bar along the edge.
        ui.add_space(10.0);
        view_toggle(ui, list);
        ui.add_space(12.0);
        let shown = letters.is_some_and(|show| letters_button(ui, show, 12.0));
        first_that_fits(ui, [text, &n.to_string()]);
        shown
    })
    .inner
}

/// Lays `n` items `width` wide out in rows that fill the width.
pub fn grid(
    ui: &mut egui::Ui,
    n: usize,
    width: f32,
    mut add: impl FnMut(&mut egui::Ui, usize),
) -> Option<Rows> {
    let per_row = ((ui.available_width() + GAP) / (width + GAP))
        .floor()
        .max(1.0) as usize;
    let top = ui.cursor().top();
    let mut rows = None;
    for start in (0..n).step_by(per_row) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for i in start..(start + per_row).min(n) {
                add(ui, i);
            }
        });
        ui.add_space(14.0);
        rows.get_or_insert(Rows {
            per_row,
            pitch: ui.cursor().top() - top,
        });
    }
    rows
}

/// A titled row of `n` items that scrolls sideways; nothing when empty.
pub fn carousel(
    ui: &mut egui::Ui,
    title: &str,
    count: Option<usize>,
    n: usize,
    add: impl FnMut(&mut egui::Ui, usize),
) {
    if n == 0 {
        return;
    }
    section_title(ui, title, count);
    strip(ui, title, n, add);
}

/// [`section_title`] with a button to all of what its row starts; whether
/// that was pressed.
pub fn section_title_of_more(ui: &mut egui::Ui, title: &str) -> bool {
    let pressed = ui
        .horizontal(|ui| {
            let height = 36.0;
            ui.set_min_height(height);
            let room = ui.available_width() - 140.0;
            let font = theme::font(Weight::SemiBold, 22.0);
            widgets::title_line(ui, title, font, theme::TEXT, room);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = tr!("catalog-view-all");
                widgets::button_sized(ui, None, label, widgets::Kind::Secondary, height).clicked()
            })
            .inner
        })
        .inner;
    ui.add_space(6.0);
    pressed
}

/// A row of `n` items that scrolls sideways, told from others by `name`.
pub fn strip(ui: &mut egui::Ui, name: &str, n: usize, mut add: impl FnMut(&mut egui::Ui, usize)) {
    // Room for a pointed-at card, as in `scroll`, and above it for its lift.
    egui::Frame::new()
        .outer_margin(egui::Margin {
            left: -LIFT_ROOM,
            right: -LIFT_ROOM,
            top: -8,
            bottom: 0,
        })
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(name)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show_rail(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: LIFT_ROOM,
                            right: LIFT_ROOM,
                            top: 8,
                            bottom: 0,
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = GAP;
                                for i in 0..n {
                                    add(ui, i);
                                }
                            });
                        });
                });
        });
    ui.add_space(18.0);
}

/// A wide picture across the page with `content` over its left side;
/// returns the click on the picture.
pub fn banner(
    ui: &mut egui::Ui,
    thumbs: &mut Thumbs,
    key: Option<&str>,
    height: f32,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    let painter = ui.painter();
    match key.and_then(|k| thumbs.get_wide(k)) {
        Some(tex) => paint_cover_rounded(painter, rect, &tex, 18),
        None => {
            painter.rect_filled(rect, egui::CornerRadius::same(18), theme::SURFACE_2);
        }
    }
    // Scrims: the text side and the bottom.
    widgets::hgradient(
        painter,
        egui::Rect::from_min_max(
            rect.min,
            egui::pos2(rect.left() + rect.width() * 0.72, rect.bottom()),
        ),
        Color32::from_rgba_unmultiplied(13, 16, 21, 238),
        Color32::TRANSPARENT,
    );
    widgets::vgradient(
        painter,
        egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 120.0), rect.max),
        Color32::TRANSPARENT,
        Color32::from_rgba_unmultiplied(13, 16, 21, 190),
    );
    // Square scrim corners would show: redraw the rounded frame over them.
    painter.rect_stroke(
        rect.expand(4.0),
        egui::CornerRadius::same(22),
        egui::Stroke::new(8.0_f32, theme::BG),
        egui::StrokeKind::Inside,
    );
    let mut inner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(40.0, 30.0)))
            .layout(Layout::top_down(Align::Min)),
    );
    inner.set_max_width(rect.width() * 0.58);
    content(&mut inner);
    resp
}

/// Small clickable pills ("Sci-Fi", "Jane Doe"); returns the one clicked.
pub fn pills(ui: &mut egui::Ui, items: &[String]) -> Option<String> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for item in items {
            if widgets::chip(ui, item, false).clicked() {
                clicked = Some(item.clone());
            }
        }
    });
    clicked
}

/// A rating as a star and its value ("★ 4.5").
pub fn rating(value: f32) -> String {
    let v = format!("{value:.1}");
    format!("{}  {}", icons::STAR, v.trim_end_matches(".0"))
}

/// Text under a details title.
pub fn facts(ui: &mut egui::Ui, parts: &[String]) {
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return;
    }
    ui.label(
        RichText::new(parts.join("  ·  "))
            .font(theme::font(Weight::Medium, 16.0))
            .color(theme::TEXT_2),
    );
}

/// A long description, wrapped.
pub fn prose(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::font(Weight::Regular, 16.0))
            .color(theme::TEXT_2),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_that_are_on_wrap_in_the_drawer() {
        assert!(on_lines(&[], 400.0).is_empty());
        assert_eq!(on_lines(&[100.0, 292.0, 40.0], 400.0), [0..2, 2..3]);
        assert_eq!(on_lines(&[100.0, 293.0, 90.0], 400.0), [0..1, 1..3]);
        assert_eq!(on_height(0), on_height(1), "the first moves nothing");
        assert_eq!(on_height(3), 136.0);
    }

    #[test]
    fn a_choice_stays_put_as_the_filters_over_it_change() {
        // Where what is under them shows is their height less the offset.
        for (height, needed, offset) in [
            (40.0, 88.0, 0.0),
            (40.0, 88.0, 300.0),
            (88.0, 40.0, 300.0),
            (88.0, 40.0, 20.0),
            (88.0, 40.0, 0.0),
        ] {
            let (h, o) = hold_still(height, needed, offset);
            assert_eq!(h - o, height - offset);
            assert!(h >= needed && o >= 0.0);
        }
        // Room kept near the top goes once there is enough to scroll back.
        assert_eq!(hold_still(88.0, 40.0, 0.0), (88.0, 0.0));
        assert_eq!(hold_still(88.0, 40.0, 60.0), (40.0, 12.0));
    }

    #[test]
    fn each_page_keeps_how_far_down_it_is() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 400.0));
        // Shows page `key` for a few frames, wheeled down by `wheel` points
        // on the first; where its first row ends up.
        let show = |key: u64, wheel: f32| {
            let mut top = 0.0;
            for frame in 0..30 {
                let mut events = vec![egui::Event::PointerMoved(screen.center())];
                if frame == 0 && wheel != 0.0 {
                    events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -wheel),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        scroll(ui, ("test", key), |ui| {
                            top = ui.cursor().top();
                            for i in 0..200 {
                                ui.label(format!("row {i}"));
                            }
                        });
                    });
                });
            }
            top
        };
        let at_top = show(1, 0.0);
        let scrolled = show(1, 600.0);
        assert!(scrolled < at_top - 300.0, "{scrolled} vs {at_top}");
        // A page opened anew starts at its top; the first is still down.
        assert_eq!(show(2, 0.0), at_top);
        assert_eq!(show(1, 0.0), scrolled);
    }

    #[test]
    fn a_list_loaded_from_partway_scrolls_as_if_whole() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let mut window = Window::default();
        // Draws a frame of `n` items from the window's first: what it wants
        // loaded, and the listing's items in view, by row.
        let frame = |window: &mut Window, n: usize, list: bool| {
            let mut wanted = None;
            let mut seen = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let first = window.first;
                    scroll_from(ui, "films", window.take_offset(), |ui| {
                        ui.add_space(8.0);
                        wanted = window.tiles(ui, list, n, 256.0, 60, false, |ui, i| {
                            let size = Vec2::new(256.0, if list { ROW } else { 200.0 });
                            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                            if ui.is_rect_visible(rect) {
                                seen.push(first + i);
                            }
                        });
                    });
                });
            });
            (wanted, seen)
        };
        let (wanted, seen) = frame(&mut window, 60, false);
        assert_eq!((wanted, seen[0], window.per_row()), (None, 0, 3));

        // To item 500, loaded from its row on: nothing before it is asked for.
        window.skip(window.start_of(500), 500);
        assert_eq!(window.first, 498);
        for _ in 0..3 {
            let (wanted, seen) = frame(&mut window, 60, false);
            assert_eq!((wanted, seen[0]), (None, 498));
        }
        // Scrolled up into the room above, whose items take its place.
        window.go_to = Some(490);
        assert_eq!(frame(&mut window, 60, false).0, Some(438..498));
        window.first = 438;
        assert_eq!(frame(&mut window, 120, false).1[0], 489, "stays there");
        // Far up, only a page from there on.
        window.go_to = Some(30);
        assert_eq!(frame(&mut window, 120, false).0, Some(30..90));
        // As a list it is still at the same item.
        window.first = 30;
        assert_eq!(frame(&mut window, 60, false).1[0], 30);
        frame(&mut window, 60, true);
        assert_eq!(frame(&mut window, 60, true).1[0], 30);
    }

    #[test]
    fn a_list_far_down_scrolls_freely() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut window = Window::default();
        for i in 0..400 {
            // Rows measured this far down come out a little different.
            let offset = (i > 0).then_some(60_000.0 + i as f32 * 37.7);
            window.first = if i > 0 { 900 } else { 0 };
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    scroll_from(ui, "films", offset, |ui| {
                        window.tiles(ui, false, 300, 168.0, 60, true, |ui, _| {
                            ui.allocate_exact_size(Vec2::new(168.0, 308.3), Sense::hover());
                        });
                    });
                });
            });
            assert_eq!(window.go_to, None, "at {offset:?}");
        }
    }

    #[test]
    fn a_long_list_shows_its_letters_across_the_page() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 200.0));
        let press = |x: f32| {
            let mut pressed = None;
            for down in [true, false] {
                let pos = egui::pos2(x, 20.0);
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: down,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| pressed = pressed.or(letters(ui)));
                });
            }
            pressed
        };
        press(20.0);
        assert_eq!(press(20.0), Some('#'));
        assert_eq!(press(1080.0), Some('Z'));

        let mut show = true;
        assert!(letters_for(true, 61, &mut show).is_some());
        assert!(letters_for(true, 60, &mut show).is_none(), "a short list");
        assert!(letters_for(false, 1000, &mut show).is_none(), "by date");
        assert!(show, "kept for the next long list");

        // Without room for the button they are just there.
        for (width, shown) in [(300.0, false), (50.0, true)] {
            let (mut show, mut shows) = (false, false);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 200.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let row = ui.horizontal(|ui| count_label(ui, "99 videos", Some(&mut show)));
                        shows = row.inner;
                    });
            });
            assert_eq!((shows, show), (shown, false), "{width} wide");
        }
    }

    #[test]
    fn a_list_has_a_row_per_card_across_the_page() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 2000.0));
        // Where each of five cards starts, and how wide it may be.
        let lay_out = |list: bool| {
            let mut at = Vec::new();
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tiles(ui, list, 5, LANDSCAPE.x, |ui, _| {
                        at.push((ui.cursor().min, ui.available_width()));
                        let size = if list {
                            Vec2::new(ui.available_width(), ROW)
                        } else {
                            LANDSCAPE + Vec2::new(0.0, CARD_TEXT)
                        };
                        ui.allocate_exact_size(size, Sense::click());
                    });
                });
            });
            at
        };
        let grid = lay_out(false);
        assert_eq!(grid[0].0.y, grid[2].0.y, "three to a row");
        assert!(grid[3].0.y > grid[0].0.y);
        let list = lay_out(true);
        assert!(list.windows(2).all(|w| w[1].0.y >= w[0].0.y + ROW));
        assert!(list.iter().all(|(p, w)| p.x == list[0].0.x && *w > 800.0));
    }

    #[test]
    fn a_row_says_the_format_before_the_facts() {
        let facts = |badge, facts| {
            row_facts(&Card {
                badge,
                facts,
                ..Card::default()
            })
        };
        assert_eq!(facts(Some("180° 3D"), "12:34"), "180° 3D  ·  12:34");
        assert_eq!(facts(Some("180° 3D"), ""), "180° 3D");
        assert_eq!(facts(None, "2026"), "2026");
    }

    #[test]
    fn the_view_toggle_switches_between_grid_and_list() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut list = false;
        // Clicks where the list button is, then reports what changed.
        let press = |list: &mut bool, at: Option<egui::Pos2>| {
            let before = *list;
            for down in [true, false] {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 200.0),
                    )),
                    ..Default::default()
                };
                if let Some(pos) = at {
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: down,
                        modifiers: Default::default(),
                    });
                }
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            count_and_view(ui, 5, "5 items", None, list);
                        });
                    });
                });
            }
            *list != before
        };
        assert!(!press(&mut list, None));
        // The list button is the right-most, 10 in from the edge.
        let at = egui::pos2(800.0 - 8.0 - 10.0 - 20.0, 30.0);
        assert!(press(&mut list, Some(at)), "a click on ☰ changes it");
        assert!(list);
        assert!(!press(&mut list, Some(at)), "and a second one keeps it");
        assert!(list);
    }

    #[test]
    fn a_long_trail_keeps_its_start_and_end() {
        // Sources, NAS, three folders, and where you are.
        let widths = [100.0, 80.0, 120.0, 120.0, 120.0, 200.0];
        let all: Vec<_> = (0..6).map(Some).collect();
        assert_eq!(fitting(&widths, 30.0, 20.0, 2000.0), all);
        // Room for one folder: the nearest, after "…".
        assert_eq!(
            fitting(&widths, 30.0, 20.0, 700.0),
            [Some(0), Some(1), None, Some(4), Some(5)]
        );
        assert_eq!(
            fitting(&widths, 30.0, 20.0, 300.0),
            [Some(0), Some(1), None, Some(5)]
        );
        // Short trails show whole; where you are is cut short instead.
        assert_eq!(
            fitting(&widths[..3], 30.0, 20.0, 10.0),
            [Some(0), Some(1), Some(2)]
        );
    }

    #[test]
    fn a_long_list_shows_a_few_and_what_is_chosen() {
        let names: Vec<String> = (0..20).map(|i| format!("Name {i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let none = |_: &str| false;
        let mut state = ListState::default();
        let v = list_view(&names, none, &state);
        assert_eq!(
            (v.shown, v.hidden, v.can_fold),
            ((0..8).collect(), 12, false)
        );
        // One chosen past the few stays in sight, in its place.
        let v = list_view(&names, |n| n == "Name 15", &state);
        assert_eq!(v.shown, [0, 1, 2, 3, 4, 5, 6, 7, 15]);
        assert_eq!(v.hidden, 11);
        // The box narrows; few matches need no Show all.
        state.query = "name 1".into();
        let v = list_view(&names, none, &state);
        assert_eq!(v.shown, [1, 10, 11, 12, 13, 14, 15, 16]);
        assert_eq!(v.hidden, 3);
        state.query = "NAME 19".into();
        assert_eq!(list_view(&names, none, &state).shown, [19]);
        // Show all, then Show fewer.
        state.query.clear();
        state.all = true;
        let v = list_view(&names, none, &state);
        assert_eq!((v.shown.len(), v.hidden, v.can_fold), (20, 0, true));
        // A short list shows whole, its box (there is none) ignored.
        let short = &names[..10];
        state = ListState {
            query: "zzz".into(),
            all: false,
        };
        assert_eq!(list_view(short, none, &state).shown.len(), 10);
    }

    #[test]
    fn words() {
        assert_eq!(rating(4.5), format!("{}  4.5", icons::STAR));
        assert_eq!(rating(8.0), format!("{}  8", icons::STAR));
    }
}

/// What a [`list_row`] was asked to do.
#[derive(Clone, Copy, Default)]
pub struct RowResponse {
    pub on_screen: bool,
    pub open: bool,
    /// Its "…" was clicked.
    pub more: bool,
    pub up: bool,
    pub down: bool,
    pub remove: bool,
}

/// A video in an ordered list (Up next, a playlist).
pub struct ListRow<'a> {
    pub thumb: Option<&'a str>,
    pub title: &'a str,
    pub facts: &'a str,
    /// It is the one playing: marked, and not to be taken out.
    pub current: bool,
    pub first: bool,
    pub last: bool,
    /// It has details, opened by its "…".
    pub more: bool,
}

/// A [`ListRow`]: its picture, title and facts, with buttons on the right
/// for its details, to move it up or down and to take it out. A click
/// anywhere else opens it.
pub fn list_row(ui: &mut egui::Ui, thumbs: &mut Thumbs, row: &ListRow) -> RowResponse {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 88.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return RowResponse::default();
    }
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let fill = if row.current {
        theme::SURFACE_2
    } else {
        theme::SURFACE.gamma_multiply(t)
    };
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(14), fill);
    if row.current {
        let bar = egui::Rect::from_min_size(rect.min + Vec2::new(0.0, 16.0), Vec2::new(4.0, 56.0));
        ui.painter()
            .rect_filled(bar, egui::CornerRadius::same(2), theme::ACCENT);
    }
    let pic = egui::Rect::from_min_size(rect.min + Vec2::new(14.0, 8.0), Vec2::new(128.0, 72.0));
    picture(ui, thumbs, row.thumb, pic, 10, icons::FILM_STRIP);
    // Buttons from the right: take out, down, up, details.
    let mut out = RowResponse {
        on_screen: true,
        ..RowResponse::default()
    };
    let mut x = rect.right() - 12.0;
    let mut button = |icon: &str, tip: &str, shown: bool, id: &str| -> bool {
        x -= 48.0;
        if !shown {
            return false;
        }
        let r =
            egui::Rect::from_center_size(egui::pos2(x + 24.0, rect.center().y), Vec2::splat(44.0));
        let b = ui.interact(r, resp.id.with(id), Sense::click());
        let h = ui.ctx().animate_bool_with_time(b.id, b.hovered(), 0.12);
        ui.painter().circle_filled(
            r.center(),
            22.0,
            Color32::from_white_alpha((10.0 + h * 20.0) as u8),
        );
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(22.0),
            theme::TEXT_2.lerp_to_gamma(Color32::WHITE, h),
        );
        b.tip(tip).clicked()
    };
    out.remove = button(icons::X, tr!("queue-take-out"), !row.current, "remove");
    out.down = button(icons::CARET_DOWN, tr!("queue-move-down"), !row.last, "down");
    out.up = button(icons::CARET_UP, tr!("queue-move-up"), !row.first, "up");
    out.more = button(icons::DOTS_THREE, tr!("jf-details"), row.more, "more");
    let room = (x - pic.right() - 30.0).max(40.0);
    let line = |text: &str, font: egui::FontId, color: Color32| {
        let mut job = egui::text::LayoutJob::single_section(
            text.to_string(),
            egui::TextFormat::simple(font, color),
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        ui.fonts(|f| f.layout_job(job))
    };
    let title = line(row.title, theme::font(Weight::SemiBold, 18.0), theme::TEXT);
    let facts = line(row.facts, theme::font(Weight::Regular, 15.0), theme::TEXT_2);
    let left = pic.right() + 18.0;
    ui.painter()
        .galley(egui::pos2(left, rect.center().y - 24.0), title, theme::TEXT);
    ui.painter().galley(
        egui::pos2(left, rect.center().y + 3.0),
        facts,
        theme::TEXT_2,
    );
    out.open = resp.clicked() && !(out.more || out.up || out.down || out.remove);
    out
}
