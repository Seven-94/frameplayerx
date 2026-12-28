//! 3D from a flat 2D video ([`crate::depth3d`]): the video's frames drawn for
//! the depth model, those still waiting to be shown included.

use super::eyes::Planned;
use super::{Renderer, SLOTS};
use crate::Result;
use crate::params::{self, SceneParams, VideoParams};
use ash::vk;
use fp_media::VideoFrame;
use std::sync::Arc;

/// The depth a [`fp_core::ViewSettings::in_3d_depth`] of 1 is, in
/// [`crate::depth_map::Apart::new`]'s terms.
const GENTLE: f32 = 0.1;

impl Renderer {
    /// Gets the depth of the video frame shown ready where a flat 2D video is
    /// shown in 3D; false where it isn't.
    pub(super) fn step_depth(&mut self, video: &VideoParams) -> bool {
        let strength = GENTLE * video.settings.in_3d_depth.clamp(0.0, 10.0);
        let on = video.settings.in_3d
            && video.format.projection == fp_core::format::Projection::Flat
            && !video.format.stereo.is_stereo()
            && video.format.alpha_pack_scale().is_none()
            && !video.settings.chroma_key;
        let slot = &self.slots[self.current];
        let Some(shown) = self.shown_frame.filter(|_| on && slot.has_video) else {
            if !on {
                self.depth3d.turn_off();
            }
            return false;
        };
        let first = self.depth3d.step(
            &self.gpu,
            slot.cmd,
            self.current,
            SLOTS,
            (self.scene_pl, self.tp10_eyes.as_ref().map(|t| t.layout)),
            strength,
            (shown, self.shown_pts),
            std::time::Instant::now(),
        );
        if first {
            self.slots[self.current].scene_set_dirty = true;
        }
        true
    }

    /// Whether 3D from 2D is on, for which [`Self::set_upcoming`] is wanted.
    pub fn makes_depth(&self) -> bool {
        self.depth3d.is_on()
    }

    /// The video frames waiting to be shown, soonest first, so that their
    /// depth is ready when they are; after [`Self::set_video`]. Those the
    /// renderer reads as it does the one shown, in the decoder's buffers, are
    /// used.
    pub fn set_upcoming(&mut self, frames: Vec<Arc<VideoFrame>>) {
        let slot = &self.slots[self.current];
        let like = match (slot.tp10_bound, slot.shared_bound) {
            (Some((_, desc)), _) | (None, Some((_, desc))) => Some(desc),
            (None, None) => None,
        };
        let frames = frames
            .into_iter()
            .filter(|f| {
                like.is_some_and(|d| {
                    (d.width, d.height, d.layout) == (f.width, f.height, f.layout)
                        && f.dovi.is_none()
                        && f.shared().is_some_and(|p| Some(p.set) == self.shared_set)
                })
            })
            .collect();
        self.depth3d.set_upcoming(frames);
    }

    /// Draws the frame `plan` wants the depth of for the model, with the eye
    /// passes' layouts; one still waiting to be shown with bindings of its
    /// own.
    pub(super) fn record_depth(&mut self, plan: &Planned) {
        let Some(want) = &plan.want_depth else {
            return;
        };
        let slot_idx = self.current;
        let mut set = self.slots[slot_idx].scene_set;
        let mut tp10_slot = slot_idx;
        if let Some(f) = &want.ahead {
            match self.bind_ahead(f, &plan.p) {
                Ok(()) => {
                    set = self.slots[slot_idx].ahead_set;
                    tp10_slot += SLOTS;
                }
                Err(e) => {
                    log::debug!("no depth of a waiting frame: {e}");
                    return;
                }
            }
        }
        let cmd = self.slots[slot_idx].cmd;
        let (gpu, scene_pl) = (&self.gpu, self.scene_pl);
        let tp10_eyes = self.tp10_eyes.as_ref().filter(|_| plan.tp10);
        self.depth3d.record(
            gpu,
            cmd,
            slot_idx,
            want,
            plan.tp10,
            |pipe| match tp10_eyes {
                Some(t) => t.bind_with(gpu, cmd, tp10_slot, pipe),
                // SAFETY: as in `record_glow`; a waiting frame's set was
                // written by `bind_ahead`.
                None => unsafe {
                    let d = &gpu.device;
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
                    d.cmd_bind_descriptor_sets(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        scene_pl,
                        0,
                        &[set],
                        &[],
                    );
                },
            },
        );
    }

    /// Takes over the decoder buffer of `f`, which waits to be shown, and
    /// points this slot's bindings for such frames at it.
    fn bind_ahead(&mut self, f: &Arc<VideoFrame>, p: &SceneParams) -> Result<()> {
        let unsupported = || crate::Error::Unsupported("it can't be read in place".into());
        let shared = *f.shared().ok_or_else(unsupported)?;
        let dummy = self.dummy.views[0];
        let slot = &mut self.slots[self.current];
        let gpu = &self.gpu;
        if f.layout != fp_media::PixelLayout::Q10c {
            self.imports
                .nv12(gpu, slot.cmd, &shared, (f.width, f.height), f.layout)?;
            let ([y, uv], layout) = self
                .imports
                .nv12_views(shared.buffer)
                .ok_or_else(unsupported)?;
            let set = slot.ahead_set;
            slot.frames.push(f.clone());
            slot.ahead_bound = Some(shared.buffer);
            const READ: vk::ImageLayout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
            self.write_scene_set(set, &[(y, layout), (uv, layout), (dummy, READ)]);
            return Ok(());
        }
        let (Some(conv), Some(t)) = (self.q10c.as_ref(), self.tp10_eyes.as_mut()) else {
            return Err(unsupported());
        };
        let geometry = crate::q10c::Geometry {
            width: f.width,
            height: f.height,
            stride: shared.stride,
            rows: shared.rows,
            uv_offset: shared.uv_offset,
            len: shared.len,
        };
        let picture = self.imports.tp10(gpu, slot.cmd, &shared, || {
            conv.sample(gpu, geometry, shared.fd)
        })?;
        slot.frames.push(f.clone());
        slot.ahead_bound = Some(shared.buffer);
        let mut p = *p;
        params::sample_tp10(&mut p, f.height, picture.luma_bands, picture.chroma_bands);
        t.write(SLOTS + self.current, &p, picture, [dummy; 3]);
        Ok(())
    }
}
