//! The control bar: what plays, the transport and the keys beside it.

use super::adjust::FORMAT_TAB;
use super::seek::{SeekHover, seek_row};
use super::tracks::tracks_label;
use super::{AdjustAction, PlayerAction};
use crate::ui::theme::Weight;
use crate::ui::widgets::Tip;
use crate::ui::{Action, Actions, QueueAction, UiState, View, depth, icons, theme, widgets};
use crate::wording::{display_title, format_short, video_codec};
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};
use fp_core::format::Projection;
use fp_media::PlayerState;

/// The floating transport bar: title and format, the seek bar, and three
/// groups of controls (browse and sound left, transport centred, view
/// right).
pub(crate) fn control_bar(
    ctx: &egui::Context,
    v: &mut View,
    picture_shown: bool,
) -> Option<SeekHover> {
    // The bar floats in its panel: the outer margin leaves room for its
    // shadow on the video.
    widgets::panel_slab(ctx, 28.0);
    let frame = egui::Frame::new()
        .outer_margin(widgets::SHADOW_ROOM)
        .inner_margin(egui::Margin::symmetric(BAR_MARGIN, 18));
    egui::CentralPanel::default()
        .frame(frame)
        .show(ctx, |ui| {
            let pb = v.playback?;
            title_row(
                ui,
                pb,
                v.state,
                v.actions,
                v.settings.hardware_decoding,
                v.settings.subtitle_language(),
            );
            ui.add_space(6.0);
            let hover = seek_row(
                ui,
                pb,
                v.state,
                v.actions,
                &mut v.settings.remaining_time,
                picture_shown,
            );
            ui.add_space(8.0);

            // Controls: three groups on one row, transport always centred.
            let (row, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 72.0), Sense::hover());
            let mut left = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            widgets::well(&mut left, |ui| {
                browse_and_sound(ui, pb, v.state, v.settings, v.actions);
            });
            transport(ui, row, pb, v.settings, v.queue, v.actions);
            let mut right = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            widgets::well(&mut right, |ui| {
                view_keys(
                    ui,
                    pb,
                    v.state,
                    v.settings,
                    v.passthrough_available,
                    v.actions,
                );
            });
            hover
        })
        .inner
}

/// The control bar's side margin; the audio and subtitles picker lines up
/// with the end of what is inside it.
pub const BAR_MARGIN: i8 = 28;

/// The format pill opens the adjust panel's Format tab (again closes it).
fn toggle_format_tab(state: &mut UiState) {
    let showing = state.adjust.open && state.adjust.tab == FORMAT_TAB;
    state.adjust.open = !showing;
    state.adjust.tab = FORMAT_TAB;
}

/// Title, status, format, and the audio and subtitles in use.
fn title_row(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut UiState,
    actions: &mut Actions,
    hardware_decoding: bool,
    language: &str,
) {
    ui.horizontal(|ui| {
        ui.set_height(30.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if format_pill(ui, &format_short(&pb.format))
                .tip(tr!("player-change-format"))
                .clicked()
            {
                toggle_format_tab(state);
            }
            if let Some(video) = pb.player.info().video_stream() {
                let st = pb.player.stats();
                let (badge_text, tooltip) = stream_info_labels(video, &st, hardware_decoding);
                stream_pill(ui, &badge_text, st.hardware).tip(&tooltip);
            }
            if tracks_pill(ui, &tracks_label(pb, language), state.tracks.open)
                .tip(tr!("player-tracks"))
                .clicked()
            {
                state.tracks.open = !state.tracks.open;
            }
            let notice = pb.notice.clone().or_else(|| pb.damage_notice());
            match (pb.player.error(), notice) {
                (Some(e), _) => {
                    warning_pill(ui, tr!("player-error-pill"), theme::ERROR, false)
                        .tip(&crate::errors::stopped(&e));
                }
                (None, Some(n)) if n.free_decoder && state.bar.freeing_decoder => {
                    warning_pill(ui, tr!("decoder-pill-freeing"), theme::WARN, false)
                        .tip(&n.detail);
                }
                (None, Some(n)) if n.free_decoder => {
                    if warning_pill(ui, &n.label, theme::WARN, true)
                        .tip(&n.detail)
                        .clicked()
                    {
                        actions.push(PlayerAction::FreeDecoder);
                    }
                }
                (None, Some(n)) => {
                    if warning_pill(ui, &n.label, theme::WARN, n.retry)
                        .tip(&n.detail)
                        .clicked()
                        && n.retry
                    {
                        actions.push(PlayerAction::RetryHardwareDecoder);
                    }
                }
                (None, None) => {}
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let buffering = pb.player.state() == PlayerState::Buffering;
                let room = ui.available_width() - if buffering { 28.0 } else { 0.0 };
                widgets::title_line(
                    ui,
                    &display_title(&pb.title),
                    theme::font(Weight::SemiBold, 21.0),
                    theme::TEXT,
                    room,
                );
                // Sized to fit the 30-point row: the default spinner
                // (44) grew the row, so every stutter bounced the seek
                // bar and buttons up and down.
                if buffering {
                    ui.add(egui::Spinner::new().size(20.0));
                }
            });
        });
    });
}

