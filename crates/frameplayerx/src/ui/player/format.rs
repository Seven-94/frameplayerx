//! Choosing a video's format.

use super::AdjustAction;
use crate::ui::widgets::Tip;
use crate::ui::{Actions, icons, theme, widgets};
use crate::wording::{evidence_label, format_label, layout_name};
use egui::{Align, Layout, RichText, Vec2};
use fp_core::format::{Projection, StereoLayout, VideoFormat};
use fp_core::view::ViewSettings;

/// Width of the projection names beside the format list's rows.
const GROUP_WIDTH: f32 = 130.0;

/// The formats the format list offers, a row for each projection, always in
/// the same order: 2D, side by side, top and bottom, then a flat screen's
/// half sizes. `frame_sequential` offers flat frame sequential 3D, which
/// reopens a playing video; fisheye formats are `fisheye` degrees.
pub fn format_groups(
    frame_sequential: bool,
    fisheye: f32,
) -> Vec<(&'static str, Vec<VideoFormat>)> {
    use StereoLayout::*;
    let each = |projection, layouts: &[StereoLayout]| {
        layouts
            .iter()
            .map(|&stereo| VideoFormat::new(projection, stereo))
            .collect::<Vec<_>>()
    };
    let common = [Mono, SideBySide, TopBottom];
    let mut flat = each(Projection::Flat, &common);
    flat.extend(each(Projection::Flat, &[HalfSideBySide, HalfTopBottom]));
    if frame_sequential {
        flat.extend(each(Projection::Flat, &[FrameSequential]));
    }
    vec![
        (tr!("format-group-flat"), flat),
        ("180°", each(Projection::EQUIRECT_180, &common)),
        ("360°", each(Projection::EQUIRECT_360, &common)),
        (
            tr!("format-group-fisheye"),
            each(Projection::fisheye(fisheye), &common),
        ),
        (
            "YouTube 360°",
            each(Projection::Eac { h_fov: 360.0 }, &[Mono, TopBottom]),
        ),
    ]
}

/// A format's button: its layout's short name, the tag VR files carry
/// ("3D SBS"), and for 3D its full name to show on pointing at it.
fn button_label(f: &VideoFormat) -> (&'static str, Option<&'static str>) {
    let short = match f.stereo {
        StereoLayout::Mono => return (tr!("format-2d"), None),
        _ if matches!(f.projection, Projection::Eac { .. }) => tr!("format-3d"),
        StereoLayout::SideBySide => "3D SBS",
        StereoLayout::TopBottom => "3D TB",
        StereoLayout::HalfSideBySide => "3D HSBS",
        StereoLayout::HalfTopBottom => "3D HTB",
        StereoLayout::FrameSequential => "3D FS",
    };
    (short, Some(layout_name(f.stereo)))
}

/// Whether `choice`'s button stands for `current`: any fisheye lens does,
/// and on a sphere half and full packing look the same.
fn shows(choice: &VideoFormat, current: &VideoFormat) -> bool {
    let projection = match (choice.projection, current.projection) {
        (Projection::Fisheye { .. }, Projection::Fisheye { .. }) => true,
        (a, b) => a == b,
    };
    let flat = current.projection == Projection::Flat;
    let full = |stereo| match stereo {
        StereoLayout::HalfSideBySide if !flat => StereoLayout::SideBySide,
        StereoLayout::HalfTopBottom if !flat => StereoLayout::TopBottom,
        stereo => stereo,
    };
    projection && full(choice.stereo) == full(current.stereo)
}

/// `choice` picked in place of `current`: the eye order, a packed mask, the
/// interlaced choice and a fisheye lens stay.
pub(super) fn picked(choice: VideoFormat, current: &VideoFormat) -> VideoFormat {
    let projection = match (choice.projection, current.projection) {
        (Projection::Fisheye { .. }, Projection::Fisheye { fov }) => Projection::Fisheye { fov },
        (projection, _) => projection,
    };
    VideoFormat {
        projection,
        eyes_swapped: current.eyes_swapped,
        alpha_packed: current.alpha_packed,
        interlaced: current.interlaced,
        ..choice
    }
}

/// Automatic, lit when `automatic` says so (None: no button), beside the
/// format detection gives. True when it is pressed.
pub fn automatic_row(
    ui: &mut egui::Ui,
    automatic: Option<bool>,
    detected: &fp_core::format::DetectedFormat,
) -> bool {
    let mut pressed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(12.0, 8.0);
        if let Some(lit) = automatic {
            pressed = widgets::chip_icon(
                ui,
                Some(icons::MAGIC_WAND),
                tr!("adjust-format-automatic"),
                lit,
            )
            .clicked();
        }
        // Wrapping beside Automatic, not under it.
        ui.add(
            egui::Label::new(
                RichText::new(tr!(
                    "adjust-detected",
                    format = format_label(&detected.format),
                    evidence = evidence_label(detected.evidence)
                ))
                .color(theme::TEXT_2),
            )
            .wrap(),
        );
    });
    pressed
}

