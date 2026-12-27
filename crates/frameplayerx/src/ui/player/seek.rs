//! The seek bar, with the times at its ends.

use super::PlayerAction;
use super::bar::pill_face;
use crate::ui::theme::Weight;
use crate::ui::widgets::Tip;
use crate::ui::{Actions, UiState, depth, theme, widgets};
use crate::wording::fmt_time;
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};

/// A point being previewed on the timeline, in bar-local coordinates.
pub(crate) struct SeekHover {
    pub time: f64,
    pub x: f32,
    pub label: String,
}

/// Times either side of the seek bar: the position, and the video's length
/// or with `remaining` how much is left, which pressing swaps.
pub(super) fn seek_row(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut UiState,
    actions: &mut Actions,
    remaining: &mut bool,
    picture_shown: bool,
) -> Option<SeekHover> {
    let duration = pb.player.duration();
    let position = state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let font = theme::font(Weight::Medium, 16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let time = |ui: &mut egui::Ui, t: f64, align: Align| {
            ui.allocate_ui_with_layout(
                Vec2::new(68.0, 36.0),
                Layout::left_to_right(Align::Center).with_main_align(align),
                |ui| {
                    ui.label(
                        RichText::new(fmt_time(t))
                            .font(font.clone())
                            .color(theme::TEXT_2),
                    )
                },
            );
        };
        time(ui, position, Align::Min);
        if !(duration.is_finite() && duration > 0.0) {
            let w = ui.available_width();
            return seek_bar(ui, w, state, pb, actions, picture_shown);
        }
        let length = fmt_time(duration);
        let left = format!("\u{2212}{}", fmt_time(duration - position));
        // As wide as the time left at its widest, so neither counting down
        // nor swapping moves the seek bar.
        let pill = (widest_time(ui, &left, &font) + 20.0).max(68.0);
        let w = ui.available_width() - pill - 14.0;
        let hover = seek_bar(ui, w, state, pb, actions, picture_shown);
        let (text, tip) = if *remaining {
            (left, tr!("player-duration-tip", time = length))
        } else {
            let left = fmt_time(duration - position);
            (length, tr!("player-remaining-tip", time = left))
        };
        if time_pill(ui, &text, &font, pill).tip(&tip).clicked() {
            *remaining = !*remaining;
        }
        hover
    })
    .inner
}

/// How wide `text` gets in `font` with any digits in place of its own.
fn widest_time(ui: &egui::Ui, text: &str, font: &egui::FontId) -> f32 {
    ui.fonts(|f| {
        let digit = ('0'..='9')
            .map(|c| f.glyph_width(font, c))
            .fold(0.0, f32::max);
        text.chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    digit
                } else {
                    f.glyph_width(font, c)
                }
            })
            .sum()
    })
}

/// A time on a pill `width` wide that lights when pointed at, like the
/// title row's.
fn time_pill(ui: &mut egui::Ui, text: &str, font: &egui::FontId, width: f32) -> egui::Response {
    let g = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), theme::TEXT_2);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, g.size().y + 10.0), Sense::click());
    let t = pill_face(ui, &resp, false);
    let fg = theme::TEXT_2.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