/// A warning on the title row: a symbol and a few words, the rest in its tip;
/// `selectable` when selecting it acts on the warning.
fn warning_pill(
    ui: &mut egui::Ui,
    label: &str,
    color: Color32,
    selectable: bool,
) -> egui::Response {
    let painter = ui.painter();
    let icon = painter.layout_no_wrap(icons::WARNING.to_string(), theme::icon(16.0), color);
    let text = painter.layout_no_wrap(
        label.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        color,
    );
    const GAP: f32 = 6.0;
    let width = icon.size().x + GAP + text.size().x;
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(width, text.size().y) + Vec2::new(20.0, 10.0),
        if selectable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let lit = pill_face(ui, &resp, false);
    // A selectable one brightens under the pointer, as buttons do.
    let shown = if selectable {
        color.lerp_to_gamma(Color32::WHITE, lit * 0.35)
    } else {
        color
    };
    let left = rect.center().x - width / 2.0;
    let top = |height: f32| rect.center().y - height / 2.0;
    let text_at = egui::pos2(left + icon.size().x + GAP, top(text.size().y));
    let icon_at = egui::pos2(left, top(icon.size().y));
    ui.painter()
        .galley_with_override_text_color(icon_at, icon, shown);
    ui.painter()
        .galley_with_override_text_color(text_at, text, shown);
    resp
}

/// Browse, Up next, Loop video, Autoplay, speed and sound.
fn browse_and_sound(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut UiState,
    settings: &crate::settings::Settings,
    actions: &mut Actions,
) {
    if widgets::key(ui, icons::SQUARES_FOUR, 52.0, false)
        .tip(tr!("player-browse"))
        .clicked()
    {
        actions.push(Action::ShowBrowser(true));
    }
    if widgets::key(ui, icons::QUEUE, 52.0, false)
        .tip(tr!("player-up-next"))
        .clicked()
    {
        actions.push(QueueAction::Show);
    }
    if widgets::key(ui, icons::REPEAT_ONCE, 52.0, settings.loop_video)
        .tip(tr!("player-loop-video"))
        .clicked()
    {
        actions.push(PlayerAction::ToggleLoop);
    }
    if widgets::key_nested(
        ui,
        icons::ARROW_CLOCKWISE,
        icons::PLAY,
        52.0,
        settings.autoplay,
    )
    .tip(tr!("player-autoplay"))
    .clicked()
    {
        actions.push(QueueAction::ToggleAutoplay);
    }
    let speed = pb.player.speed();
    if widgets::pill_key(ui, &fmt_speed(speed), (speed - 1.0).abs() > 1e-3)
        .tip(tr!("player-speed"))
        .clicked()
    {
        actions.push(PlayerAction::SetSpeed(next_speed(speed)));
    }
    let vol = pb.player.volume();
    let speaker = if vol <= 0.001 {
        icons::SPEAKER_X
    } else if vol < 0.5 {
        icons::SPEAKER_LOW
    } else {
        icons::SPEAKER_HIGH
    };
    let key = widgets::key(ui, speaker, 52.0, false);
    if key.clicked() {
        if vol <= 0.001 {
            actions.push(PlayerAction::SetVolume(
                state.bar.unmute_volume.take().unwrap_or(1.0),
            ));
        } else {
            state.bar.unmute_volume = Some(vol);
            actions.push(PlayerAction::SetVolume(0.0));
        }
    }
    volume_slider(ui, &key, vol, actions);
}