/// How wide the format list is with each row on one line.
pub fn format_list_width(ui: &egui::Ui, frame_sequential: bool) -> f32 {
    format_groups(frame_sequential, crate::settings::FISHEYE_START)
        .iter()
        .map(|(_, formats)| row_width(ui, formats))
        .fold(0.0, f32::max)
}

/// The format list: a row of buttons for each projection, with the button
/// for `current` lit. Where there is room, the flat screen's row stands
/// alone and the other four go in pairs. Fisheye starts at `fisheye`
/// degrees. Returns the format picked.
pub fn format_list(
    ui: &mut egui::Ui,
    current: &VideoFormat,
    frame_sequential: bool,
    fisheye: f32,
) -> Option<VideoFormat> {
    const GAP: f32 = 40.0;
    let groups = format_groups(frame_sequential, fisheye);
    let ((flat, flat_formats), rest) = groups.split_first()?;
    let mut chosen = format_row(ui, flat, flat_formats, current);
    let cell = rest
        .iter()
        .map(|(_, formats)| row_width(ui, formats))
        .fold(0.0, f32::max);
    if ui.available_width() >= 2.0 * cell + GAP {
        for pair in rest.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                for (group, formats) in pair {
                    ui.allocate_ui_with_layout(
                        Vec2::new(cell, 40.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_width(cell);
                            chosen = format_row(ui, group, formats, current).or(chosen);
                        },
                    );
                }
            });
        }
    } else {
        for (group, formats) in rest {
            chosen = format_row(ui, group, formats, current).or(chosen);
        }
    }
    chosen
}

/// How wide a row of the format list is on one line.
fn row_width(ui: &egui::Ui, formats: &[VideoFormat]) -> f32 {
    let buttons: f32 = formats
        .iter()
        .map(|f| widgets::chip_width(ui, button_label(f).0))
        .sum();
    GROUP_WIDTH + buttons + 8.0 * formats.len().saturating_sub(1) as f32 + 8.0
}

/// One projection's row of the format list. Returns the format picked.
fn format_row(
    ui: &mut egui::Ui,
    group: &str,
    formats: &[VideoFormat],
    current: &VideoFormat,
) -> Option<VideoFormat> {
    let mut chosen = None;
    ui.horizontal_top(|ui| {
        // As [`row_width`] measures it, whatever the row sits in.
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.allocate_ui_with_layout(
            Vec2::new(GROUP_WIDTH, 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(GROUP_WIDTH);
                ui.label(RichText::new(group).color(theme::TEXT_2));
            },
        );
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for f in formats {
                let (label, full) = button_label(f);
                let mut button = widgets::chip(ui, label, shows(f, current));
                if let Some(full) = full {
                    button = button.tip(full);
                }
                if button.clicked() {
                    chosen = Some(picked(*f, current));
                }
            }
        });
    });
    chosen
}

/// Show in 3D's switch, with a warning when the video is `heavy` for the
/// headset already, and while it is on, how deep.
fn in_3d_rows(ui: &mut egui::Ui, s: &mut ViewSettings, heavy: bool) {
    widgets::rows(ui, |r| {
        r.switch(
            tr!("adjust-in-3d"),
            Some(tr!("adjust-in-3d-desc")),
            &mut s.in_3d,
        );
        if heavy {
            r.content(|ui| {
                let text = format!("{}  {}", icons::WARNING, tr!("adjust-in-3d-heavy"));
                ui.label(RichText::new(text).size(15.0).color(theme::WARN));
            });
        }
        if s.in_3d {
            let mut percent = s.in_3d_depth * 100.0;
            if r.slider(
                tr!("adjust-depth"),
                None,
                &mut percent,
                50.0..=600.0,
                100.0,
                "%",
                0,
            ) {
                s.in_3d_depth = percent / 100.0;
            }
        }
    });
}

