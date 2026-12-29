//! What is round the video: the background, the cinema and its seat, and the
//! screen's light.

use super::picture::colour_picker;
use crate::ui::theme::Weight;
use crate::ui::widgets::Tip;
use crate::ui::{icons, theme, widgets};
use egui::{RichText, Vec2};
use fp_core::view::{BackgroundEnvironment, ViewSettings};
use fp_render::CinemaRoom;

/// Background colours offered as one tap.
fn backgrounds() -> [(&'static str, [f32; 3]); 4] {
    [
        (tr!("background-black"), [0.0, 0.0, 0.0]),
        (tr!("background-dark-grey"), fp_core::view::BACKGROUND),
        (tr!("background-grey"), [0.25, 0.25, 0.25]),
        (tr!("background-navy"), [0.04, 0.06, 0.16]),
    ]
}

/// The background chips: the rooms built into this player, and for a
/// single video, following Settings › Environment.
fn environment_picker(
    ui: &mut egui::Ui,
    selected: BackgroundEnvironment,
    per_video: bool,
) -> Option<BackgroundEnvironment> {
    use BackgroundEnvironment::*;
    let choices = [
        (UseGlobal, tr!("background-use-global"), per_video),
        (Aurora, tr!("background-aurora"), true),
        (Colour, tr!("background-colour"), true),
        (
            Classic,
            tr!("background-classic"),
            CinemaRoom::Classic.is_available(),
        ),
        (
            Luxe,
            tr!("background-luxe"),
            CinemaRoom::Luxe.is_available(),
        ),
        (
            Grand,
            tr!("background-grand"),
            CinemaRoom::Grand.is_available(),
        ),
        (Den, tr!("background-den"), CinemaRoom::Den.is_available()),
        (
            Park,
            tr!("background-park"),
            CinemaRoom::Park.is_available(),
        ),
    ];
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for (environment, label, offered) in choices {
            if offered && widgets::chip(ui, label, selected == environment).clicked() {
                picked = Some(environment);
            }
        }
    });
    picked
}

/// The background videos start with: the aurora, a colour, or a cinema room
/// when this build has one.
pub(crate) fn global_background(ui: &mut egui::Ui, settings: &mut crate::settings::Settings) {
    if let Some(environment) = environment_picker(ui, settings.environment(), false) {
        settings.set_environment(environment);
    }
    if settings.environment() == BackgroundEnvironment::Aurora {
        ui.label(RichText::new(tr!("background-aurora-desc")).color(theme::TEXT_3));
        ui.add_space(6.0);
        screen_glow(ui, &mut settings.screen_glow);
        // A colour is still round the videos that aren't flat.
        ui.add_space(6.0);
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-others-desc"),
        );
    } else if let Some(room) = crate::playback::room_for(settings.environment()) {
        ui.label(RichText::new(tr!("background-room-desc")).color(theme::TEXT_3));
        let seat = Seat {
            row: settings.cinema_row(room),
            row_default: crate::settings::default_row(room),
            curvature: settings.cinema_curvature(),
            curvature_default: 0.0,
            size: settings.screen_size(),
            distance: settings.seat_distance(),
            distance_default: None,
        };
        let pick = seat_sliders(ui, room, seat);
        if let Some(row) = pick.row {
            settings.set_cinema_row(room, row);
        }
        if let Some(curvature) = pick.curvature {
            settings.set_cinema_curvature(curvature);
        }
        if let Some(size) = pick.size {
            settings.set_screen_size(size);
        }
        if let Some(metres) = pick.distance {
            settings.set_seat_distance(metres);
        }
        // The colour is still round the menus and the videos that aren't flat.
        ui.add_space(6.0);
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-menus-desc"),
        );
    } else {
        background_controls(
            ui,
            &mut settings.default_view.background,
            tr!("settings-background-desc"),
        );
        ui.add_space(6.0);
        screen_glow(ui, &mut settings.screen_glow);
    }
}