/// Seconds the volume slider stays after the ray leaves it and the
/// speaker key: time to cross from one to the other.
const VOLUME_LINGER: f64 = 0.4;

/// The volume slider, over the seek bar above the speaker `key`: shown
/// while the key or the slider is pointed at, or the slider is held. The
/// bar isn't redrawn every frame, so where the slider was decides as much
/// as when it was last pointed at.
fn volume_slider(ui: &egui::Ui, key: &egui::Response, vol: f32, actions: &mut Actions) {
    let ctx = ui.ctx();
    let id = key.id.with("volume");
    let (now, pointer, down) = ctx.input(|i| (i.time, i.pointer.hover_pos(), i.pointer.any_down()));
    let (seen, last, holding) = ctx.data(|d| {
        (
            d.get_temp::<f64>(id),
            d.get_temp::<egui::Rect>(id.with("rect")),
            d.get_temp::<bool>(id.with("held")).unwrap_or(false),
        )
    });
    let over = |r: egui::Rect| pointer.is_some_and(|p| r.expand(10.0).contains(p));
    let lingering = seen.is_some_and(|t| now - t <= VOLUME_LINGER);
    if !(key.hovered() || last.is_some_and(over) || (holding && down) || lingering) {
        // Closed: where it was no longer opens it.
        if last.is_some() {
            ctx.data_mut(|d| d.remove::<egui::Rect>(id.with("rect")));
        }
        return;
    }
    let mut held = false;
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(key.rect.center_top() - Vec2::new(0.0, 10.0))
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::SURFACE_3)
                .corner_radius(egui::CornerRadius::same(22))
                .inner_margin(egui::Margin::symmetric(14, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut v = vol;
                        let r = widgets::slider(ui, &mut v, 0.0..=1.5, 180.0);
                        if r.changed() {
                            actions.push(PlayerAction::SetVolume(v));
                        }
                        held = r.is_pointer_button_down_on();
                        ui.label(
                            RichText::new(format!("{:.0}%", v * 100.0))
                                .font(theme::font(Weight::SemiBold, 15.0))
                                .color(theme::TEXT_2),
                        );
                    });
                });
        });
    let rect = area.response.rect;
    held |= holding && down;
    ctx.data_mut(|d| {
        d.insert_temp(id.with("rect"), rect);
        d.insert_temp(id.with("held"), held);
        if key.hovered() || over(rect) || held {
            d.insert_temp(id, now);
        }
    });
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(VOLUME_LINGER));
}

/// Previous, rewind, play, forward and next, centred on the row.
fn transport(
    ui: &mut egui::Ui,
    row: egui::Rect,
    pb: &crate::playback::Playback,
    settings: &crate::settings::Settings,
    queue: &crate::playback::queue::Queue,
    actions: &mut Actions,
) {
    let (step, loops) = (settings.seek_step, settings.loop_playlist);
    let can_seek = pb.player.can_seek();
    let skip_key = |ui: &mut egui::Ui, secs: f64, tip: &str| {
        let key = ui
            .add_enabled_ui(can_seek, |ui| skip_button(ui, secs))
            .inner;
        let tip = if can_seek {
            tip
        } else {
            tr!("player-no-skipping")
        };
        key.tip(tip).clicked()
    };
    let paused = pb.player.is_paused() || pb.player.state() == PlayerState::Ended;
    let centre_w = 52.0 + 56.0 + 72.0 + 56.0 + 52.0 + 4.0 * 12.0;
    let centre = egui::Rect::from_center_size(row.center(), Vec2::new(centre_w, row.height()));
    let mut mid = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(centre)
            .layout(Layout::left_to_right(Align::Center)),
    );
    mid.spacing_mut().item_spacing.x = 12.0;
    queue_key(&mut mid, queue, -1, loops, actions);
    if skip_key(&mut mid, -step, tr!("player-rewind")) {
        actions.push(PlayerAction::SeekRelative(-step));
    }
    if play_button(&mut mid, paused)
        .tip(if paused {
            tr!("player-play")
        } else {
            tr!("player-pause")
        })
        .clicked()
    {
        actions.push(PlayerAction::TogglePause);
    }
    if skip_key(&mut mid, step, tr!("player-forward")) {
        actions.push(PlayerAction::SeekRelative(step));
    }
    queue_key(&mut mid, queue, 1, loops, actions);
}

