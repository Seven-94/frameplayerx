//! The video: its frames uploaded, or read where the decoder left them.

use super::Renderer;
use crate::Result;
use crate::params;
use crate::peak::PeakPass;
use crate::timing::Mark;
use crate::video::VideoPlanes;
use fp_media::VideoFrame;
use glam::Vec3;
use std::sync::Arc;

impl Renderer {
    /// Uploads the frame to show (or clears the video when `None`).
    /// Shows `frame` this frame. Each video frame is uploaded once, into
    /// whichever of the two shared image sets the frame in flight isn't
    /// reading: an 8K frame is 50 MB, and copying it for every frame slot
    /// cost the render thread its 90 Hz deadline.
    ///
    /// A frame in the decoder's own buffer ([`VideoFrame::shared`]) is read
    /// there instead, without a copy, and kept until the GPU is done with it.
    pub fn set_video(&mut self, frame: Option<&Arc<VideoFrame>>) -> Result<()> {
        self.stamp(Mark::Video);
        let r = self.show_video(frame);
        self.stamp(Mark::VideoDone);
        r
    }

    fn show_video(&mut self, frame: Option<&Arc<VideoFrame>>) -> Result<()> {
        self.shown_frame = frame.map(|f| f.id);
        self.shown_pts = frame.map_or(0.0, |f| f.pts);
        let Some(f) = frame else {
            let slot = &mut self.slots[self.current];
            if slot.has_video {
                slot.scene_set_dirty = true;
            }
            slot.has_video = false;
            slot.shared_bound = None;
            slot.tp10_bound = None;
            // Nothing playing: the decoder's buffers can go.
            self.imports.sweep(None, &mut slot.garbage_imports);
            self.shared_set = None;
            self.shared_desc = None;
            self.forget_scene();
            return Ok(());
        };
        self.note_scene(f);
        if let Some(p) = f.shared().copied() {
            let r = self.set_shared_video(f, &p);
            if let Err(e) = &r {
                log::warn!(
                    "reading the decoder's buffer failed, frames are copied from now on: {e}"
                );
                fp_media::set_shared_frames(false);
                let slot = &mut self.slots[self.current];
                slot.has_video = false;
                slot.shared_bound = None;
                slot.tp10_bound = None;
                slot.scene_set_dirty = true;
            }
            return r;
        }
        {
            let slot = &mut self.slots[self.current];
            if slot.shared_bound.take().is_some() | slot.tp10_bound.take().is_some() {
                slot.scene_set_dirty = true;
            }
            self.imports
                .sweep(self.shared_set, &mut slot.garbage_imports);
        }
        let resident = self.videos[self.video_cur]
            .as_ref()
            .is_some_and(|v| v.key == Some(f.id));
        if !resident {
            // The other set was last read by the frame before the one in
            // flight, which begin_frame has waited for.
            let target = 1 - self.video_cur;
            let slot = &mut self.slots[self.current];
            match VideoPlanes::upload(
                &mut self.videos[target],
                &self.gpu,
                slot.cmd,
                f,
                &mut slot.garbage,
                self.q10c.as_ref(),
                self.dovi.as_mut().map(|p| (p, target)),
            ) {
                Ok(recreated) => {
                    if recreated {
                        self.video_gen[target] += 1;
                    }
                    self.video_cur = target;
                    if let (Some(p), Some(v)) = (self.peak.as_mut(), self.videos[target].as_ref()) {
                        p.record(&self.gpu, slot.cmd, self.current, v);
                    }
                }
                Err(e) => {
                    log::warn!("video frame upload failed: {e}");
                    slot.has_video = false;
                    slot.scene_set_dirty = true;
                    return Err(e);
                }
            }
        }
        self.bind_video_set();
        Ok(())
    }

    /// Points this slot's scene set at the newest video image set.
    fn bind_video_set(&mut self) {
        self.shared_desc = None;
        let bound = (self.video_cur, self.video_gen[self.video_cur]);
        let slot = &mut self.slots[self.current];
        slot.tp10_bound = None;
        if slot.video_bound != Some(bound) || !slot.has_video {
            slot.scene_set_dirty = true;
            slot.video_bound = Some(bound);
        }
        slot.has_video = true;
    }

