//! The adjustments panel: its tabs, the presets, and the tabs with a few rows
//! of their own.

use super::background::{dim_room, video_background};
use super::format::format_tab;
use super::picture::{chroma_tab, picture_tab};
use super::{AdjustAction, PartMark, PlayerAction};
use crate::settings::{BASS_MAX, SCREEN_HEIGHT_MAX, SoundSettings};
use crate::ui::theme::Weight;
use crate::ui::widgets::{Kind, ListArea, Tip};
use crate::ui::{Action, Actions, UiState, View, icons, theme, widgets};
use crate::wording::fmt_time;
use egui::{RichText, Sense, Vec2};
use fp_core::format::{Projection, VideoFormat};
use fp_core::view::{Dialogue, ViewSettings};

fn tabs() -> [(&'static str, &'static str); 9] {
    [
        (icons::FRAME_CORNERS, tr!("adjust-format")),
        (icons::ARROWS_OUT_CARDINAL, tr!("adjust-position")),
        (icons::MOUNTAINS, tr!("settings-environment")),
        (icons::CUBE, tr!("adjust-vr")),
        (icons::SUN, tr!("adjust-picture")),
        (icons::SPEAKER_HIGH, tr!("adjust-sound")),
        (icons::EYEGLASSES, tr!("settings-passthrough")),
        (icons::LIST, tr!("adjust-chapters")),
        (icons::VIBRATE, tr!("settings-haptics")),
    ]
}

/// Each tab's place in [`tabs`].
pub(super) const FORMAT_TAB: usize = 0;
const POSITION_TAB: usize = 1;
const ENVIRONMENT_TAB: usize = 2;
const VR_TAB: usize = 3;
const PICTURE_TAB: usize = 4;
const SOUND_TAB: usize = 5;
const PASSTHROUGH_TAB: usize = 6;
/// The first without adjustments to save.
const CHAPTERS_TAB: usize = 7;
const HAPTICS_TAB: usize = 8;

/// The tabs shown, by their place in [`tabs`]: VR only for a 3D 180°, 360°
/// or fisheye video not shown in 2D, as its depth and eye alignment do
/// nothing for a flat screen and would only pull one picture apart, Sound
/// only for a video that has it, and Haptics only while haptics are on.
fn tabs_shown(format: VideoFormat, in_2d: bool, sound: bool, haptics: bool) -> Vec<usize> {
    let vr = format.stereo.is_stereo() && !in_2d && format.projection != Projection::Flat;
    (0..tabs().len())
        .filter(|&i| match i {
            VR_TAB => vr,
            SOUND_TAB => sound,
            HAPTICS_TAB => haptics,
            _ => true,
        })
        .collect()
}