/// The glow round a flat screen on a colour background for every video that
/// follows Settings › Environment.
fn screen_glow(ui: &mut egui::Ui, glow: &mut crate::settings::ScreenGlow) {
    let mut view = ViewSettings::default();
    let d = crate::settings::ScreenGlow::default();
    glow_rows(ui, &mut view, glow, &d, false);
    *glow = crate::settings::ScreenGlow {
        on: view.screen_glow.unwrap_or(glow.on),
        brightness: view.glow_brightness.unwrap_or(glow.brightness),
        spread: view.glow_spread.unwrap_or(glow.spread),
    };
}

/// Screen glow's switch and, while it is on, its brightness and spread in
/// percent of their most: `view`'s own values, else `shown`'s, which the
/// sliders reset to `defaults`. With `own`, a button beside the switch puts
/// the video back on Settings' glow.
fn glow_rows(
    ui: &mut egui::Ui,
    view: &mut ViewSettings,
    shown: &crate::settings::ScreenGlow,
    defaults: &crate::settings::ScreenGlow,
    own: bool,
) {
    let mut on = view.screen_glow.unwrap_or(shown.on);
    widgets::rows(ui, |r| {
        r.row(
            tr!("settings-screen-glow"),
            Some(tr!("settings-screen-glow-desc")),
            |ui| {
                let set = view.screen_glow.is_some()
                    || view.glow_brightness.is_some()
                    || view.glow_spread.is_some();
                if own
                    && set
                    && widgets::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, 40.0, false)
                        .tip(tr!("adjust-reset"))
                        .clicked()
                {
                    (view.screen_glow, view.glow_brightness, view.glow_spread) = (None, None, None);
                    on = shown.on;
                }
                if widgets::switch(ui, &mut on).changed() {
                    view.screen_glow = Some(on);
                }
            },
        );
        if on {
            for (title, value, current, default) in [
                (
                    tr!("settings-glow-brightness"),
                    &mut view.glow_brightness,
                    shown.brightness,
                    defaults.brightness,
                ),
                (
                    tr!("settings-glow-spread"),
                    &mut view.glow_spread,
                    shown.spread,
                    defaults.spread,
                ),
            ] {
                let mut percent = value.unwrap_or(current) * 100.0;
                if r.slider(
                    title,
                    None,
                    &mut percent,
                    10.0..=100.0,
                    default * 100.0,
                    "%",
                    0,
                ) {
                    *value = Some(percent / 100.0);
                }
            }
        }
    });
}

/// How much darker your room gets round a flat video while it plays.
pub(crate) fn dim_room(r: &mut widgets::Rows, dim: &mut f32) {
    let mut percent = *dim * 100.0;
    if r.slider(
        tr!("settings-dim-room"),
        Some(tr!("settings-dim-room-desc")),
        &mut percent,
        0.0..=100.0,
        0.0,
        "%",
        0,
    ) {
        *dim = percent / 100.0;
    }
}

/// How the aurora and the cinemas are lit round every video that has no
/// dimming of its own.
pub(crate) fn house_lights(ui: &mut egui::Ui, lights: &mut crate::settings::HouseLights) {
    let film = CinemaRoom::ALL
        .iter()
        .any(|room| room.is_available() && room.film_light());
    let d = crate::settings::HouseLights::default();
    light_rows(ui, lights, &d, film);
}

/// How the aurora or the cinema is lit round one video: its own dimming and
/// film light where it has them, else Settings'. `film`: the film can light
/// what is round it.
fn video_lights(
    ui: &mut egui::Ui,
    view: &mut ViewSettings,
    global: &crate::settings::HouseLights,
    film: bool,
) {
    ui.add_space(6.0);
    widgets::section_label(ui, tr!("settings-dimming"));
    let before = global.of(view);
    let mut lights = before;
    light_rows(ui, &mut lights, global, film);
    if lights.playing != before.playing {
        view.lights_playing = Some(lights.playing);
    }
    if lights.dim_secs != before.dim_secs {
        view.dim_secs = Some(lights.dim_secs);
    }
    if lights.film != before.film {
        view.film_light = Some(lights.film);
    }
    if lights.film_strength != before.film_strength {
        view.film_strength = Some(lights.film_strength);
    }
}