    /// Shows a frame in the decoder's buffer `p`: NV12 and Q10C sampled
    /// there by the eye passes, or Q10C converted from there into an image
    /// set where they can't.
    fn set_shared_video(&mut self, f: &Arc<VideoFrame>, p: &fp_media::SharedPicture) -> Result<()> {
        let slot = &mut self.slots[self.current];
        self.imports.sweep(Some(p.set), &mut slot.garbage_imports);
        self.shared_set = Some(p.set);
        if !slot.frames.iter().any(|g| g.id == f.id) {
            slot.frames.push(f.clone());
        }
        match f.layout {
            #[cfg(target_arch = "x86_64")]
            fp_media::PixelLayout::Nv12 | fp_media::PixelLayout::P010
                if f.dovi.is_some() || f.shared_right().is_some() =>
            {
                self.copy_shared(f, p)?;
                self.bind_video_set();
                Ok(())
            }
            fp_media::PixelLayout::Nv12 | fp_media::PixelLayout::P010 => {
                self.imports
                    .nv12(&self.gpu, slot.cmd, p, (f.width, f.height), f.layout)?;
                let desc = params::FrameDesc {
                    width: f.width,
                    height: f.height,
                    layout: f.layout,
                    color: f.color,
                };
                // The frame is bound again each time it is shown, and
                // measured once.
                if self.peak_measured != Some(f.id)
                    && let Some(peak) = self.peak.as_mut()
                    && let Some((views, layout)) = self.imports.nv12_views(p.buffer)
                {
                    peak.record_views(&self.gpu, slot.cmd, self.current, &desc, &views, layout);
                    self.peak_measured = Some(f.id);
                }
                if slot.shared_bound.map(|(b, _)| b) != Some(p.buffer) || !slot.has_video {
                    slot.scene_set_dirty = true;
                }
                slot.shared_bound = Some((p.buffer, desc));
                slot.tp10_bound = None;
                slot.video_bound = None;
                slot.has_video = true;
                self.shared_desc = Some(desc);
                Ok(())
            }
            // Dolby Vision converts to turn into HDR, and HDR does where its
            // scenes can only be measured in converted planes.
            fp_media::PixelLayout::Q10c
                if self.tp10_eyes.is_some()
                    && f.dovi.is_none()
                    && (f.color.transfer == fp_media::info::Transfer::Sdr
                        || self.peak.as_ref().is_none_or(PeakPass::measures_in_place)) =>
            {
                self.sample_shared_q10c(f, p)
            }
            fp_media::PixelLayout::Q10c => {
                self.convert_shared_q10c(f, p)?;
                self.bind_video_set();
                Ok(())
            }
            other => Err(crate::Error::Unsupported(format!(
                "decoder buffers of {other:?} frames"
            ))),
        }
    }