/// Format, view adjustments, tracks and haptics for the open video.
pub fn adjust_panel(ctx: &egui::Context, v: &mut View) {
    widgets::panel_slab(ctx, 28.0);
    let frame = egui::Frame::new()
        .outer_margin(widgets::SHADOW_ROOM)
        .inner_margin(egui::Margin::same(22));
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let Some(pb) = v.playback else {
            return;
        };
        ui.label(
            RichText::new(tr!("player-adjust"))
                .font(theme::font(Weight::Bold, 26.0))
                .color(theme::TEXT),
        );
        ui.add_space(4.0);
        if v.settings.presets.is_empty() {
            v.state.adjust.presets.editing = false;
        }
        presets_row(
            ui,
            v.settings,
            pb,
            &mut v.state.adjust.presets.editing,
            v.actions,
        );
        let all = tabs();
        let shown = tabs_shown(
            pb.format,
            pb.settings.in_2d,
            pb.player.info().audio_streams().next().is_some(),
            v.settings.haptics_enabled,
        );
        if !shown.contains(&v.state.adjust.tab) {
            v.state.adjust.tab = FORMAT_TAB;
        }
        let labels: Vec<_> = shown.iter().map(|&i| all[i]).collect();
        // No tab is lit while the presets are listed in place of its page.
        let lit = if v.state.adjust.presets.editing {
            usize::MAX
        } else {
            shown
                .iter()
                .position(|&i| i == v.state.adjust.tab)
                .unwrap_or(0)
        };
        if let Some(i) = widgets::segmented(ui, &labels, lit) {
            v.state.adjust.tab = shown[i];
            v.state.adjust.presets.editing = false;
        }
        ui.add_space(10.0);
        let editing = v.state.adjust.presets.editing;
        // In a cinema its row places you, not the screen's distance and width.
        let in_cinema = v.state.adjust.tab == POSITION_TAB
            && pb
                .cinema_room(v.settings, v.passthrough_available)
                .is_some();
        // The tabs change a copy of the video's adjustments.
        let mut look = pb.settings;
        // Save and reset stay at the bottom while the page scrolls.
        let footer = !editing && v.state.adjust.tab < CHAPTERS_TAB;
        let footer_h = if footer { 64.0 } else { 0.0 };
        let page = ui.available_height() - footer_h;
        egui::ScrollArea::vertical()
            .max_height(page)
            .auto_shrink([false, false])
            .show_list(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if editing {
                    presets_list(ui, &mut v.settings.presets, v.state);
                    return;
                }
                let mut asked = Actions::default();
                match v.state.adjust.tab {
                    FORMAT_TAB => format_tab(ui, pb, &mut look, v.settings, &mut asked),
                    POSITION_TAB => {
                        let flat = pb.format.projection == Projection::Flat;
                        let moved = placement_moved(v.settings, Some(pb));
                        position_tab(
                            ui,
                            &mut look,
                            &v.settings.default_view,
                            flat,
                            moved,
                            in_cinema,
                            &mut asked,
                        );
                    }
                    ENVIRONMENT_TAB => {
                        let rooms = pb.rooms_offered(v.settings, v.passthrough_available);
                        video_background(ui, &mut look, v.settings, rooms);
                    }
                    VR_TAB => vr_tab(
                        ui,
                        &mut look,
                        Some(&v.settings.default_view),
                        pb.format.can_comfort_focus(),
                    ),
                    PICTURE_TAB => {
                        let standard = pb
                            .player
                            .info()
                            .video_stream()
                            .is_some_and(|v| v.transfer == fp_media::info::Transfer::Sdr);
                        picture_tab(ui, &mut look, standard);
                    }
                    SOUND_TAB => {
                        let surround = plays_surround(pb);
                        sound_tab(ui, &mut look, &v.settings.sound, surround);
                    }
                    PASSTHROUGH_TAB => {
                        // Round a flat video only, and for every one, as the
                        // room is the same.
                        if pb.format.projection == Projection::Flat
                            && v.settings.passthrough
                            && v.passthrough_available
                        {
                            widgets::section_label(ui, tr!("settings-your-room"));
                            widgets::rows(ui, |r| dim_room(r, &mut v.settings.room_dim));
                            ui.add_space(14.0);
                        }
                        widgets::section_label(ui, tr!("settings-passthrough-videos"));
                        ui.label(
                            RichText::new(tr!("adjust-passthrough-desc")).color(theme::TEXT_2),
                        );
                        ui.add_space(6.0);
                        chroma_tab(
                            ui,
                            pb,
                            &mut look,
                            &v.settings.default_view,
                            v.passthrough_available,
                            &mut asked,
                        );
                    }
                    CHAPTERS_TAB => chapters_tab(ui, pb, &mut asked),
                    _ => haptics_tab(ui, pb.script_count, v.settings, v.devices),
                }
                // First, as what else was asked for may save them.
                if look != pb.settings {
                    v.actions.push(AdjustAction::Set(Box::new(look)));
                }
                v.actions.extend(asked);
            });
        if footer {
            let unsaved = pb.settings_dirty || look != pb.settings;
            adjust_footer(ui, pb, unsaved, v.actions);
        }
    });
}

/// The presets, above the tabs since one gives a video everything saved for
/// it; lit while the video has everything of one. New preset saves the
/// video's, and Edit lists them to rename or delete in place of the page.
fn presets_row(
    ui: &mut egui::Ui,
    settings: &crate::settings::Settings,
    pb: &crate::playback::Playback,
    editing: &mut bool,
    actions: &mut Actions,
) {
    let presets = &settings.presets;
    let matching = pb.matching_preset(settings);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.label(RichText::new(tr!("adjust-presets")).color(theme::TEXT_2));
        for (i, preset) in presets.iter().enumerate() {
            if widgets::chip(ui, &preset.name, matching == Some(i)).clicked() {
                actions.push(AdjustAction::ApplyPreset(i));
            }
        }
        if presets.len() < crate::settings::MAX_PRESETS
            && widgets::chip_icon(ui, Some(icons::PLUS), tr!("adjust-preset-new"), false)
                .tip(tr!("adjust-preset-new-tip"))
                .clicked()
        {
            actions.push(AdjustAction::SavePreset);
        }
        if !presets.is_empty()
            && widgets::chip_icon(
                ui,
                Some(icons::PENCIL_SIMPLE),
                tr!("adjust-preset-edit"),
                *editing,
            )
            .clicked()
        {
            *editing = !*editing;
        }
    });
    ui.add_space(8.0);
}