/// How much of the light stays on while a video plays, how long it takes to go
/// down and, with `film`, whether and how strongly the film lights the cinema.
/// The sliders reset to `defaults`.
fn light_rows(
    ui: &mut egui::Ui,
    lights: &mut crate::settings::HouseLights,
    defaults: &crate::settings::HouseLights,
    film: bool,
) {
    use crate::settings::{FILM_STRENGTH, HOUSE_LIGHTS_DIM_SECS};
    let percent = |r: &mut widgets::Rows, title, desc, value: &mut f32, range, default: f32| {
        let (low, high): (f32, f32) = std::ops::RangeInclusive::into_inner(range);
        let mut percent = *value * 100.0;
        let range = low * 100.0..=high * 100.0;
        if r.slider(title, desc, &mut percent, range, default * 100.0, "%", 0) {
            *value = percent / 100.0;
        }
    };
    widgets::rows(ui, |r| {
        percent(
            r,
            tr!("settings-lights-playing"),
            Some(tr!("settings-lights-playing-desc")),
            &mut lights.playing,
            0.0..=1.0,
            defaults.playing,
        );
        r.slider(
            tr!("settings-dimming-time"),
            Some(tr!("settings-dimming-time-desc")),
            &mut lights.dim_secs,
            HOUSE_LIGHTS_DIM_SECS,
            defaults.dim_secs,
            " s",
            1,
        );
        if !film {
            return;
        }
        r.switch(
            tr!("settings-film-light"),
            Some(tr!("settings-film-light-desc")),
            &mut lights.film,
        );
        if lights.film {
            percent(
                r,
                tr!("settings-film-light-strength"),
                None,
                &mut lights.film_strength,
                FILM_STRENGTH,
                defaults.film_strength,
            );
        }
    });
}

/// Where a cinema seats you: its row and how much its screen curves, and in
/// a room whose screen comes in sizes the size, now and when reset.
struct Seat {
    pub(super) row: u8,
    pub(super) row_default: u8,
    pub(super) curvature: f32,
    pub(super) curvature_default: f32,
    pub(super) size: u8,
    /// Metres from the screen, `None` where the room has you.
    pub(super) distance: Option<f32>,
    pub(super) distance_default: Option<f32>,
}

/// What was changed of a [`Seat`].
#[derive(Default)]
struct SeatPick {
    pub(super) row: Option<u8>,
    pub(super) curvature: Option<f32>,
    pub(super) size: Option<u8>,
    pub(super) distance: Option<f32>,
}

/// A screen size's name: Small, Medium or Large of three.
pub(crate) fn screen_size_name(size: u8, sizes: u8) -> &'static str {
    match (size, sizes) {
        (1, _) => tr!("screen-size-small"),
        (s, n) if s >= n => tr!("screen-size-large"),
        _ => tr!("screen-size-medium"),
    }
}

