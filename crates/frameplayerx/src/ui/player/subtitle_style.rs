//! How subtitles look.

use super::picture::colour_picker;
use crate::ui::theme::Weight;
use crate::ui::widgets::Tip;
use crate::ui::{icons, premium, theme, widgets};
use egui::{Align, Color32, Layout, RichText, Sense, Vec2};
use fp_core::view::{SUBTITLE_COLOUR, ViewSettings};

/// Whether the video playing shows its subtitles otherwise than Settings ›
/// Sound and subtitles would.
pub(super) fn subtitle_style_moved(s: &ViewSettings, global: &ViewSettings) -> bool {
    (s.subtitle_size, s.subtitle_height, s.subtitle_distance)
        != (
            global.subtitle_size,
            global.subtitle_height,
            global.subtitle_distance,
        )
        || s.subtitle_colour
            .is_some_and(|c| c != global.subtitle_colour.unwrap_or(SUBTITLE_COLOUR))
}

/// Rows the subtitles' style needs in place of their list.
pub(super) const STYLE_ROWS: usize = 6;

/// The subtitles' size, height, depth and colour for the video playing, `s`,
/// in place of their list: kept with it by Save for this video, as its other
/// adjustments are. Each goes back to Settings' value (`global`'s) with its
/// reset.
pub(super) fn style_view(ui: &mut egui::Ui, s: &mut ViewSettings, global: &ViewSettings) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-size"),
                &mut s.subtitle_size,
                0.5..=2.0,
                global.subtitle_size,
                "×",
                2,
            );
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-height"),
                &mut s.subtitle_height,
                -40.0..=40.0,
                global.subtitle_height,
                "°",
                0,
            );
            widgets::column_slider(
                ui,
                tr!("settings-subtitle-depth"),
                &mut s.subtitle_distance,
                0.8..=10.0,
                global.subtitle_distance,
                " m",
                1,
            );
            let follow = global.subtitle_colour.unwrap_or(SUBTITLE_COLOUR);
            let shown = s.subtitle_colour.unwrap_or(follow);
            let mut c = shown;
            subtitle_colour_choice(ui, &mut c, follow, true);
            // Picked the same as Settings', it follows Settings again.
            if c != shown {
                s.subtitle_colour = (c != follow).then_some(c);
            }
        });
}

/// The colours offered for text subtitles, one press each.
fn subtitle_colours() -> [(&'static str, [f32; 3]); 4] {
    [
        (tr!("colour-white"), SUBTITLE_COLOUR),
        (tr!("colour-yellow"), [1.0, 1.0, 0.0]),
        (tr!("colour-green"), [0.0, 1.0, 0.0]),
        (tr!("colour-cyan"), [0.0, 1.0, 1.0]),
    ]
}

/// Text subtitles' colour `c`: the offered colours, then red, green and
/// blue sliders that reset to `default`, stacked for a narrow column or as
/// rows; styled and picture subtitles keep their own, as its note says.
pub(crate) fn subtitle_colour_choice(
    ui: &mut egui::Ui,
    c: &mut [f32; 3],
    default: [f32; 3],
    narrow: bool,
) {
    if !narrow {
        colour_picker(
            ui,
            &subtitle_colours(),
            c,
            default,
            Some(tr!("subtitle-colour-desc")),
        );
        return;
    }
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr!("adjust-chroma-colour"))
                .font(theme::font(Weight::Medium, 16.0))
                .color(theme::TEXT),
        );
        // Room is short beside Size, Height and Depth: what the colour
        // applies to is in a tip.
        ui.label(
            RichText::new(icons::INFO)
                .font(theme::icon(18.0))
                .color(theme::TEXT_3),
        )
        .tip(tr!("subtitle-colour-desc"));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            colour_sample(ui, *c, Vec2::new(40.0, 22.0));
        });
    });
    // One row of dots spread across the column, each named in a tip.
    const DOT: f32 = 44.0;
    let colours = subtitle_colours();
    ui.horizontal(|ui| {
        let n = colours.len() as f32;
        ui.spacing_mut().item_spacing.x = ((ui.available_width() - n * DOT) / (n - 1.0)).max(4.0);
        for (label, choice) in colours {
            let on = c.iter().zip(choice).all(|(a, b)| (a - b).abs() < 0.02);
            if premium::colour_dot(ui, choice, on, DOT)
                .tip(label)
                .clicked()
            {
                *c = choice;
            }
        }
    });
    ui.add_space(4.0);
    for (i, label) in [tr!("adjust-red"), tr!("adjust-green"), tr!("adjust-blue")]
        .into_iter()
        .enumerate()
    {
        widgets::column_slider(ui, label, &mut c[i], 0.0..=1.0, default[i], "", 2);
    }
}

/// A patch of colour `c`, edged: a dark colour would vanish into the card
/// without one.
pub(super) fn colour_sample(ui: &mut egui::Ui, c: [f32; 3], size: Vec2) {
    let [cr, cg, cb] = c.map(|x| (x.clamp(0.0, 1.0) * 255.0) as u8);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter();
    let radius = egui::CornerRadius::same(8);
    p.rect_filled(rect, radius, Color32::from_rgb(cr, cg, cb));
    p.rect_stroke(
        rect,
        radius,
        (1.0, Color32::from_white_alpha(60)),
        egui::StrokeKind::Inside,
    );
}