/// The presets to rename or delete, in place of the tab's page while Edit
/// is on; Delete asks again first, as a playlist's does.
fn presets_list(ui: &mut egui::Ui, presets: &mut Vec<fp_core::view::Preset>, state: &mut UiState) {
    let (mut delete, mut renamed) = (None, false);
    widgets::rows(ui, |r| {
        for (i, preset) in presets.iter_mut().enumerate() {
            let title = preset.name.clone();
            r.row(&title, None, |ui| {
                match &mut state.adjust.presets.renaming {
                    Some((at, typed)) if *at == i => {
                        let name = typed.trim().to_string();
                        let save = ui.add_enabled_ui(!name.is_empty(), |ui| {
                            widgets::button(
                                ui,
                                Some(icons::CHECK),
                                tr!("common-save"),
                                Kind::Primary,
                            )
                        });
                        ui.add(
                            egui::TextEdit::singleline(typed)
                                .margin(egui::Margin::symmetric(12, 9))
                                .font(theme::font(Weight::Regular, 17.0))
                                .desired_width(200.0),
                        );
                        if save.inner.clicked() {
                            preset.name = name;
                            renamed = true;
                        }
                    }
                    _ => {
                        if state.adjust.presets.deleting.button(
                            ui,
                            i,
                            tr!("adjust-preset-delete"),
                            tr!("adjust-preset-delete-confirm"),
                            |ui, label, kind| widgets::button(ui, Some(icons::TRASH), label, kind),
                        ) {
                            delete = Some(i);
                        }
                        if widgets::button(
                            ui,
                            Some(icons::PENCIL_SIMPLE),
                            tr!("adjust-preset-rename"),
                            Kind::Secondary,
                        )
                        .clicked()
                        {
                            state.adjust.presets.renaming = Some((i, preset.name.clone()));
                        }
                    }
                }
            });
        }
    });
    if let Some(i) = delete {
        presets.remove(i);
        state.adjust.presets.renaming = None;
    }
    if renamed {
        state.adjust.presets.renaming = None;
    }
    ui.add_space(6.0);
    if widgets::button(ui, Some(icons::CHECK), tr!("common-done"), Kind::Primary).clicked() {
        state.adjust.presets.editing = false;
        state.adjust.presets.renaming = None;
    }
}

/// Whether Put back has anything to put back: a panel moved, or a playing
/// flat screen turned or moved from where it starts.
pub(crate) fn placement_moved(
    settings: &crate::settings::Settings,
    pb: Option<&crate::playback::Playback>,
) -> bool {
    let d = &settings.default_view;
    settings.panel_offsets != Default::default()
        || pb.is_some_and(|pb| {
            let s = &pb.settings;
            pb.format.projection == Projection::Flat
                && ((s.yaw, s.pitch) != (0.0, 0.0)
                    || (s.screen_height, s.screen_distance) != (d.screen_height, d.screen_distance))
        })
}

/// The row whose Put back sends a flat screen and the panels back where
/// they start ([`Action::ResetPlacement`]).
pub(crate) fn placement_row(r: &mut widgets::Rows, desc: &str, moved: bool, actions: &mut Actions) {
    r.row(tr!("adjust-placement"), Some(desc), |ui| {
        let button = ui.add_enabled_ui(moved, |ui| {
            widgets::button(
                ui,
                Some(icons::ARROW_COUNTER_CLOCKWISE),
                tr!("adjust-put-back"),
                Kind::Secondary,
            )
        });
        if button.inner.clicked() {
            actions.push(Action::ResetPlacement);
        }
    });
}