/// The previous (`dir` -1) or next video in Up next, as the controller's
/// X and Y, round the list when it `loops`; dimmed when there is none that
/// way.
fn queue_key(
    ui: &mut egui::Ui,
    queue: &crate::playback::queue::Queue,
    dir: i32,
    loops: bool,
    actions: &mut Actions,
) {
    let to = queue.neighbour(dir, loops).and_then(|i| queue.items.get(i));
    let (icon, name) = if dir < 0 {
        (icons::SKIP_BACK, tr!("player-previous"))
    } else {
        (icons::SKIP_FORWARD, tr!("player-next"))
    };
    let tip = match to {
        Some(req) => {
            let title = display_title(&req.shown_title());
            tr!("player-step-to", step = name, title = title)
        }
        None if queue.items.len() < 2 => tr!("player-no-other-videos").into(),
        None if dir < 0 => tr!("player-first-video").into(),
        None => tr!("player-last-video").into(),
    };
    let key = ui
        .add_enabled_ui(to.is_some(), |ui| widgets::key(ui, icon, 52.0, false))
        .inner;
    if key.tip(&tip).clicked() {
        actions.push(QueueAction::Step(dir));
    }
}

/// Close, hide, room, follow (recenter with hands-free navigation),
/// bookmark and adjust.
fn view_keys(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    state: &mut UiState,
    settings: &crate::settings::Settings,
    passthrough_available: bool,
    actions: &mut Actions,
) {
    let passthrough = settings.passthrough;
    if widgets::key(ui, icons::X, 52.0, false)
        .tip(tr!("player-close"))
        .clicked()
    {
        actions.push(PlayerAction::Close);
    }
    if widgets::key(ui, icons::EYE_SLASH, 52.0, false)
        .tip(tr!("player-hide"))
        .clicked()
    {
        actions.push(Action::HideControls);
    }
    // Your room shows around a flat video's screen, or through a
    // side-by-side passthrough video's own mask.
    if passthrough_available {
        if pb.format.projection == Projection::Flat {
            if widgets::key(ui, icons::ARMCHAIR, 52.0, passthrough)
                .tip(tr!("player-room"))
                .clicked()
            {
                actions.push(Action::TogglePassthrough);
            }
        } else if let Some(f) = pb.mask_toggled()
            && widgets::key(ui, icons::ARMCHAIR, 52.0, pb.format.alpha_packed)
                .tip(tr!("player-room-mask"))
                .clicked()
        {
            actions.push(AdjustAction::SetFormat(Some(f)));
        }
    }
    // Pointing with the head, the panels stay put, so the way to bring
    // them in front is a recenter. Otherwise only a flat screen follows:
    // around 180°/360° video you look about.
    if settings.head_points() {
        if widgets::key(ui, icons::FRAME_CORNERS, 52.0, false)
            .tip(tr!("action-recenter"))
            .clicked()
        {
            actions.push(Action::Recenter);
        }
    } else if pb.format.projection == Projection::Flat
        && widgets::key(ui, icons::BED, 52.0, settings.follow)
            .tip(tr!("player-follow-tip"))
            .clicked()
    {
        actions.push(Action::ToggleFollow);
    }
    if widgets::key(ui, icons::BOOKMARK_SIMPLE, 52.0, false)
        .tip(tr!("player-bookmark"))
        .clicked()
    {
        actions.push(PlayerAction::AddBookmark);
    }
    if widgets::key(ui, icons::SLIDERS_HORIZONTAL, 52.0, state.adjust.open)
        .tip(tr!("player-adjust"))
        .clicked()
    {
        state.adjust.open = !state.adjust.open;
    }
}