/// The row of `room` to sit in or how far from its screen, how large that is
/// and how much it curves: what the room offers of those.
fn seat_sliders(ui: &mut egui::Ui, room: CinemaRoom, seat: Seat) -> SeatPick {
    let rows = room.rows();
    let sizes = room.sizes();
    let mut row = f32::from(seat.row.clamp(1, rows));
    let mut curvature = seat.curvature;
    let desc = tr!("adjust-row-desc", rows = rows);
    let mut pick = SeatPick::default();
    let mut distance = room.distance(seat.distance);
    // A room with one seat, a flat screen and one screen size has nothing
    // to pick.
    if rows < 2 && !room.curves() && sizes < 2 && room.distances().is_none() {
        return pick;
    }
    widgets::rows(ui, |r| {
        if sizes > 1 {
            r.row(
                tr!("adjust-screen-size"),
                Some(tr!("adjust-screen-size-desc")),
                |ui| {
                    // Laid out from the right: the largest first.
                    let now = seat.size.clamp(1, sizes);
                    for size in (1..=sizes).rev() {
                        let name = screen_size_name(size, sizes);
                        if widgets::chip(ui, name, size == now).clicked() {
                            pick.size = Some(size);
                        }
                    }
                },
            );
        }
        if rows > 1
            && r.slider(
                tr!("adjust-row"),
                Some(&desc),
                &mut row,
                1.0..=f32::from(rows),
                f32::from(seat.row_default.clamp(1, rows)),
                "",
                0,
            )
        {
            pick.row = Some(row.round() as u8);
        }
        if let Some(all) = room.distances()
            && r.slider(
                tr!("adjust-distance"),
                Some(tr!("adjust-seat-distance-desc")),
                &mut distance,
                all,
                room.distance(seat.distance_default),
                " m",
                0,
            )
        {
            pick.distance = Some(distance.round());
        }
        if room.curves()
            && r.slider(
                tr!("adjust-curvature"),
                Some(tr!("adjust-cinema-curvature-desc")),
                &mut curvature,
                0.0..=1.0,
                seat.curvature_default,
                "",
                2,
            )
        {
            pick.curvature = Some(curvature);
        }
    });
    pick
}

/// A video's background: with `rooms`, a cinema room can be chosen too.
pub(super) fn video_background(
    ui: &mut egui::Ui,
    view: &mut ViewSettings,
    settings: &crate::settings::Settings,
    rooms: bool,
) {
    use BackgroundEnvironment::*;
    widgets::section_label(ui, tr!("settings-background"));
    if rooms && let Some(environment) = environment_picker(ui, view.environment, true) {
        // Its own colour starts from the one it was following.
        if environment == Colour && view.environment == UseGlobal {
            view.background = settings.default_view.background;
        }
        view.environment = environment;
    }
    let environment = match view.environment {
        UseGlobal => settings.environment(),
        own => own,
    };
    if environment == Aurora && rooms {
        video_lights(ui, view, &settings.house_lights, false);
        return;
    }
    if let Some(room) = crate::playback::room_for(environment).filter(|_| rooms) {
        let seat = Seat {
            row: crate::settings::row_in(view, room).unwrap_or_else(|| settings.cinema_row(room)),
            row_default: settings.cinema_row(room),
            curvature: view
                .cinema_curvature
                .unwrap_or_else(|| settings.cinema_curvature()),
            curvature_default: settings.cinema_curvature(),
            size: view.screen_size.unwrap_or_else(|| settings.screen_size()),
            distance: view.seat_distance.or_else(|| settings.seat_distance()),
            distance_default: settings.seat_distance(),
        };
        let pick = seat_sliders(ui, room, seat);
        if let Some(row) = pick.row {
            crate::settings::set_row_in(view, room, row);
        }
        view.cinema_curvature = pick.curvature.or(view.cinema_curvature);
        view.screen_size = pick.size.or(view.screen_size);
        view.seat_distance = pick.distance.or(view.seat_distance);
        video_lights(ui, view, &settings.house_lights, room.film_light());
        return;
    }
    // While it follows the global colour that one shows, and changing it
    // gives the video its own.
    let following = view.environment == UseGlobal;
    let mut colour = if following {
        settings.default_view.background
    } else {
        view.background
    };
    let before = colour;
    background_controls(ui, &mut colour, tr!("settings-background-desc"));
    if colour != before {
        view.background = colour;
        if following {
            view.environment = Colour;
        }
    }
    ui.add_space(6.0);
    glow_rows(ui, view, &settings.screen_glow, &settings.screen_glow, true);
}

fn background_controls(ui: &mut egui::Ui, c: &mut [f32; 3], desc: &str) {
    ui.label(
        RichText::new(desc)
            .font(theme::font(Weight::Regular, 15.0))
            .color(theme::TEXT_3),
    );
    colour_picker(ui, &backgrounds(), c, fp_core::view::BACKGROUND, None);
}