/// Position tab: where the picture is, and for a flat screen its size (in
/// a cinema, `in_cinema`, its row places you). A slider resets to where
/// videos start, `d` (Settings › Video position), a turn to none.
fn position_tab(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    d: &ViewSettings,
    flat: bool,
    moved: bool,
    in_cinema: bool,
    actions: &mut Actions,
) {
    widgets::rows(ui, |r| {
        placement_row(r, tr!("adjust-placement-start-desc"), moved, actions);
    });
    widgets::rows(ui, |r| {
        r.slider(
            tr!("adjust-yaw"),
            None,
            &mut s.yaw,
            -180.0..=180.0,
            0.0,
            "°",
            0,
        );
        r.slider(
            tr!("adjust-pitch"),
            None,
            &mut s.pitch,
            -90.0..=90.0,
            0.0,
            "°",
            0,
        );
        // A flat screen stays level, and its size is its width.
        if !flat {
            r.slider(
                tr!("adjust-roll"),
                None,
                &mut s.roll,
                -45.0..=45.0,
                0.0,
                "°",
                0,
            );
            r.slider(
                tr!("adjust-zoom"),
                None,
                &mut s.zoom,
                0.5..=2.5,
                d.zoom,
                "×",
                2,
            );
        }
        // A flat screen of its own is raised instead, and its distance is
        // how near it is; in a cinema, the row places you.
        if !flat {
            r.slider(
                tr!("settings-height"),
                Some(tr!("adjust-height-desc")),
                &mut s.height,
                crate::settings::VIEWER_OFFSET,
                d.height,
                " m",
                2,
            );
            r.slider(
                tr!("adjust-forward"),
                Some(tr!("adjust-forward-desc")),
                &mut s.forward,
                crate::settings::VIEWER_OFFSET,
                d.forward,
                " m",
                2,
            );
        } else if !in_cinema {
            r.slider(
                tr!("settings-height"),
                Some(tr!("adjust-screen-height-desc")),
                &mut s.screen_height,
                -SCREEN_HEIGHT_MAX..=SCREEN_HEIGHT_MAX,
                d.screen_height,
                " m",
                2,
            );
        }
    });
    let hint = match (in_cinema, flat) {
        (true, _) => tr!("adjust-position-hint-cinema"),
        (false, true) => tr!("adjust-position-hint-flat"),
        (false, false) => tr!("adjust-position-hint"),
    };
    ui.label(RichText::new(hint).color(theme::TEXT_3));
    if flat && !in_cinema {
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-screen"));
        widgets::rows(ui, |r| {
            r.slider(
                tr!("adjust-distance"),
                None,
                &mut s.screen_distance,
                1.0..=20.0,
                d.screen_distance,
                " m",
                1,
            );
            r.slider(
                tr!("adjust-width"),
                Some(tr!("settings-screen-width-desc")),
                &mut s.screen_width,
                crate::settings::SCREEN_WIDTH,
                d.screen_width,
                " m",
                1,
            );
            r.slider(
                tr!("adjust-curvature"),
                None,
                &mut s.screen_curvature,
                0.0..=1.0,
                d.screen_curvature,
                "",
                2,
            );
        });
    }
}

/// Comfort focus, depth and eye alignment for a 3D 180°, 360° or fisheye
/// video.
pub(crate) fn vr_tab(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    global: Option<&ViewSettings>,
    can_focus: bool,
) {
    widgets::rows(ui, |r| {
        if can_focus {
            let desc = tr!("adjust-comfort-focus-desc");
            r.row(tr!("adjust-comfort-focus"), Some(desc), |ui| {
                let mut on = if s.own_focus() {
                    s.comfort_focus
                } else {
                    global.map_or(s.comfort_focus, |g| g.comfort_focus)
                };
                if let Some(g) = global
                    && s.own_focus()
                    && widgets::icon_button(ui, icons::ARROW_COUNTER_CLOCKWISE, 40.0, false)
                        .tip(tr!("adjust-reset"))
                        .clicked()
                {
                    s.focus_own = Some(false);
                    s.comfort_focus = g.comfort_focus;
                }
                let sw = widgets::switch(ui, &mut on);
                if sw.changed() {
                    s.comfort_focus = on;
                    s.focus_own = Some(global.is_some());
                }
            });
        }
        r.slider(
            tr!("adjust-depth"),
            Some(tr!("adjust-depth-double-desc")),
            &mut s.ipd_offset,
            -10.0..=10.0,
            0.0,
            "°",
            1,
        );
        r.slider(
            tr!("adjust-vertical-align"),
            None,
            &mut s.vertical_align,
            -3.0..=3.0,
            0.0,
            "°",
            1,
        );
        r.slider(
            tr!("adjust-rotation-align"),
            None,
            &mut s.rotation_align,
            -3.0..=3.0,
            0.0,
            "°",
            1,
        );
    });
}