const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

/// The next speed in [`SPEEDS`], wrapping round.
fn next_speed(speed: f64) -> f64 {
    SPEEDS
        .iter()
        .copied()
        .find(|s| *s > speed + 1e-3)
        .unwrap_or(SPEEDS[0])
}

fn fmt_speed(speed: f64) -> String {
    let s = format!("{speed:.2}");
    format!("{}×", s.trim_end_matches('0').trim_end_matches('.'))
}

/// A small raised pill naming the video's format.
fn format_pill(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        theme::TEXT_2,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(20.0, 10.0), Sense::click());
    let t = pill_face(ui, &resp, false);
    let fg = theme::TEXT_2.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// The raised body of a pill on the title row, lit while the pointer is
/// on it and blue while what it opens is `open`; returns how lit it is.
pub(super) fn pill_face(ui: &egui::Ui, resp: &egui::Response, open: bool) -> f32 {
    let t = ui
        .ctx()
        .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
    let s = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("open"), open, 0.12);
    let lit = |a: Color32, b: Color32, on: Color32| a.lerp_to_gamma(b, t).lerp_to_gamma(on, s);
    depth::raised(
        ui.painter(),
        resp.rect,
        8.0,
        depth::Raised {
            top: lit(
                Color32::from_rgb(46, 54, 65),
                Color32::from_rgb(62, 72, 86),
                Color32::from_rgb(31, 76, 114),
            ),
            bottom: lit(
                Color32::from_rgb(33, 40, 49),
                Color32::from_rgb(44, 52, 63),
                Color32::from_rgb(21, 52, 82),
            ),
            light: Color32::from_white_alpha(26),
            lift: 0.3,
            glow: None,
        },
    );
    t
}

/// What the pill names of a section, cut short when long: a long video
/// title or subtitle file name would leave no room for the rest.
pub(super) fn pill_value(value: &str) -> String {
    const MOST: usize = 16;
    if value.chars().count() <= MOST {
        return value.to_string();
    }
    let start: String = value.chars().take(MOST - 1).collect();
    format!("{}…", start.trim_end())
}

