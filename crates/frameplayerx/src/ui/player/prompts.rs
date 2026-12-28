//! What comes up by itself: the skip and Up next cards, a cast to answer, the
//! messages, the clock, and the key that wakes the bar.

use super::PlayerAction;
use crate::ui::theme::Weight;
use crate::ui::widgets::Kind;
use crate::ui::{Action, QueueAction, RemoteAction, UiState, View, icons, theme, widgets};
use crate::wording::display_title;
use egui::{Color32, RichText, Sense, Vec2};

/// The Show controls key, points.
const WAKE_KEY: Vec2 = Vec2::new(320.0, 80.0);

/// Show controls, where the hidden control bar was: with hands-free
/// navigation there's no trigger to bring it back. The panel round the key is
/// clear, there for the dot to show on while the head brings it to the key.
pub fn wake_panel(ctx: &egui::Context, v: &mut View) {
    let frame = egui::Frame::NONE;
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let key = egui::Rect::from_center_size(ui.max_rect().center(), WAKE_KEY);
        let resp = ui.interact(key, ui.id().with("show-controls"), Sense::click());
        // Faint until the dot is on it.
        let on = ui.ctx().animate_bool(resp.id.with("on"), resp.hovered());
        ui.set_opacity(egui::lerp(0.4..=1.0, on));
        let (face, fg) = widgets::key_face(ui, &resp, 24.0, false);
        ui.painter().text(
            face.center(),
            egui::Align2::CENTER_CENTER,
            tr!("player-show-controls"),
            theme::font(Weight::SemiBold, 22.0),
            fg,
        );
        if resp.clicked() {
            v.actions.push(Action::ShowControls);
        }
    });
}

/// A device that wants to cast for the first time.
#[derive(Clone, Debug)]
pub struct CastAsk {
    pub media: fp_remote::CastMedia,
    /// What it wants to play.
    pub title: String,
    /// Its address on the network.
    pub address: String,
    pub since: std::time::Instant,
}

/// Asks whether a new device may cast: on the library panel, or over the
/// video that plays. Returns what it drew.
pub fn cast_ask(
    ctx: &egui::Context,
    v: &mut View,
    corner: egui::Align2,
    offset: Vec2,
) -> Option<egui::Rect> {
    use fp_remote::CastAnswer;
    let ask = v.state.bar.cast_ask.as_ref()?;
    let area = egui::Area::new(egui::Id::new("cast-ask"))
        .order(egui::Order::Foreground)
        .anchor(corner, offset)
        .show(ctx, |ui| {
            card(ui, |ui| {
                ui.set_width(CAST_ASK_WIDTH);
                ui.label(
                    RichText::new(tr!("cast-ask", address = ask.address.as_str()))
                        .font(theme::font(Weight::Medium, 16.0))
                        .color(theme::TEXT_2),
                );
                widgets::title_line(
                    ui,
                    &display_title(&ask.title),
                    theme::font(Weight::SemiBold, 22.0),
                    theme::TEXT,
                    CAST_ASK_WIDTH,
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let allow = widgets::button(
                        ui,
                        Some(icons::CHECK),
                        tr!("cast-ask-allow"),
                        Kind::Primary,
                    );
                    if allow.clicked() {
                        v.actions.push(RemoteAction::AnswerCast(CastAnswer::Allow));
                    }
                    let refuse = widgets::button(ui, None, tr!("cast-ask-refuse"), Kind::Secondary);
                    if refuse.clicked() {
                        v.actions.push(RemoteAction::AnswerCast(CastAnswer::Refuse));
                    }
                });
            });
        });
    Some(area.response.rect)
}

/// The width of its words and buttons, in points.
const CAST_ASK_WIDTH: f32 = 420.0;

/// A card over a video or the library.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(theme::SURFACE_3)
        .corner_radius(20)
        .inner_margin(egui::Margin::same(18))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(150),
        })
        .show(ui, add);
}