/// Whether the sound playing has more channels than stereo, all of them
/// speakers': what the player gets, as a server's conversion may have mixed
/// it down.
fn plays_surround(pb: &crate::playback::Playback) -> bool {
    pb.player.audio_stream().is_some_and(|at| {
        let mut streams = pb.player.info().audio_streams();
        streams.any(|s| s.index == at && s.channels > 2 && !s.ambisonic)
    })
}

/// How this video sounds: `global`'s settings until one is changed here.
fn sound_tab(ui: &mut egui::Ui, view: &mut ViewSettings, global: &SoundSettings, surround: bool) {
    let before = global.of(view);
    let mut s = before;
    widgets::rows(ui, |r| sound_rows(r, &mut s, global.bass, surround));
    if s.clearer_dialogue != before.clearer_dialogue {
        view.clearer_dialogue = Some(s.clearer_dialogue);
    }
    if s.softer_loud_scenes != before.softer_loud_scenes {
        view.softer_loud_scenes = Some(s.softer_loud_scenes);
    }
    if s.virtual_surround != before.virtual_surround {
        view.virtual_surround = Some(s.virtual_surround);
    }
    if s.cinema_speakers != before.cinema_speakers {
        view.cinema_speakers = Some(s.cinema_speakers);
    }
    if s.bass != before.bass {
        view.bass = Some(s.bass);
    }
}

/// The rows on how a video sounds, Bass going back to `bass_default`.
/// Without `surround`, those that change only that say so, greyed out.
pub(crate) fn sound_rows(
    r: &mut widgets::Rows,
    s: &mut SoundSettings,
    bass_default: f32,
    surround: bool,
) {
    r.row(
        tr!("settings-clearer-dialogue"),
        Some(tr!("settings-clearer-dialogue-desc")),
        |ui| {
            // Laid out right to left.
            for d in Dialogue::ALL.into_iter().rev() {
                let label = match d {
                    Dialogue::Off => tr!("dialogue-off"),
                    Dialogue::Low => tr!("dialogue-low"),
                    Dialogue::High => tr!("dialogue-high"),
                };
                if widgets::chip(ui, label, s.clearer_dialogue == d).clicked() {
                    s.clearer_dialogue = d;
                }
            }
        },
    );
    r.switch(
        tr!("settings-softer-loud"),
        Some(tr!("settings-softer-loud-desc")),
        &mut s.softer_loud_scenes,
    );
    let desc = |text| {
        Some(if surround {
            text
        } else {
            tr!("adjust-sound-surround-only")
        })
    };
    r.row(
        tr!("settings-virtual-surround"),
        desc(tr!("settings-virtual-surround-desc")),
        |ui| {
            ui.add_enabled_ui(surround, |ui| widgets::switch(ui, &mut s.virtual_surround));
        },
    );
    r.row(
        tr!("settings-cinema-speakers"),
        desc(tr!("settings-cinema-speakers-desc")),
        |ui| {
            ui.add_enabled_ui(surround && s.virtual_surround, |ui| {
                widgets::switch(ui, &mut s.cinema_speakers)
            });
        },
    );
    r.row(
        tr!("settings-bass"),
        desc(tr!("settings-bass-desc")),
        |ui| {
            ui.add_enabled_ui(surround, |ui| {
                widgets::slider_control(ui, &mut s.bass, 0.0..=BASS_MAX, bass_default, "", 2)
            });
        },
    );
}