/// The pill naming the audio and subtitles in use, which opens the picker
/// above the bar.
fn tracks_pill(ui: &mut egui::Ui, label: &str, open: bool) -> egui::Response {
    // Its parts are cut short each (`pill_value`): this only guards the
    // title beside it.
    let g = widgets::one_line(
        ui.painter(),
        label.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        theme::TEXT,
        640.0,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(24.0, 10.0), Sense::click());
    pill_face(ui, &resp, open);
    let fg = if open {
        theme::ACCENT_HOVER
    } else {
        theme::TEXT
    };
    ui.painter()
        .galley_with_override_text_color(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// Short summary label and detailed tooltip for a video stream.
/// `hardware_on` is the hardware decoding setting.
pub(crate) fn stream_info_labels(
    v: &fp_media::StreamInfo,
    st: &fp_media::Stats,
    hardware_on: bool,
) -> (String, String) {
    let codec = video_codec(v);
    let hw = if st.hardware { "HW" } else { "SW" };
    let bits = if v.bit_depth > 8 {
        format!(" {}-bit", v.bit_depth)
    } else {
        String::new()
    };
    let badge_text = format!("{hw} · {codec}{bits}");

    let decoder = decoder_text(v, st, hardware_on);
    let chroma = v.chroma();
    let pixel = if v.pixel_format.is_empty() {
        format!("{}-bit {chroma}", v.bit_depth)
    } else {
        format!("{} ({}-bit {chroma})", v.pixel_format, v.bit_depth)
    };
    let (w, h) = v.shown_size();
    let size = if w < v.width {
        tr!("player-size-per-eye", width = w, height = h)
    } else {
        format!("{w}×{h}")
    };
    let fps = format!("{:.2}", v.fps);
    let tooltip = tr!(
        "player-stream-tip",
        decoder = decoder,
        format = format!("{codec} · {pixel}"),
        size = size,
        fps = fps
    );
    (badge_text, tooltip)
}

/// The decoder playing the video and, for software, why not hardware.
fn decoder_text(v: &fp_media::StreamInfo, st: &fp_media::Stats, hardware_on: bool) -> String {
    if st.hardware {
        tr!(
            "player-decoder-hardware",
            decoder = st.video_decoder.as_str()
        )
    } else {
        let why = crate::playback::software_reason(v, hardware_on, st.hardware_error.as_deref());
        tr!(
            "player-decoder-software",
            decoder = st.video_decoder.as_str(),
            why = why
        )
    }
}

/// A small raised pill naming the video stream format and decoder (HW / SW).
fn stream_pill(ui: &mut egui::Ui, text: &str, hardware: bool) -> egui::Response {
    let text_color = if hardware {
        theme::TEXT_2
    } else {
        theme::WARN.gamma_multiply(0.9)
    };
    let g = ui.painter().layout_no_wrap(
        text.to_string(),
        theme::font(Weight::SemiBold, 14.0),
        text_color,
    );
    let (rect, resp) = ui.allocate_exact_size(g.size() + Vec2::new(20.0, 10.0), Sense::hover());
    let t = pill_face(ui, &resp, false);
    let fg = text_color.lerp_to_gamma(theme::TEXT, t);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

/// The big round play / pause button: a glossy accent dome that glows on
/// the bar.
fn play_button(ui: &mut egui::Ui, paused: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let t = ui
            .ctx()
            .animate_bool_with_time(resp.id, resp.hovered(), 0.12);
        let down = resp.is_pointer_button_down_on();
        let r = 34.0 + t * 2.0 - if down { 2.0 } else { 0.0 };
        let c = rect.center() + Vec2::new(0.0, if down { 0.5 } else { -t });
        let dome = egui::Rect::from_center_size(c, Vec2::splat(r * 2.0));
        let lit = |a: Color32, b: Color32| a.lerp_to_gamma(b, t);
        depth::raised(
            ui.painter(),
            dome,
            r,
            depth::Raised {
                top: lit(
                    Color32::from_rgb(104, 198, 255),
                    Color32::from_rgb(140, 214, 255),
                ),
                bottom: lit(
                    Color32::from_rgb(14, 106, 190),
                    Color32::from_rgb(22, 128, 222),
                ),
                light: Color32::from_white_alpha(150),
                lift: if down { 0.3 } else { 0.9 },
                glow: Some(theme::ACCENT.gamma_multiply(0.45 + 0.25 * t)),
            },
        );
        if paused {
            widgets::play_mark(ui.painter(), c, 28.0, Color32::WHITE);
        } else {
            widgets::pause_mark(ui.painter(), c, 26.0, Color32::WHITE);
        }
    }
    resp
}

/// Seek back or forward by `secs`: a raised key with a circular arrow and
/// the seconds in it.
fn skip_button(ui: &mut egui::Ui, secs: f64) -> egui::Response {
    let icon = if secs < 0.0 {
        icons::ARROW_COUNTER_CLOCKWISE
    } else {
        icons::ARROW_CLOCKWISE
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let (face, fg) = widgets::key_face(ui, &resp, 56.0, false);
        let c = face.center();
        let p = ui.painter();
        p.text(c, egui::Align2::CENTER_CENTER, icon, theme::icon(32.0), fg);
        p.text(
            c + Vec2::new(0.0, 1.0),
            egui::Align2::CENTER_CENTER,
            format!("{}", secs.abs().round() as i64),
            theme::font(Weight::Bold, 10.0),
            fg,
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_cuts_each_long_name_short() {
        assert_eq!(pill_value("Black and white"), "Black and white");
        assert_eq!(pill_value("Angle 1: The whole stage"), "Angle 1: The wh…");
        assert_eq!(pill_value("Film in two and a half"), "Film in two and…");
    }
}
