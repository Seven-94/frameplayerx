//! The picture's colours, and the chroma key.

use super::AdjustAction;
use super::subtitle_style::colour_sample;
use crate::ui::widgets::Tip;
use crate::ui::{Actions, premium, widgets};
use egui::Vec2;
use fp_core::format::VideoFormat;
use fp_core::view::{TV_GAMMA, ViewSettings};

/// The picture sliders; with `tv`, for a standard video in the player, a
/// button that sets Gamma to a TV's.
pub(crate) fn picture_tab(ui: &mut egui::Ui, s: &mut ViewSettings, tv: bool) {
    widgets::rows(ui, |r| {
        r.slider(
            tr!("adjust-exposure"),
            None,
            &mut s.exposure,
            // The darkest HDR films need 5 or so to show in a lit room.
            -2.0..=6.0,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-brightness"),
            None,
            &mut s.brightness,
            -0.5..=0.5,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-contrast"),
            None,
            &mut s.contrast,
            0.5..=1.5,
            1.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-saturation"),
            None,
            &mut s.saturation,
            0.0..=2.0,
            1.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-warmth"),
            None,
            &mut s.warmth,
            -1.0..=1.0,
            0.0,
            "",
            2,
        );
        r.slider(
            tr!("adjust-tint"),
            None,
            &mut s.tint,
            -1.0..=1.0,
            0.0,
            "",
            2,
        );
        let gamma = std::cell::Cell::new(s.gamma);
        let mut tv_gamma = |ui: &mut egui::Ui| {
            // Lit at what the slider shows as the same number too.
            let on = (gamma.get() - TV_GAMMA).abs() < 0.005;
            if widgets::chip(ui, tr!("adjust-gamma-tv"), on)
                .tip(tr!("adjust-gamma-tv-tip"))
                .clicked()
            {
                gamma.set(if on { 1.0 } else { TV_GAMMA });
            }
        };
        let beside: Option<&mut dyn FnMut(&mut egui::Ui)> =
            if tv { Some(&mut tv_gamma) } else { None };
        r.row_beside(tr!("adjust-gamma"), None, beside, |ui| {
            let mut value = gamma.get();
            widgets::slider_control(ui, &mut value, 0.5..=2.0, 1.0, "", 2);
            gamma.set(value);
        });
        s.gamma = gamma.get();
        r.slider(
            tr!("adjust-sharpen"),
            None,
            &mut s.sharpen,
            0.0..=1.0,
            0.0,
            "",
            2,
        );
    });
}

/// The furthest Edge trim goes, in the video's pixels: past what a line of
/// background round a person takes, fingers and hair go.
const KEY_TRIM_MAX: f32 = 10.0;

