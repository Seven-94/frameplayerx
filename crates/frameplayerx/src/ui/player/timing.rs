//! Moving sound or subtitles earlier or later.

use super::TrackAction;
use super::tracks::pill;
use crate::playback::{MAX_DELAY_MS, Timing, TrackKind};
use crate::ui::theme::Weight;
use crate::ui::widgets::{Kind, Tip};
use crate::ui::{Actions, icons, theme, widgets};
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};

/// Rows of a list that its timing, shown in its place, needs: one more
/// when its step keys take two rows.
pub(super) const TIMING_ROWS: usize = 3;
/// Between a list's edge and its timing: the card's margin and the
/// timing's own.
const TIMING_INSET: f32 = 4.0 + 14.0;
const STEP_GAP: f32 = 8.0;
/// Room each side of a step key's label.
const STEP_TEXT_PAD: f32 = 8.0;

/// The Timing button over a list: how far its track is moved, or why it
/// can't be. Returns whether it was pressed.
pub(super) fn timing_button(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    kind: TrackKind,
    open: Option<TrackKind>,
    compact: bool,
) -> bool {
    let why = match (pb.timing(kind), kind) {
        (Timing::Kept(_) | Timing::Download, _) => None,
        (Timing::InPicture, _) => Some(tr!("tracks-timing-in-picture")),
        (Timing::Nothing, TrackKind::Audio) => Some(tr!("tracks-no-audio")),
        (Timing::Nothing, TrackKind::Subtitles) => Some(tr!("tracks-timing-off")),
    };
    let delay = pb.delay_ms(kind);
    let label = match (delay, compact) {
        (0, true) => String::new(),
        (0, false) => tr!("tracks-timing").to_string(),
        _ => timing_text(delay),
    };
    let resp = ui
        .add_enabled_ui(why.is_none(), |ui| {
            pill(ui, icons::CLOCK, &label, delay != 0, open == Some(kind))
        })
        .inner;
    match why {
        Some(why) => {
            resp.tip(why);
            false
        }
        None if label.is_empty() => resp.tip(tr!("tracks-timing")).clicked(),
        None => resp.clicked(),
    }
}

/// The small and large step for `kind`, in milliseconds: sound out of step
/// with lips shows sooner than subtitles out of step.
fn timing_steps(kind: TrackKind) -> (i32, i32) {
    match kind {
        TrackKind::Audio => (50, 500),
        TrackKind::Subtitles => (100, 1000),
    }
}

/// Whether `kind`'s four step keys don't fit their labels in one row of a
/// list `width` wide, so they take two.
pub(super) fn steps_stacked(ctx: &egui::Context, kind: TrackKind, width: f32) -> bool {
    let (small, large) = timing_steps(kind);
    let widest = [-large, -small, small, large]
        .into_iter()
        .map(|step| {
            ctx.fonts(|f| {
                f.layout_no_wrap(step_text(step), step_font(), Color32::WHITE)
                    .size()
                    .x
            })
        })
        .fold(0.0, f32::max);
    let key = (width - 2.0 * TIMING_INSET - 3.0 * STEP_GAP) / 4.0;
    key < widest + 2.0 * STEP_TEXT_PAD
}

/// The playing track's timing in place of its list: its name, how far it
/// is moved, Reset, and a small and a large step each way, in one row or,
/// `stacked`, the earlier pair beside the later.
pub(super) fn timing_view(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    kind: TrackKind,
    title: &str,
    stacked: bool,
    actions: &mut Actions,
) {
    let (small, large) = timing_steps(kind);
    let delay = pb.delay_ms(kind);
    let earliest = pb.earliest_delay_ms(kind);
    let text = |s: &str, weight, size, color| {
        RichText::new(s)
            .font(theme::font(weight, size))
            .color(color)
    };
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            ui.horizontal(|ui| {
                let reset = widgets::button_width(ui, None, tr!("adjust-reset"))
                    + ui.spacing().item_spacing.x;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let width = ui.available_width() - reset;
                    let font = theme::font(Weight::Regular, 14.0);
                    widgets::title_line(ui, title, font, theme::TEXT_2, width);
                    let color = if delay == 0 {
                        theme::TEXT_3
                    } else {
                        theme::ACCENT_HOVER
                    };
                    ui.label(text(&timing_text(delay), Weight::SemiBold, 22.0, color));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(delay != 0, |ui| {
                            widgets::button(ui, None, tr!("adjust-reset"), Kind::Ghost)
                        })
                        .inner
                        .clicked()
                    {
                        actions.push(TrackAction::Timing(kind, None));
                    }
                });
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(STEP_GAP, 6.0);
                let mut key = |ui: &mut egui::Ui, width: f32, step: i32| {
                    let enabled = if step < 0 {
                        delay > earliest
                    } else {
                        delay < MAX_DELAY_MS
                    };
                    if ui
                        .add_enabled_ui(enabled, |ui| step_key(ui, width, &step_text(step)))
                        .inner
                        .clicked()
                    {
                        actions.push(TrackAction::Timing(kind, Some(step)));
                    }
                };
                let side = |s| text(s, Weight::Regular, 13.0, theme::TEXT_3);
                let earlier = tr!("tracks-timing-earlier-side");
                let later = tr!("tracks-timing-later-side");
                if stacked {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - STEP_GAP) / 2.0;
                        for (steps, label, align) in [
                            ([-large, -small], earlier, Align::Min),
                            ([large, small], later, Align::Max),
                        ] {
                            ui.vertical(|ui| {
                                ui.set_width(w);
                                for step in steps {
                                    key(ui, w, step);
                                }
                                ui.with_layout(Layout::top_down(align), |ui| {
                                    ui.label(side(label));
                                });
                            });
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 3.0 * STEP_GAP) / 4.0;
                        for step in [-large, -small, small, large] {
                            key(ui, w, step);
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(side(earlier));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(side(later));
                        });
                    });
                }
            });
        });
}

fn step_font() -> egui::FontId {
    theme::font(Weight::SemiBold, 15.0)
}

fn step_key(ui: &mut egui::Ui, width: f32, label: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let (face, fg) = widgets::key_face(ui, &resp, 12.0, false);
        ui.painter().text(
            face.center(),
            egui::Align2::CENTER_CENTER,
            label,
            step_font(),
            fg,
        );
    }
    resp
}

/// "0.3 s later", "1.25 s earlier", or "0 s".
fn timing_text(delay_ms: i32) -> String {
    let seconds = seconds(delay_ms.unsigned_abs());
    match delay_ms.signum() {
        1 => tr!("tracks-timing-later", seconds = seconds),
        -1 => tr!("tracks-timing-earlier", seconds = seconds),
        _ => tr!("tracks-timing-none").to_string(),
    }
}

fn step_text(step_ms: i32) -> String {
    let seconds = seconds(step_ms.unsigned_abs());
    if step_ms < 0 {
        tr!("tracks-timing-step-earlier", seconds = seconds)
    } else {
        tr!("tracks-timing-step-later", seconds = seconds)
    }
}

/// Milliseconds as seconds without trailing zeros: 0.05, 1.5, 2.
pub(super) fn seconds(ms: u32) -> String {
    let s = format!("{}.{:03}", ms / 1000, ms % 1000);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