/// Save and reset, below the page.
fn adjust_footer(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    unsaved: bool,
    actions: &mut Actions,
) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let label = if pb.record_id.is_some() {
            tr!("adjust-save")
        } else {
            tr!("adjust-keep")
        };
        if ui
            .add_enabled_ui(unsaved, |ui| {
                widgets::button(ui, Some(icons::CHECK), label, Kind::Primary)
            })
            .inner
            .clicked()
        {
            actions.push(AdjustAction::Save);
        }
        if widgets::button(
            ui,
            Some(icons::ARROW_COUNTER_CLOCKWISE),
            tr!("adjust-reset"),
            Kind::Secondary,
        )
        .clicked()
        {
            actions.push(AdjustAction::Reset);
        }
    });
}

/// The row that marks a part of the video to repeat.
fn loop_part_row(r: &mut widgets::Rows, pb: &crate::playback::Playback, actions: &mut Actions) {
    let part = pb.part.range(pb.player.duration());
    let desc = match part {
        Some((start, end)) => tr!(
            "adjust-loop-part-range",
            start = fmt_time(start),
            end = fmt_time(end)
        ),
        None => tr!("adjust-loop-part-desc").to_string(),
    };
    r.row(tr!("adjust-loop-part"), Some(&desc), |ui| {
        // Laid out right to left.
        for (label, mark) in [
            (tr!("adjust-loop-part-end"), PartMark::End),
            (tr!("adjust-loop-part-start"), PartMark::Start),
        ] {
            if widgets::button_sized(ui, None, label, Kind::Secondary, 44.0).clicked() {
                actions.push(PlayerAction::LoopPart(mark));
            }
        }
        if part.is_some()
            && widgets::icon_button(ui, icons::X, 40.0, false)
                .tip(tr!("adjust-loop-part-stop"))
                .clicked()
        {
            actions.push(PlayerAction::LoopPart(PartMark::Clear));
        }
    });
}

/// The row that goes through the video a frame at a time.
fn frames_row(r: &mut widgets::Rows, actions: &mut Actions) {
    r.row(
        tr!("action-frames"),
        Some(tr!("adjust-frames-desc")),
        |ui| {
            // Laid out right to left.
            for (icon, tip, forward) in [
                (icons::CARET_RIGHT, tr!("action-frame-forward"), true),
                (icons::CARET_LEFT, tr!("action-frame-back"), false),
            ] {
                if widgets::icon_button(ui, icon, 44.0, false)
                    .tip(tip)
                    .clicked()
                {
                    actions.push(PlayerAction::StepFrame(forward));
                }
            }
        },
    );
}

/// Chapters tab: single frames, a part of the video to repeat, its chapters
/// and bookmarks to go to, and how playback is going.
fn chapters_tab(ui: &mut egui::Ui, pb: &crate::playback::Playback, actions: &mut Actions) {
    if pb.player.can_seek() {
        widgets::rows(ui, |r| {
            frames_row(r, actions);
            loop_part_row(r, pb, actions);
        });
        ui.add_space(6.0);
    }
    if pb.markers.is_empty() {
        ui.label(RichText::new(tr!("adjust-no-chapters")).color(theme::TEXT_2));
    } else {
        widgets::section_label(ui, tr!("adjust-chapters-heading"));
        widgets::rows(ui, |r| {
            for (i, m) in pb.markers.iter().enumerate() {
                r.row(&m.name, Some(fmt_time(m.time).as_str()), |ui| {
                    // Laid out right to left: Go stays where it was.
                    if widgets::icon_button(ui, icons::PLAY, 40.0, false)
                        .tip(tr!("adjust-chapter-go"))
                        .clicked()
                    {
                        actions.push(PlayerAction::Seek(m.time));
                    }
                    if m.bookmark.is_some()
                        && widgets::icon_button(ui, icons::TRASH, 40.0, false)
                            .tip(tr!("adjust-bookmark-remove"))
                            .clicked()
                    {
                        actions.push(PlayerAction::RemoveBookmark(i));
                    }
                });
            }
        });
    }
    let st = pb.player.stats();
    ui.label(
        RichText::new({
            let decoder = if st.hardware {
                tr!("adjust-stats-hardware", decoder = st.video_decoder.as_str())
            } else {
                st.video_decoder.clone()
            };
            let frames = st.frames_shown + st.frames_dropped;
            tr!(
                "adjust-stats",
                decoder = decoder,
                dropped = st.frames_dropped,
                frames = frames,
                stalls = st.stalls,
                audio = st.audio_decoder.as_str(),
                sink = st.audio_sink.as_str()
            )
        })
        .font(theme::font(Weight::Regular, 14.0))
        .color(theme::TEXT_3),
    );
}

