//! Drawing subtitles over the video.

use egui::{Align, Color32, Layout, Sense, Vec2};

/// Subtitle cues, drawn large on a dark plate on a transparent panel, text
/// in `colour`. Text is set by `shaper` once the fonts have loaded, by egui
/// (Latin, Greek and Cyrillic only) before. With `stereo`, the cues are a
/// 3D video's pictures (see [`stereo_pictures`]). Pictures are widened by
/// the video's `pixel_aspect`, as the video is.
pub fn subtitles(
    ctx: &egui::Context,
    cues: &[fp_media::subtitle::Cue],
    textures: &mut Vec<egui::TextureHandle>,
    shaper: Option<&mut crate::ui::subtitle_text::SubtitleText>,
    stereo: Option<&crate::playback::subtitles::StereoSubs>,
    pixel_aspect: f32,
    colour: Color32,
) {
    if let Some(s) = stereo {
        stereo_pictures(ctx, cues, textures, s);
        return;
    }
    let frame = egui::Frame::new().fill(Color32::TRANSPARENT);
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let text: Vec<&str> = cues
            .iter()
            .map(|c| c.text.as_str())
            .filter(|t| !t.trim().is_empty())
            .collect();
        textures.clear();
        for c in cues {
            for (i, b) in c.bitmaps.iter().enumerate() {
                if b.width == 0 || b.height == 0 || b.rgba.len() < (b.width * b.height * 4) as usize
                {
                    continue;
                }
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [b.width as usize, b.height as usize],
                    &b.rgba,
                );
                textures.push(ctx.load_texture(
                    format!("sub{i}"),
                    img,
                    egui::TextureOptions::LINEAR,
                ));
            }
        }
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            for t in textures.iter() {
                let size = t.size_vec2() * Vec2::new(pixel_aspect, 1.0);
                let scale = (ui.available_width() / size.x).min(1.0);
                ui.image((t.id(), size * scale));
            }
            if text.is_empty() {
                return;
            }
            let joined = text.join("\n");
            let (size, width) = (54.0, ui.available_width() - 40.0);
            let pad = Vec2::new(18.0, 8.0);
            if let Some(shaper) = shaper {
                let ppp = ctx.pixels_per_point();
                let img = shaper.render(&joined, size * ppp, width * ppp);
                if img.size[0] == 0 {
                    return;
                }
                let lines = Vec2::new(img.size[0] as f32, img.size[1] as f32) / ppp;
                let tex = ctx.load_texture("sub-text", img, egui::TextureOptions::LINEAR);
                let (rect, _) = ui.allocate_exact_size(lines + pad * 2.0, Sense::hover());
                ui.painter()
                    .rect_filled(rect, 12.0, Color32::from_black_alpha(150));
                // The text is drawn white, so this tints it.
                ui.painter().image(
                    tex.id(),
                    egui::Rect::from_center_size(rect.center(), lines),
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    colour,
                );
                textures.push(tex);
                return;
            }
            let font = egui::FontId::proportional(size);
            let galley = ui.painter().layout(joined, font, colour, width);
            let (rect, _) = ui.allocate_exact_size(galley.size() + pad * 2.0, Sense::hover());
            ui.painter()
                .rect_filled(rect, 12.0, Color32::from_black_alpha(150));
            ui.painter().galley(rect.min + pad, galley, colour);
        });
    });
}

/// A 3D video's picture subtitles: each eye's parts on its half of the
/// panel, squeezed to half width as in a side-by-side frame, since each eye
/// is shown its half stretched across the panel. They keep their places in
/// the frame, so the two copies keep the depth they were made with.
fn stereo_pictures(
    ctx: &egui::Context,
    cues: &[fp_media::subtitle::Cue],
    textures: &mut Vec<egui::TextureHandle>,
    s: &crate::playback::subtitles::StereoSubs,
) {
    let frame = egui::Frame::new().fill(Color32::TRANSPARENT);
    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        textures.clear();
        let panel = ui.max_rect();
        let ((half_width, _), (sx, sy)) = s.half();
        // A point per pixel of the eye's picture as shown, as 2D pictures
        // get, with the frame centred on the panel.
        let g = 1.0;
        let left = (panel.width() - half_width as f32 * sx * g) / 2.0;
        let parts: Vec<_> = (0..2)
            .flat_map(|eye| {
                cues.iter()
                    .flat_map(|c| &c.bitmaps)
                    .filter_map(move |b| s.part(b, eye).map(|p| (eye, p)))
            })
            .collect();
        // The lowest picture rests on the panel's bottom edge.
        let Some(lowest) = parts
            .iter()
            .map(|(_, p)| (p.y + p.height as i32) as f32 * sy * g)
            .reduce(f32::max)
        else {
            return;
        };
        for (i, (eye, p)) in parts.iter().enumerate() {
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [p.width as usize, p.height as usize],
                &p.rgba,
            );
            let tex = ctx.load_texture(format!("sub{i}"), img, egui::TextureOptions::LINEAR);
            let min = egui::pos2(
                panel.left() + (*eye as f32 * panel.width() + left + p.x as f32 * sx * g) / 2.0,
                panel.bottom() - lowest + p.y as f32 * sy * g,
            );
            let size = Vec2::new(p.width as f32 * sx * g / 2.0, p.height as f32 * sy * g);
            ui.painter().image(
                tex.id(),
                egui::Rect::from_min_size(min, size),
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            textures.push(tex);
        }
    });
}