    /// Copies the shared frame `f`, its left or only picture `p`, into the
    /// image set the frame in flight isn't reading: two views, to be side by
    /// side, and Dolby Vision, to be turned into HDR there.
    #[cfg(target_arch = "x86_64")]
    fn copy_shared(&mut self, f: &Arc<VideoFrame>, p: &fp_media::SharedPicture) -> Result<()> {
        use crate::mem;
        use ash::vk;

        if self.videos[self.video_cur]
            .as_ref()
            .is_some_and(|v| v.key == Some(f.id))
        {
            return Ok(());
        }
        let target = 1 - self.video_cur;
        let slot = &mut self.slots[self.current];
        let gpu = &self.gpu;
        let storage = f.dovi.is_some() && self.dovi.is_some();
        if VideoPlanes::copied_outputs(
            &mut self.videos[target],
            gpu,
            f,
            storage,
            &mut slot.garbage,
        )? {
            self.video_gen[target] += 1;
        }
        let Some(set) = self.videos[target].as_mut() else {
            return Ok(());
        };
        set.key = None;
        let [luma, chroma] = set.images.as_slice() else {
            return Err(crate::Error::Unsupported("planes to copy into".into()));
        };
        let planes = [luma.image, chroma.image];
        let turn = |old, new, src, dst| {
            for image in planes {
                mem::barrier(gpu, slot.cmd, image, mem::range(0, 1), old, new, src, dst);
            }
        };
        turn(
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            mem::TOP,
            mem::TRANSFER_WRITE,
        );
        let right = f.shared_right();
        let width = if right.is_some() {
            f.width / 2
        } else {
            f.width
        };
        let mut x = 0;
        for view in [Some(p), right].into_iter().flatten() {
            let size = (width, f.height);
            self.imports
                .copy(gpu, slot.cmd, view, f.layout, planes, x, size)?;
            x += width;
        }
        turn(
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            mem::TRANSFER_WRITE,
            mem::SHADER_READ,
        );
        set.desc.color = f.color;
        if let (Some(d), Some(pass)) = (f.dovi.as_deref(), self.dovi.as_mut())
            && pass.record(gpu, slot.cmd, target, f.layout, &set.images, d)
        {
            set.desc.color = crate::dovi::COLOR;
        }
        set.key = Some(f.id);
        self.video_cur = target;
        if let (Some(peak), Some(v)) = (self.peak.as_mut(), self.videos[target].as_ref()) {
            peak.record(gpu, slot.cmd, self.current, v);
        }
        Ok(())
    }

    /// Shows the Q10C frame `f` in decoder buffer `p` by sampling it there
    /// in the eye passes ([`Tp10Eyes`]): no conversion, no image set.
    ///
    /// [`Tp10Eyes`]: crate::tp10_eyes::Tp10Eyes
    fn sample_shared_q10c(
        &mut self,
        f: &Arc<VideoFrame>,
        p: &fp_media::SharedPicture,
    ) -> Result<()> {
        let Some(conv) = self.q10c.as_ref() else {
            return Err(crate::Error::Unsupported(
                "this GPU can't show 10-bit hardware-decoded (Q10C) frames".into(),
            ));
        };
        let geometry = crate::q10c::Geometry {
            width: f.width,
            height: f.height,
            stride: p.stride,
            rows: p.rows,
            uv_offset: p.uv_offset,
            len: p.len,
        };
        let slot = &mut self.slots[self.current];
        let gpu = &self.gpu;
        let picture = self
            .imports
            .tp10(gpu, slot.cmd, p, || conv.sample(gpu, geometry, p.fd))?;
        let desc = params::FrameDesc {
            width: f.width,
            height: f.height,
            layout: f.layout,
            color: f.color,
        };
        // The frame is bound again each time it is shown, and measured once.
        if self.peak_measured != Some(f.id)
            && let Some(peak) = self.peak.as_mut()
        {
            peak.record_in_place(gpu, slot.cmd, self.current, &desc, picture);
            self.peak_measured = Some(f.id);
        }
        slot.tp10_bound = Some((p.buffer, desc));
        slot.shared_bound = None;
        slot.video_bound = None;
        if !slot.has_video {
            slot.scene_set_dirty = true;
        }
        slot.has_video = true;
        self.shared_desc = Some(desc);
        Ok(())
    }

