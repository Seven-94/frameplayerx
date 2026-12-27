//! The panels, the pointer's rays and its dot as layers the compositor draws
//! over the video itself, sharper than in the eye pictures.

use crate::Error;
use crate::app::LayerDraw;
use fp_render::{PanelId, Renderer};
use fp_xr::{QuadSubmit, XrSession};
use std::collections::HashMap;

/// Quad layer keys of the two pointer rays (panels use their index).
const RAY_LAYER: u64 = 100;
const RAY_PX: [u32; 2] = [64, 8];

/// The pointer ray's picture: light blue, soft across its width, fainter
/// for the hand that isn't pointing. Premultiplied, as the compositor
/// expects.
fn ray_picture(active: bool) -> Vec<u8> {
    let peak = if active { 0.85 } else { 0.35 };
    let across = [0.12, 0.5, 0.9, 1.0, 1.0, 0.9, 0.5, 0.12];
    let mut px = Vec::with_capacity((RAY_PX[0] * RAY_PX[1] * 4) as usize);
    for a in across {
        let a = a * peak;
        for _ in 0..RAY_PX[0] {
            px.extend([140.0 * a, 190.0 * a, 255.0 * a, 255.0 * a].map(|c: f32| c.round() as u8));
        }
    }
    px
}

/// Quad layer key and size of the pointer's dot.
const DOT_LAYER: u64 = 102;
const DOT_PX: u32 = 32;

/// The pointer's dot: white in a faint dark ring, as panels draw it (5 of
/// its 7 points of radius white). Premultiplied.
fn dot_picture() -> Vec<u8> {
    let r_out = DOT_PX as f32 / 2.0;
    let r_in = r_out * 5.0 / 7.0;
    let mut px = Vec::with_capacity((DOT_PX * DOT_PX * 4) as usize);
    for y in 0..DOT_PX {
        for x in 0..DOT_PX {
            let d = (x as f32 + 0.5 - r_out).hypot(y as f32 + 0.5 - r_out);
            let ring = (r_out - d + 0.5).clamp(0.0, 1.0) * 110.0 / 255.0;
            let white = (r_in - d + 0.5).clamp(0.0, 1.0);
            let alpha = white + ring * (1.0 - white);
            let c = (255.0 * white).round() as u8;
            px.extend([c, c, c, (255.0 * alpha).round() as u8]);
        }
    }
    px
}

#[derive(Default)]
pub struct QuadLayers {
    /// The panel picture each layer holds: the panel and its paint version.
    copied: HashMap<u64, (PanelId, u64)>,
}

impl QuadLayers {
    /// The panels are another app's from now on.
    pub fn forget_panels(&mut self) {
        self.copied.clear();
    }

    /// Fills the images of this frame's `layers` that changed, and says where
    /// each goes.
    pub fn submit(
        &mut self,
        layers: &[LayerDraw],
        session: &mut XrSession,
        renderer: &mut Renderer,
    ) -> Result<Vec<QuadSubmit>, Error> {
        let mut submits = Vec::new();
        for l in layers {
            match *l {
                LayerDraw::Panel {
                    key,
                    panel,
                    px,
                    pose,
                    size,
                } => {
                    let version = renderer.panel_version(panel);
                    if version == 0 {
                        continue;
                    }
                    // Only a changed picture is copied; the compositor
                    // keeps showing the last one.
                    let changed = self.copied.get(&key) != Some(&(panel, version))
                        || !session.quad_layer_ready(key);
                    if changed && !session.quad_layer_busy(key) {
                        let image =
                            session.quad_layer_image(key, px[0], px[1], renderer.frame())?;
                        renderer.copy_panel_to(panel, image)?;
                        self.copied.insert(key, (panel, version));
                    }
                    let (_, rot, pos) = pose.to_scale_rotation_translation();
                    submits.push(QuadSubmit {
                        key,
                        pose: (pos, rot),
                        size,
                    });
                }
                LayerDraw::Ray { active, pose, size } => {
                    let key = RAY_LAYER + active as u64;
                    session.static_quad_layer(key, RAY_PX[0], RAY_PX[1], |image| {
                        renderer
                            .upload_rgba(image, RAY_PX[0], RAY_PX[1], &ray_picture(active))
                            .map_err(|e| e.to_string())
                    })?;
                    submits.push(QuadSubmit { key, pose, size });
                }
                LayerDraw::Dot { pose, size } => {
                    session.static_quad_layer(DOT_LAYER, DOT_PX, DOT_PX, |image| {
                        renderer
                            .upload_rgba(image, DOT_PX, DOT_PX, &dot_picture())
                            .map_err(|e| e.to_string())
                    })?;
                    submits.push(QuadSubmit {
                        key: DOT_LAYER,
                        pose,
                        size,
                    });
                }
            }
        }
        Ok(submits)
    }
}