/// Format tab: the format list, the eye order, and a fisheye's lens with
/// the presets (which it can add to).
pub(super) fn format_tab(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    s: &mut ViewSettings,
    settings: &mut crate::settings::Settings,
    actions: &mut Actions,
) {
    let fisheye_start = settings.fisheye_start;
    let presets = &mut settings.fisheye_presets;
    let user = pb.evidence == fp_core::format::Evidence::User;
    let blu_ray = pb.player.info().video_stream().is_some_and(|v| v.mvc);
    widgets::section_label(ui, tr!("adjust-format"));
    if automatic_row(ui, (!blu_ray).then_some(!user), &pb.detected) {
        actions.push(AdjustAction::SetFormat(None));
    }
    if blu_ray {
        ui.label(RichText::new(tr!("adjust-format-3d-blu-ray")).color(theme::TEXT_2));
    } else if let Some(f) = format_list(ui, &pb.format, pb.record_id.is_some(), fisheye_start) {
        actions.push(AdjustAction::SetFormat(Some(f)));
    }
    // Interlaced is on while deinterlacing; a change reopens the video,
    // which needs it in the library to remember.
    let interlaced = pb
        .player
        .info()
        .video_stream()
        .filter(|v| pb.record_id.is_some() && !blu_ray && !v.mv_hevc && !v.frame_sequential)
        .map(|v| v.deinterlaced);
    let stereo = pb.format.stereo.is_stereo();
    if stereo || interlaced.is_some() {
        widgets::rows(ui, |r| {
            if stereo {
                r.switch(
                    tr!("adjust-in-2d"),
                    Some(tr!("adjust-in-2d-desc")),
                    &mut s.in_2d,
                );
                r.switch(
                    tr!("adjust-swap-eyes"),
                    Some(tr!("adjust-swap-eyes-desc")),
                    &mut s.swap_eyes,
                );
            }
            if let Some(mut on) = interlaced
                && r.switch(
                    tr!("adjust-interlaced"),
                    Some(tr!("adjust-interlaced-desc")),
                    &mut on,
                )
            {
                actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                    interlaced: Some(on),
                    ..pb.format
                })));
            }
        });
    }
    let see_through = s.with_global_key(&settings.default_view).chroma_key
        || pb.format.alpha_pack_scale().is_some();
    if pb.format.projection == Projection::Flat
        && !stereo
        && !see_through
        && fp_render::depth3d::is_available()
    {
        let heavy = !fp_core::on_a_pc()
            && pb.player.info().video_stream().is_some_and(|v| {
                v.fps > 31.0 || u64::from(v.width) * u64::from(v.height) > 4096 * 2304
            });
        in_3d_rows(ui, s, heavy);
    }
    if let Projection::Fisheye { fov } = pb.format.projection {
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-fisheye-lens"));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            ui.label(RichText::new(tr!("adjust-lens-presets")).color(theme::TEXT_2));
            for &preset in presets.iter() {
                if widgets::chip(ui, &format!("{preset}°"), fov.round() == preset).clicked() {
                    actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                        projection: Projection::fisheye(preset),
                        ..pb.format
                    })));
                }
            }
            let angle = fov.round();
            if !presets.contains(&angle)
                && presets.len() < crate::settings::MAX_FISHEYE_PRESETS
                && widgets::chip_icon(ui, Some(icons::PLUS), &format!("{angle}°"), false)
                    .tip(tr!("adjust-lens-add-preset"))
                    .clicked()
            {
                crate::settings::add_fisheye_preset(presets, angle);
            }
        });
        widgets::rows(ui, |r| {
            let mut f = fov;
            if r.slider(
                tr!("adjust-field-of-view"),
                Some(tr!("adjust-field-of-view-hint")),
                &mut f,
                120.0..=300.0,
                fov,
                "°",
                0,
            ) {
                actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                    projection: Projection::Fisheye { fov: f.round() },
                    ..pb.format
                })));
            }
            r.slider(
                tr!("adjust-edge-stretch"),
                Some(tr!("adjust-edge-stretch-desc")),
                &mut s.lens_k1,
                -0.5..=0.5,
                0.0,
                "",
                2,
            );
            r.slider(
                tr!("adjust-rim-stretch"),
                Some(tr!("adjust-rim-stretch-desc")),
                &mut s.lens_k2,
                -0.5..=0.5,
                0.0,
                "",
                2,
            );
        });
        ui.add_space(6.0);
        widgets::section_label(ui, tr!("adjust-lens-centre"));
        let images: Vec<[&str; 2]> = match pb.format.stereo {
            StereoLayout::Mono => vec![[tr!("lens-across"), tr!("lens-up")]],
            StereoLayout::SideBySide
            | StereoLayout::HalfSideBySide
            | StereoLayout::FrameSequential => vec![
                [tr!("lens-left-across"), tr!("lens-left-up")],
                [tr!("lens-right-across"), tr!("lens-right-up")],
            ],
            StereoLayout::TopBottom | StereoLayout::HalfTopBottom => vec![
                [tr!("lens-top-across"), tr!("lens-top-up")],
                [tr!("lens-bottom-across"), tr!("lens-bottom-up")],
            ],
        };
        widgets::rows(ui, |r| {
            for (i, titles) in images.iter().enumerate() {
                for (j, title) in titles.iter().enumerate() {
                    // Shown in percent of the image.
                    let mut v = s.lens_centre[i][j] * 100.0;
                    if r.slider(title, None, &mut v, -10.0..=10.0, 0.0, "%", 1) {
                        s.lens_centre[i][j] = v / 100.0;
                    }
                }
            }
        });
        ui.label(RichText::new(tr!("adjust-lens-centre-desc")).color(theme::TEXT_3));
    }
}