/// Chroma key colours offered as one tap.
fn key_colors() -> [(&'static str, [f32; 3]); 3] {
    [
        (tr!("key-green-screen"), [0.0, 1.0, 0.0]),
        (tr!("key-blue-screen"), [0.08, 0.04, 1.0]),
        (tr!("key-magenta"), [1.0, 0.0, 1.0]),
    ]
}

/// Passthrough tab: the video's own packed mask (`_alpha` videos) or a
/// chroma key, so the room shows where the video's background was. The key
/// follows Settings > Passthrough until it is changed here for this video,
/// its colour the one found in the video until one is picked.
pub(super) fn chroma_tab(
    ui: &mut egui::Ui,
    pb: &crate::playback::Playback,
    s: &mut ViewSettings,
    global: &ViewSettings,
    passthrough_available: bool,
    actions: &mut Actions,
) {
    let found = pb.found_colour();
    let format = pb.format;
    widgets::rows(ui, |r| {
        let mut packed = format.alpha_packed;
        let desc = if packed && format.alpha_pack_scale().is_none() {
            tr!("adjust-mask-needs-sbs")
        } else {
            tr!("adjust-mask-desc")
        };
        if r.switch(tr!("adjust-mask"), Some(desc), &mut packed) {
            actions.push(AdjustAction::SetFormat(Some(VideoFormat {
                alpha_packed: packed,
                ..format
            })));
        }
        if format.alpha_pack_scale().is_some()
            && r.switch(
                tr!("adjust-mask-second"),
                Some(tr!("adjust-mask-second-desc")),
                &mut s.mask_second,
            )
        {
            actions.push(AdjustAction::SaveKey { picked: false });
        }
        let mut own = s.own_key();
        if r.switch(
            tr!("adjust-own-key"),
            Some(if own {
                tr!("adjust-own-key-on")
            } else {
                tr!("adjust-own-key-off")
            }),
            &mut own,
        ) {
            if own {
                s.set_key(&ViewSettings {
                    key_color: found.unwrap_or(global.key_color),
                    ..*global
                });
            }
            s.key_own = Some(own);
            actions.push(AdjustAction::SaveKey { picked: false });
        }
    });
    let mut shown = s.with_global_key(global);
    if let Some(c) = found {
        shown.key_color = c;
    }
    let colour = shown.key_color;
    let masked = format.alpha_pack_scale().is_some();
    if chroma_controls(
        ui,
        &mut shown,
        passthrough_available,
        found.is_some(),
        masked,
    ) {
        s.set_key(&shown);
        s.key_own = Some(true);
        actions.push(AdjustAction::SaveKey {
            picked: shown.key_color != colour,
        });
    }
}

/// "Remove the background" and its colour and fine-tune controls, for one
/// video or the global default; `found` when its colour is the one found
/// in the video, `masked` when a video's own mask may be cutting it out, which
/// Edge trim is for too. True when anything changed.
pub(crate) fn chroma_controls(
    ui: &mut egui::Ui,
    s: &mut ViewSettings,
    passthrough_available: bool,
    found: bool,
    masked: bool,
) -> bool {
    let before = s.key();
    let d = ViewSettings::default();
    widgets::rows(ui, |r| {
        r.switch(
            tr!("adjust-chroma"),
            Some(if passthrough_available {
                tr!("adjust-chroma-desc")
            } else {
                tr!("adjust-chroma-desc-dark")
            }),
            &mut s.chroma_key,
        );
    });
    if s.chroma_key {
        premium::label(ui, tr!("adjust-chroma-colour-heading"));
        colour_picker(
            ui,
            &key_colors(),
            &mut s.key_color,
            d.key_color,
            found.then_some(tr!("adjust-chroma-found")),
        );
    }
    if s.chroma_key || masked {
        premium::label(ui, tr!("adjust-fine-tune"));
        widgets::rows(ui, |r| {
            if s.chroma_key {
                r.slider(
                    tr!("adjust-similarity"),
                    Some(tr!("adjust-similarity-desc")),
                    &mut s.key_similarity,
                    0.0..=1.0,
                    d.key_similarity,
                    "",
                    2,
                );
                r.slider(
                    tr!("adjust-edge-softness"),
                    None,
                    &mut s.key_smoothness,
                    0.0..=0.5,
                    d.key_smoothness,
                    "",
                    2,
                );
                r.slider(
                    tr!("adjust-spill"),
                    Some(tr!("adjust-spill-desc")),
                    &mut s.key_spill,
                    0.0..=1.0,
                    d.key_spill,
                    "",
                    2,
                );
            }
            r.slider(
                tr!("adjust-edge-trim"),
                Some(tr!("adjust-edge-trim-desc")),
                &mut s.key_trim,
                0.0..=KEY_TRIM_MAX,
                d.key_trim,
                " px",
                1,
            );
        });
    }
    s.key() != before
}

/// A colour, sRGB 0..1: `choices` as one-tap swatches, then a preview with
/// `desc` beside it and red, green and blue sliders that reset to `default`.
pub(super) fn colour_picker(
    ui: &mut egui::Ui,
    choices: &[(&str, [f32; 3])],
    c: &mut [f32; 3],
    default: [f32; 3],
    desc: Option<&str>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        for &(label, choice) in choices {
            let on = c.iter().zip(choice).all(|(a, b)| (a - b).abs() < 0.02);
            if premium::swatch(ui, label, choice, on).clicked() {
                *c = choice;
            }
        }
    });
    widgets::rows(ui, |r| {
        r.row(tr!("adjust-chroma-colour"), desc, |ui| {
            colour_sample(ui, *c, Vec2::new(64.0, 32.0));
        });
        for (i, label) in [tr!("adjust-red"), tr!("adjust-green"), tr!("adjust-blue")]
            .into_iter()
            .enumerate()
        {
            r.slider(label, None, &mut c[i], 0.0..=1.0, default[i], "", 2);
        }
    });
}