fn seek_bar(
    ui: &mut egui::Ui,
    width: f32,
    state: &mut UiState,
    pb: &crate::playback::Playback,
    actions: &mut Actions,
    picture_shown: bool,
) -> Option<SeekHover> {
    let known = pb.player.duration();
    let duration = known.max(0.001);
    // Of no known length, it has nowhere to point at.
    let seeks = pb.player.can_seek() && known > 0.0;
    let sense = if seeks {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 36.0), sense);
    // The held thumbstick is moving along it.
    let by_stick = state.bar.scrub.is_some() && !resp.dragged();
    let active = seeks && (resp.hovered() || resp.dragged() || by_stick);
    let t = ui.ctx().animate_bool_with_time(resp.id, active, 0.12);
    let painter = ui.painter();
    let h = 8.0 + t * 4.0;
    let track = egui::Rect::from_center_size(rect.center(), Vec2::new(rect.width(), h));
    let round = egui::CornerRadius::same((h / 2.0) as u8);
    depth::sunken(painter, track, h / 2.0, widgets::WELL);
    // Haptic heatmap just above the track.
    if let Some(hm) = &pb.heatmap {
        let n = hm.colors.len().max(1) as f32;
        let w = track.width() / n;
        for (i, c) in hm.colors.iter().enumerate() {
            let x = track.left() + i as f32 * w;
            let r = egui::Rect::from_min_max(
                egui::pos2(x, track.top() - 7.0),
                egui::pos2(x + w + 0.5, track.top() - 3.0),
            );
            painter.rect_filled(r, 0.0, Color32::from_rgb(c[0], c[1], c[2]));
        }
    }
    let pos = state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let frac = if known > 0.0 {
        (pos / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let to_x = |f: f32| track.left() + track.width() * f;
    // Where the pointer settled on the bar, kept while it only trembles
    // there: the time, the preview and a click show and go there. The dot
    // itself stays on the ray. A drag follows the pointer.
    let held_id = resp.id.with("held");
    let held = match resp.hover_pos().filter(|_| seeks && !resp.dragged()) {
        Some(p) => {
            let x = p.x.clamp(track.left(), track.right());
            let held = held_point(ui.data(|d| d.get_temp::<f32>(held_id)), x);
            ui.data_mut(|d| d.insert_temp(held_id, held));
            Some(held)
        }
        None => {
            ui.data_mut(|d| d.remove::<f32>(held_id));
            None
        }
    };
    // Where the pointer would seek to, previewed in a lighter tone.
    if let Some(hx) = held
        && hx > to_x(frac)
    {
        let ahead = egui::Rect::from_min_max(
            egui::pos2(to_x(frac), track.top()),
            egui::pos2(hx, track.bottom()),
        );
        painter.rect_filled(ahead, round, Color32::from_white_alpha(40));
    }
    let done = egui::Rect::from_min_max(track.min, egui::pos2(to_x(frac), track.bottom()));
    widgets::rail_fill(painter, track, done);
    for m in &pb.markers {
        let x = to_x((m.time / duration).clamp(0.0, 1.0) as f32);
        painter.circle_filled(egui::pos2(x, track.center().y), 3.0, theme::WARN);
    }
    // The part that repeats, under the track.
    if let Some((start, end)) = pb.part.range(duration) {
        let x = |t: f64| to_x((t / duration).clamp(0.0, 1.0) as f32);
        let part = egui::Rect::from_min_max(
            egui::pos2(x(start), track.bottom() + 4.0),
            egui::pos2(x(end).max(x(start) + 3.0), track.bottom() + 7.0),
        );
        painter.rect_filled(part, egui::CornerRadius::same(1), theme::ACCENT_HOVER);
    }
    if !seeks {
        if !pb.player.can_seek() {
            resp.tip(tr!("player-no-skipping"));
        }
        return None;
    }
    let knob = egui::pos2(to_x(frac), track.center().y);
    widgets::knob(painter, knob, 8.0 + t * 4.0);

    let to_time = |x: f32| ((x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * duration;
    let shown = if resp.dragged() {
        resp.interact_pointer_pos().map(|p| p.x)
    } else if by_stick {
        Some(to_x(frac))
    } else {
        held
    };
    let hover = shown.map(|x| {
        let tm = to_time(x);
        let marker = pb.markers.iter().find(|m| {
            ((m.time / duration) as f32 * track.width() - (x - track.left())).abs() < 8.0
        });
        let label = match marker {
            Some(m) => format!("{} · {}", fmt_time(tm), m.name),
            None => fmt_time(tm),
        };
        if !picture_shown {
            // A bubble above the track, on the panel's top layer. A marker's
            // name can be longer than the bar is wide.
            let room = ui.max_rect();
            let g = widgets::one_line(
                ui.painter(),
                label.clone(),
                theme::font(Weight::SemiBold, 15.0),
                theme::BG,
                room.width() - 16.0,
            );
            let size = g.size() + Vec2::new(16.0, 8.0);
            let left = widgets::fit(x - size.x / 2.0, size.x, room.left(), room.right());
            let bubble =
                egui::Rect::from_min_size(egui::pos2(left, track.top() - size.y - 10.0), size);
            let top = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("seek-time"),
            ));
            top.rect_filled(bubble, egui::CornerRadius::same(8), theme::TEXT);
            top.galley(bubble.min + Vec2::new(8.0, 4.0), g, theme::BG);
        }
        SeekHover { time: tm, x, label }
    });
    if resp.dragged()
        && let Some(p) = resp.interact_pointer_pos()
    {
        state.bar.scrub = Some(to_time(p.x));
    }
    // A click seeks to what the bar showed as it was pressed: by the
    // let-go the ray has moved on a little, which along this bar could be
    // minutes.
    let pressed_at = resp.id.with("pressed-at");
    if resp.is_pointer_button_down_on()
        && ui.data(|d| d.get_temp::<f32>(pressed_at)).is_none()
        && let Some(x) = held.or_else(|| ui.input(|i| i.pointer.press_origin()).map(|p| p.x))
    {
        ui.data_mut(|d| d.insert_temp(pressed_at, x));
    }
    if resp.drag_stopped() {
        if let Some(t) = state.bar.scrub.take() {
            actions.push(PlayerAction::Seek(t));
        }
    } else if resp.clicked()
        && let Some(x) = ui
            .data(|d| d.get_temp::<f32>(pressed_at))
            .or(resp.interact_pointer_pos().map(|p| p.x))
    {
        // Snap to a marker when clicking right on it.
        let t = to_time(x);
        let snap = pb
            .markers
            .iter()
            .map(|m| m.time)
            .find(|m| ((m - t) / duration).abs() * (track.width() as f64) < 8.0);
        actions.push(PlayerAction::Seek(snap.unwrap_or(t)));
    }
    if !resp.is_pointer_button_down_on() {
        ui.data_mut(|d| d.remove::<f32>(pressed_at));
    }
    hover
}

/// How far, in points, the pointer may wander along the seek bar and leave
/// what it shows where it settled: a hand held still trembles a few points
/// (a trigger pull tips the ray about 15), a deliberate move goes past it at
/// once.
const SEEK_HOLD: f32 = 12.0;

/// Where the seek bar shows the pointer at `x`, having last shown it at
/// `held`: still there while the pointer stays within [`SEEK_HOLD`] of it.
fn held_point(held: Option<f32>, x: f32) -> f32 {
    held.filter(|h| (h - x).abs() <= SEEK_HOLD).unwrap_or(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seek_bar_holds_where_a_trembling_pointer_settled_and_follows_a_move() {
        let mut held = None;
        let mut shown = Vec::new();
        // Settles at 400, trembles there, then moves on deliberately.
        for x in [400.0, 404.0, 396.0, 409.0, 391.0, 430.0, 433.0, 460.0] {
            let at = held_point(held, x);
            held = Some(at);
            shown.push(at);
        }
        assert_eq!(
            shown,
            [400.0, 400.0, 400.0, 400.0, 400.0, 430.0, 430.0, 460.0]
        );
    }
}