fn haptics_tab(
    ui: &mut egui::Ui,
    scripts: usize,
    settings: &mut crate::settings::Settings,
    devices: &[fp_haptics::DeviceStatus],
) {
    ui.label(
        RichText::new(if scripts == 0 {
            tr!("haptics-no-script").to_string()
        } else {
            tr!("haptics-scripts-loaded", count = scripts)
        })
        .color(theme::TEXT_2),
    );
    let mut offset = settings.haptics.offset_ms as f32;
    let l0 = settings
        .haptics
        .axes
        .entry(fp_haptics::Axis::L0)
        .or_default();
    let (mut lo, mut hi) = (l0.min * 100.0, l0.max * 100.0);
    let (mut a, mut b, mut o) = (false, false, false);
    let mut invert = l0.invert;
    widgets::rows(ui, |r| {
        o = r.slider(
            tr!("settings-timing-offset"),
            None,
            &mut offset,
            -500.0..=500.0,
            0.0,
            " ms",
            0,
        );
        a = r.slider(
            tr!("haptics-stroke-bottom"),
            None,
            &mut lo,
            0.0..=100.0,
            0.0,
            "%",
            0,
        );
        b = r.slider(
            tr!("haptics-stroke-top"),
            None,
            &mut hi,
            0.0..=100.0,
            100.0,
            "%",
            0,
        );
        r.switch(tr!("haptics-invert"), None, &mut invert);
    });
    let l0 = settings
        .haptics
        .axes
        .entry(fp_haptics::Axis::L0)
        .or_default();
    l0.invert = invert;
    if a || b {
        l0.min = (lo / 100.0).min(hi / 100.0 - 0.05).max(0.0);
        l0.max = (hi / 100.0).max(l0.min + 0.05).min(1.0);
    }
    if o {
        settings.haptics.offset_ms = offset.round() as i64;
    }
    widgets::section_label(ui, tr!("settings-devices"));
    if devices.is_empty() {
        ui.label(RichText::new(tr!("haptics-none-connected")).color(theme::TEXT_3));
    } else {
        widgets::rows(ui, |r| {
            for d in devices {
                let desc = if d.connected {
                    tr!("haptics-connected").to_string()
                } else {
                    crate::ui::settings::not_connected(d.last_error.as_deref())
                };
                r.row(&d.name, Some(desc.as_str()), |ui| {
                    let c = if d.connected { theme::OK } else { theme::ERROR };
                    let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 5.0, c);
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_core::format::StereoLayout;

    #[test]
    fn the_vr_tab_shows_only_for_3d_vr_videos() {
        use fp_core::format::Projection as P;
        let shown = |p, s| tabs_shown(VideoFormat::new(p, s), false, true, false).contains(&VR_TAB);
        assert!(shown(P::EQUIRECT_180, StereoLayout::SideBySide));
        assert!(shown(P::EQUIRECT_360, StereoLayout::TopBottom));
        assert!(!shown(P::EQUIRECT_360, StereoLayout::Mono), "one picture");
        assert!(!shown(P::Flat, StereoLayout::SideBySide), "a flat screen");
        assert!(!shown(P::Flat, StereoLayout::Mono));
        let vr180 = VideoFormat::new(P::EQUIRECT_180, StereoLayout::SideBySide);
        assert!(
            !tabs_shown(vr180, true, true, false).contains(&VR_TAB),
            "in 2D"
        );
    }

    #[test]
    fn hidden_tabs_keep_the_others_places() {
        let flat = VideoFormat::new(Projection::Flat, StereoLayout::Mono);
        let shown = |sound, haptics| tabs_shown(flat, false, sound, haptics);
        let first = [FORMAT_TAB, POSITION_TAB, ENVIRONMENT_TAB, PICTURE_TAB];
        assert_eq!(shown(true, false)[..4], first);
        assert_eq!(
            shown(true, false)[4..],
            [SOUND_TAB, PASSTHROUGH_TAB, CHAPTERS_TAB]
        );
        assert_eq!(shown(false, true)[..4], first);
        assert_eq!(
            shown(false, true)[4..],
            [PASSTHROUGH_TAB, CHAPTERS_TAB, HAPTICS_TAB]
        );
    }
}