    /// Converts the Q10C frame `f` in decoder buffer `p` into the image set
    /// the frame in flight isn't reading, as copied ones are (`set_video`).
    fn convert_shared_q10c(
        &mut self,
        f: &Arc<VideoFrame>,
        p: &fp_media::SharedPicture,
    ) -> Result<()> {
        if self.videos[self.video_cur]
            .as_ref()
            .is_some_and(|v| v.key == Some(f.id))
        {
            return Ok(());
        }
        let Some(conv) = self.q10c.as_ref() else {
            return Err(crate::Error::Unsupported(
                "this GPU can't show 10-bit hardware-decoded (Q10C) frames".into(),
            ));
        };
        let target = 1 - self.video_cur;
        let slot = &mut self.slots[self.current];
        if VideoPlanes::q10c_outputs(&mut self.videos[target], &self.gpu, f, &mut slot.garbage)? {
            self.video_gen[target] += 1;
            self.imports
                .sweep_target((target, self.video_gen[target]), &mut slot.garbage_imports);
        }
        let Some(set) = self.videos[target].as_mut() else {
            return Ok(());
        };
        let geometry = crate::q10c::Geometry {
            width: f.width,
            height: f.height,
            stride: p.stride,
            rows: p.rows,
            uv_offset: p.uv_offset,
            len: p.len,
        };
        let gpu = &self.gpu;
        let picture = self.imports.q10c(p, (target, self.video_gen[target]), || {
            conv.import(gpu, geometry, p.fd, &set.images)
        })?;
        set.desc.color = if conv.record(
            gpu,
            slot.cmd,
            &mut [(picture, 0)],
            &set.images,
            f.dovi.as_deref(),
        ) {
            crate::dovi::COLOR
        } else {
            f.color
        };
        set.key = Some(f.id);
        self.video_cur = target;
        // HDR frames are measured in the converted planes, as copied ones are.
        if let (Some(peak), Some(v)) = (self.peak.as_mut(), self.videos[target].as_ref()) {
            peak.record(&self.gpu, slot.cmd, self.current, v);
        }
        Ok(())
    }

    /// Whether hardware-decoded 10-bit HEVC ([`fp_media::PixelLayout::Q10c`]
    /// frames) can be shown; see [`fp_media::set_hevc_10bit_hardware`].
    pub fn shows_q10c(&self) -> bool {
        self.q10c.is_some()
    }

    /// The flat screen last drawn, once a frame of it has been: its width
    /// and height in metres, and how far round it curves (radians across
    /// its width). Its shape follows the picture's, bars cropped off.
    pub fn screen_shape(&self) -> Option<Vec3> {
        self.screen_shape
    }

    /// The HDR scene peak in nits that tone mapping uses now.
    pub fn hdr_peak(&self) -> f32 {
        self.hdr_peak.peak_nits()
    }

    /// The video shown last, if it is HDR: its transfer and the scene peak
    /// in nits tone mapping uses.
    pub fn hdr_scene(&self) -> Option<(fp_media::info::Transfer, f32)> {
        let desc = match self.shared_desc {
            Some(desc) => desc,
            None => self.videos[self.video_cur].as_ref()?.desc,
        };
        (desc.color.transfer != fp_media::info::Transfer::Sdr)
            .then(|| (desc.color.transfer, self.hdr_peak.peak_nits()))
    }

    /// Forgets what was measured of the last video, ignoring measurements
    /// still on their way.
    fn forget_scene(&mut self) {
        self.glow.reset();
        self.film.reset();
        self.depth3d.reset();
        self.crop.reset();
        self.scene_of = None;
        self.forget_measured();
    }

    fn forget_measured(&mut self) {
        self.hdr_peak.reset();
        self.peak_measured = None;
        if let Some(p) = self.peak.as_mut() {
            p.discard();
        }
        self.comfort_focus.reset();
        if let Some(f) = self.focus.as_mut() {
            f.discard();
        }
    }

    /// Starts the HDR peak and comfort focus afresh with a frame of another
    /// size or layout: most likely another video. How a frame is read says
    /// nothing of that, as the decoder lends most of a video's buffers and
    /// copies a picture out whenever it runs short.
    fn note_scene(&mut self, f: &VideoFrame) {
        let of = Some((f.width, f.height, f.layout));
        if self.scene_of != of {
            self.forget_measured();
            self.scene_of = of;
        }
    }

    /// Whether this GPU reads frames in the hardware decoder's own buffers
    /// instead of copies; see [`fp_media::set_shared_frames`].
    pub fn reads_decoder_buffers(&self) -> bool {
        #[cfg(target_arch = "x86_64")]
        if self.gpu.decoder.is_some() {
            return true;
        }
        #[cfg(windows)]
        return self.gpu.memory_win32.is_some();
        #[cfg(not(windows))]
        self.gpu.memory_fd.is_some()
    }

    /// The video image set this slot shows, if any.
    pub(super) fn slot_video(&self, slot: usize) -> Option<&VideoPlanes> {
        let s = &self.slots[slot];
        if !s.has_video {
            return None;
        }
        self.videos[s.video_bound?.0].as_ref()
    }
}