/// Skip intro, Skip recap or Skip credits, or the Up next card in the last
/// credits, at the panel's bottom right; a device that asks to cast goes
/// first. Returns what it drew, which alone takes the rays.
pub fn skip_panel(ctx: &egui::Context, v: &mut View) -> Option<egui::Rect> {
    use crate::playback::skips::Offer;
    use fp_core::source::SegmentKind;
    let room = widgets::SHADOW_ROOM;
    let corner = Vec2::new(-f32::from(room.right), -f32::from(room.bottom));
    if v.state.bar.cast_ask.is_some() {
        return cast_ask(ctx, v, egui::Align2::RIGHT_BOTTOM, corner);
    }
    let (offer, next) = v.state.bar.skip.clone()?;
    let area = egui::Area::new(egui::Id::new("skip"))
        .anchor(egui::Align2::RIGHT_BOTTOM, corner)
        .show(ctx, |ui| match offer {
            Offer::Skip { kind, to } => {
                let label = match kind {
                    SegmentKind::Intro => tr!("player-skip-intro"),
                    SegmentKind::Recap => tr!("player-skip-recap"),
                    SegmentKind::Credits => tr!("player-skip-credits"),
                };
                let skip = widgets::button_sized(
                    ui,
                    Some(icons::SKIP_FORWARD),
                    label,
                    Kind::Primary,
                    56.0,
                );
                if skip.clicked() {
                    v.actions.push(PlayerAction::Seek(to));
                }
            }
            Offer::UpNext { left } => {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        let (pic, _) = ui.allocate_exact_size(UP_NEXT_PICTURE, Sense::hover());
                        let picture = next.as_ref().and_then(|n| n.picture.as_deref());
                        crate::ui::page::picture(ui, v.thumbs, picture, pic, 12, icons::FILM_STRIP);
                        ui.vertical(|ui| {
                            ui.set_width(UP_NEXT_WIDTH);
                            let heading = match left {
                                Some(s) => format!(
                                    "{} · {}",
                                    tr!("player-up-next"),
                                    tr!("player-up-next-in", seconds = (s as i64))
                                ),
                                None => tr!("player-up-next").to_string(),
                            };
                            ui.label(
                                RichText::new(heading)
                                    .font(theme::font(Weight::Medium, 16.0))
                                    .color(theme::TEXT_2),
                            );
                            if let Some(n) = &next {
                                widgets::title_line(
                                    ui,
                                    &n.title,
                                    theme::font(Weight::SemiBold, 22.0),
                                    theme::TEXT,
                                    UP_NEXT_WIDTH,
                                );
                            }
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let play = widgets::button(
                                    ui,
                                    Some(icons::PLAY),
                                    tr!("player-play-now"),
                                    Kind::Primary,
                                );
                                if play.clicked() {
                                    v.actions.push(QueueAction::PlayAfterCredits);
                                }
                                let hide =
                                    widgets::button(ui, None, tr!("player-hide"), Kind::Secondary);
                                if hide.clicked() {
                                    v.actions.push(PlayerAction::HideSkip);
                                }
                            });
                        });
                    });
                });
            }
        });
    Some(area.response.rect)
}

/// The episode the Up next card offers.
#[derive(Clone, Debug, PartialEq)]
pub struct NextUp {
    pub title: String,
    /// The server's picture of it.
    pub picture: Option<String>,
}

/// The width of the Up next card's words and buttons, in points.
const UP_NEXT_WIDTH: f32 = 300.0;
/// The Up next card's picture, beside its words, in points.
const UP_NEXT_PICTURE: Vec2 = Vec2::new(192.0, 108.0);

/// The latest toast, on its own panel over the video.
pub fn toast_panel(ctx: &egui::Context, v: &mut View) {
    show_toast(ctx, v.state);
}

fn show_toast(ctx: &egui::Context, state: &UiState) {
    if state.bar.skipping_damaged {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            ui.add(egui::Spinner::new().size(20.0));
            ui.label(
                RichText::new(tr!("player-skipping-damaged"))
                    .font(theme::font(Weight::Medium, 18.0))
                    .color(theme::TEXT),
            );
        });
    } else if let Some(title) = &state.opening.title {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            ui.add(egui::Spinner::new().size(20.0));
            let title = display_title(title);
            widgets::toast_text(ui, &state.opening.text(&title));
        });
    } else if let Some((text, _)) = &state.toast {
        widgets::status_pill(ctx, egui::Align2::CENTER_CENTER, Vec2::ZERO, |ui| {
            widgets::toast_line(ui, text);
        });
    }
}

/// Seconds until the video playing ends at its `speed`; none when it
/// doesn't end, looping or of no known length.
fn seconds_to_end(duration: f64, position: f64, speed: f64, looping: bool) -> Option<f64> {
    (!looping && duration.is_finite() && duration > 0.0)
        .then(|| (duration - position).max(0.0) / speed.max(0.01))
}

/// The time of day, while the video has an end when it ends, and the
/// battery: a pill on its own panel above the control bar's left end.
pub fn clock_panel(ctx: &egui::Context, v: &mut View) {
    let Some(pb) = v.playback else {
        return;
    };
    let now = fp_core::time::unix_now();
    let position = v.state.bar.scrub.unwrap_or_else(|| pb.player.position());
    let text = match seconds_to_end(
        pb.player.duration(),
        position,
        pb.player.speed(),
        v.settings.loop_video || pb.repeats_part(),
    ) {
        Some(left) => tr!(
            "player-clock-end",
            now = crate::platform::clock::time_at(now),
            end = crate::platform::clock::time_at(now + left.round() as i64)
        ),
        None => crate::platform::clock::time_at(now),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("clock"),
    ));
    let g = painter.layout_no_wrap(text, theme::font(Weight::SemiBold, 16.0), theme::TEXT_2);
    let battery = v.battery.map(|b| {
        let (icon, color) = widgets::battery_icon(b);
        (
            painter.layout_no_wrap(icon.to_string(), theme::icon(20.0), color),
            color,
        )
    });
    const GAP: f32 = 10.0;
    let width = g.size().x + battery.as_ref().map_or(0.0, |(b, _)| GAP + b.size().x);
    let screen = ctx.screen_rect();
    let size = Vec2::new(width + 32.0, CLOCK_HEIGHT);
    let rect = egui::Rect::from_min_size(
        egui::pos2(
            screen.left() + widgets::SHADOW_ROOM.left as f32,
            screen.bottom() - CLOCK_GAP - size.y,
        ),
        size,
    );
    widgets::slab(ctx, rect, size.y / 2.0);
    let left = rect.center().x - width / 2.0;
    let text_w = g.size().x;
    painter.galley(
        egui::pos2(left, rect.center().y - g.size().y / 2.0),
        g,
        theme::TEXT_2,
    );
    if let Some((b, color)) = battery {
        let at = egui::pos2(left + text_w + GAP, rect.center().y - b.size().y / 2.0);
        painter.galley(at, b, color);
    }
}

/// The clock's height in points.
pub const CLOCK_HEIGHT: f32 = 38.0;
/// Points between the clock and the control bar: its panel's bottom edge is
/// the bar's top.
pub const CLOCK_GAP: f32 = 8.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_time_follows_the_speed_and_not_a_looping_video() {
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.0, false), Some(4800.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.5, false), Some(3200.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 2.0, false), Some(2400.0));
        // Scrubbed past the end, or ended.
        assert_eq!(seconds_to_end(6000.0, 6010.0, 1.0, false), Some(0.0));
        assert_eq!(seconds_to_end(6000.0, 1200.0, 1.0, true), None);
        assert_eq!(seconds_to_end(0.0, 0.0, 1.0, false), None);
        assert_eq!(seconds_to_end(f64::NAN, 0.0, 1.0, false), None);
    }

    fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::epaint::Shape::Vec(v) => {
                for s in v {
                    collect_texts(s, out);
                }
            }
            _ => {}
        }
    }

    fn rendered_toast_texts(state: &UiState) -> Vec<String> {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        // Anchored `Area`s need a first sizing pass before emitting text shapes.
        let _ = ctx.run(input(), |ctx| show_toast(ctx, state));
        let out = ctx.run(input(), |ctx| show_toast(ctx, state));
        let mut texts = Vec::new();
        for cs in &out.shapes {
            collect_texts(&cs.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn the_skipping_damaged_message_shows_only_while_jumping() {
        let mut state = UiState::default();
        assert!(rendered_toast_texts(&state).is_empty());

        state.bar.skipping_damaged = true;
        state.toast("Old toast");
        let while_jumping = rendered_toast_texts(&state);
        assert!(
            while_jumping
                .iter()
                .any(|t| t == tr!("player-skipping-damaged")),
            "expected live skipping message, got {while_jumping:?}"
        );

        // Done, it says nothing more: the control bar's notice counts it.
        state.bar.skipping_damaged = false;
        let after = rendered_toast_texts(&state);
        assert!(
            !after.iter().any(|t| t == tr!("player-skipping-damaged")),
            "got {after:?}"
        );
    }
}
