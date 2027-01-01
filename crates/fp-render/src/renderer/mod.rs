//! Frame recording: video upload, egui panels, and the two eye passes.
//!
//! Two frame slots are in flight. Per-slot resources (command buffer,
//! uniform buffer, video planes, vertex buffers) are reused only after the
//! slot's fence signals. Images freed during a frame go to that slot's
//! garbage list and are destroyed when the slot comes round again, by which
//! time no submitted frame can still read them.

mod depth;
mod eyes;
mod panels;
mod quads;
mod reuse;
mod rooms;
mod setup;
mod video;

pub use panels::SubtitleOverlay;
pub use quads::{QuadDraw, QuadTexture};
pub use reuse::{EyeFrames, Redraw};

use crate::cinema::Cinema;
use crate::cinema_mesh::RoomData;
use crate::focus::{AimFilter, ComfortFocus, FocusLog, FocusPass};
use crate::foveation::{Foveation, RateMaps};
use crate::gpu::Gpu;
use crate::hdr::PeakDetector;
use crate::mem::{Buffer, Image};
use crate::params;
use crate::peak::PeakPass;
use crate::pipeline::ShadingRate;
use crate::q10c::Converter;
use crate::timing::{FrameTimer, GpuTimes, Mark};
use crate::tp10_eyes::Tp10Eyes;
use crate::video::VideoPlanes;
use crate::{CinemaRoom, Result, VkContext};
use ash::vk;
use egui::epaint::TextureId;
use eyes::Planned;
use fp_media::VideoFrame;
use glam::{Mat4, Vec3};
use gpu_allocator::MemoryLocation;
use reuse::{Shows, Still};
use std::collections::HashMap;
use std::sync::Arc;
use std::thread::JoinHandle;

const SLOTS: usize = 2;
/// The eye passes' binding for styled subtitles (`scene.wgsl`), past the
/// planes of every pipeline.
pub(crate) const SUBTITLES_BINDING: u32 = 14;
/// The aurora's panorama ([`crate::sky`]), past the subtitles.
pub(crate) const SKY_BINDING: u32 = 15;
/// Where each eye reads a 2D video shown in 3D, past the aurora.
pub(crate) const SHIFTS_BINDING: u32 = 16;
const ROOMS: usize = CinemaRoom::ALL.len();
/// Linear-light background format of eye targets.
pub const PANEL_FORMATS: [vk::Format; 2] = [vk::Format::R8G8B8A8_UNORM, vk::Format::R8G8B8A8_SRGB];

/// Camera for one eye.
#[derive(Clone, Copy, Debug)]
pub struct EyeView {
    /// World → eye.
    pub view: Mat4,
    /// Eye → Vulkan clip space (see [`crate::math::projection`]).
    pub proj: Mat4,
}

/// Where an eye is rendered: an OpenXR swapchain image or an offscreen image.
#[derive(Clone, Copy, Debug)]
pub struct EyeTarget {
    pub image: vk::Image,
    /// sRGB colour view.
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    /// Layout to leave the image in (COLOR_ATTACHMENT_OPTIMAL for OpenXR).
    pub final_layout: vk::ImageLayout,
}

pub type PanelId = usize;

struct Tex {
    image: Image,
    set: vk::DescriptorSet,
}

struct Panel {
    image: Image,
    set: vk::DescriptorSet,
    textures: HashMap<TextureId, Tex>,
    painted: bool,
    /// Bumped by every paint, so copies of the picture know when to update.
    version: u64,
}

struct Slot {
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    /// The frame `fence` was last submitted with.
    frame: u64,
    uniform: Buffer,
    scene_set: vk::DescriptorSet,
    scene_set_dirty: bool,
    /// The same for a frame still waiting to be shown, drawn for its depth,
    /// and the decoder buffer it is read in.
    ahead_set: vk::DescriptorSet,
    ahead_bound: Option<u64>,
    /// The video image set (index, generation) the scene set points at.
    video_bound: Option<(usize, u64)>,
    /// Or the NV12 decoder buffer it points at, read in place
    /// ([`crate::shared`]), and that frame's description.
    shared_bound: Option<(u64, params::FrameDesc)>,
    /// Or the Q10C decoder buffer the TP10 eye pipeline samples
    /// ([`Tp10Eyes`]), and that frame's description.
    tp10_bound: Option<(u64, params::FrameDesc)>,
    has_video: bool,
    /// Frames in the decoder's buffers this slot's submission reads: kept
    /// until its fence signals, which gives the buffers back.
    frames: Vec<Arc<VideoFrame>>,
    /// Imports of decoder buffers to destroy with the garbage.
    garbage_imports: Vec<crate::shared::Imported>,
    quad_vb: Buffer,
    egui_vb: Buffer,
    egui_ib: Buffer,
    egui_vb_used: u64,
    egui_ib_used: u64,
    staging: Buffer,
    staging_used: u64,
    garbage: Vec<Image>,
    garbage_sets: Vec<vk::DescriptorSet>,
    garbage_buffers: Vec<Buffer>,
    /// Rooms let go of while a frame might still draw them.
    garbage_cinemas: Vec<Cinema>,
}

pub struct Renderer {
    gpu: Arc<Gpu>,
    color_format: vk::Format,
    pool: vk::CommandPool,
    dpool: vk::DescriptorPool,
    sampler: vk::Sampler,
    scene_layout: vk::DescriptorSetLayout,
    scene_pl: vk::PipelineLayout,
    scene_pipe: vk::Pipeline,
    /// The eye passes for a flat picture with anti-shimmer
    /// (`fs_main_anti_shimmer`).
    anti_shimmer_pipe: vk::Pipeline,
    /// The eye passes with comfort focus (`fs_main_comfort`).
    comfort_pipe: vk::Pipeline,
    /// Comfort focus's samples (`fs_focus`), with the eye passes' bindings.
    focus_pipe: vk::Pipeline,
    tex_layout: vk::DescriptorSetLayout,
    quad_pl: vk::PipelineLayout,
    quad_pipe: vk::Pipeline,
    egui_pl: vk::PipelineLayout,
    egui_pipe: vk::Pipeline,
    /// How the video's and the panels' pipelines meet the shading rates.
    video_rate: ShadingRate,
    panel_rate: ShadingRate,
    /// Each [`CinemaRoom`] once loaded, and while loading.
    cinemas: [Option<Cinema>; ROOMS],
    cinema_loads: [Option<JoinHandle<Result<RoomData>>>; ROOMS],
    white: Tex,
    dummy: Image,
    panels: Vec<Option<Panel>>,
    slots: Vec<Slot>,
    /// Frames submitted so far.
    submitted: u64,
    /// Two video image sets shared by the slots (see `set_video`), which
    /// is newest, and how often each was recreated.
    videos: [Option<VideoPlanes>; 2],
    video_cur: usize,
    video_gen: [u64; 2],
    /// Shows hardware-decoded 10-bit frames, on GPUs that can.
    q10c: Option<Converter>,
    /// Samples 10-bit frames read in place without converting them.
    tp10_eyes: Option<Tp10Eyes>,
    /// Styled subtitles over a flat picture, and where on it.
    subtitles: Option<(Image, [f32; 4])>,
    /// Counts the changes of `subtitles`.
    subtitles_version: u64,
    /// The eye passes [`Renderer::prepare`] worked out, to record or reuse.
    planned: Option<Planned>,
    /// What the eye pictures last drawn show, and where the eyes were.
    last_drawn: Option<(Shows, Still)>,
    eye_frames: EyeFrames,
    /// Each eye's shading rates, where the GPU takes them.
    rates: Option<RateMaps>,
    foveation: Foveation,
    anti_shimmer: bool,
    /// Where the eyes look, in the play space ([`Renderer::set_gaze`]).
    gaze: Option<Vec3>,
    /// Turns the Dolby Vision pictures the CPU uploads into BT.2020 PQ;
    /// without it they show in the wrong colours.
    dovi: Option<crate::dovi::DoviPlanes>,
    /// Measures HDR frames for `hdr_peak`; without it HDR keeps the
    /// default peak.
    peak: Option<PeakPass>,
    hdr_peak: PeakDetector,
    /// The frame last measured for it in the decoder's buffer
    /// ([`fp_media::VideoFrame::id`]).
    peak_measured: Option<u64>,
    /// The size and layout of the last frame, by which another video is told
    /// ([`Renderer::note_scene`]).
    scene_of: Option<(u32, u32, fp_media::PixelLayout)>,
    /// Measures stereo disparity at the gaze point for comfort focus.
    focus: Option<FocusPass>,
    focus_aim: AimFilter,
    comfort_focus: ComfortFocus,
    /// When comfort focus last measured, where it aimed (play space) and the
    /// video frame it read.
    focus_measured: Option<(std::time::Instant, Vec3, Option<u64>)>,
    /// What comfort focus did lately, for the log ([`Renderer::focus_line`]),
    /// and whether each slot's frame in flight was drawn with it: with a
    /// measurement, or without.
    focus_log: FocusLog,
    focus_drawn: [Option<bool>; SLOTS],
    /// The video frame shown ([`fp_media::VideoFrame::id`]).
    shown_frame: Option<u64>,
    /// When it is due ([`fp_media::VideoFrame::pts`]).
    shown_pts: f64,
    depth3d: crate::depth3d::Depth3d,
    glow: crate::glow::Glow,
    film: crate::film::FilmLight,
    crop: crate::crop::Crop,
    /// The aurora round a flat screen; none where it couldn't be made.
    sky: Option<crate::sky::Sky>,
    /// The flat screen last drawn (see [`Renderer::screen_shape`]).
    screen_shape: Option<Vec3>,
    /// Times each frame's parts on the GPU, where it has timestamps.
    timer: Option<FrameTimer>,
    /// The parts of the last frame the GPU finished.
    gpu_times: Option<GpuTimes>,
    /// Decoder buffers imported to be read in place.
    imports: crate::shared::Imports,
    /// The decoder buffer set of the last shared frame, whose imports stay
    /// while frames come copied now and then.
    shared_set: Option<u64>,
    /// What the frame shown last is, when the eye passes read it in the
    /// decoder's buffer: such frames have no image set to ask.
    shared_desc: Option<params::FrameDesc>,
    current: usize,
    recording: bool,
}

impl Renderer {
    pub fn gpu(&self) -> &Arc<Gpu> {
        &self.gpu
    }

    pub fn color_format(&self) -> vk::Format {
        self.color_format
    }

    /// Records and runs commands immediately, waiting for completion.
    pub fn one_shot(&self, f: impl FnOnce(&Gpu, vk::CommandBuffer)) -> Result<()> {
        let d = &self.gpu.device;
        // SAFETY: temporary command buffer and fence, freed before returning,
        // once nothing was submitted or its wait is over.
        unsafe {
            let cmds = d
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .command_buffer_count(1),
                )
                .ctx("one-shot command buffer")?;
            let r = self.run_and_wait(&cmds, f);
            d.free_command_buffers(self.pool, &cmds);
            r
        }
    }

    /// Records `f` into the first of `cmds`, runs it and waits for it.
    ///
    /// # Safety
    /// `cmds` holds one command buffer, new from our pool.
    unsafe fn run_and_wait(
        &self,
        cmds: &[vk::CommandBuffer],
        f: impl FnOnce(&Gpu, vk::CommandBuffer),
    ) -> Result<()> {
        let d = &self.gpu.device;
        // SAFETY: a new command buffer, and a fence destroyed once its wait is
        // over or nothing was submitted with it.
        unsafe {
            d.begin_command_buffer(
                cmds[0],
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .ctx("begin")?;
            f(&self.gpu, cmds[0]);
            d.end_command_buffer(cmds[0]).ctx("end")?;
            let fence = d
                .create_fence(&vk::FenceCreateInfo::default(), None)
                .ctx("fence")?;
            let submit = [vk::SubmitInfo::default().command_buffers(cmds)];
            let r = d
                .queue_submit(self.gpu.queue, &submit, fence)
                .ctx("submit")
                .and_then(|()| d.wait_for_fences(&[fence], true, u64::MAX).ctx("wait"));
            d.destroy_fence(fence, None);
            r
        }
    }

    /// Waits for the next slot and starts recording.
    pub fn begin_frame(&mut self) -> Result<()> {
        self.current = (self.current + 1) % SLOTS;
        let d = &self.gpu.device;
        let slot = &mut self.slots[self.current];
        // SAFETY: the slot's previous submission is complete after the wait,
        // so its resources and garbage can be reused/destroyed.
        unsafe {
            d.wait_for_fences(&[slot.fence], true, u64::MAX)
                .ctx("wait for frame")?;
            for mut img in slot.garbage.drain(..) {
                img.destroy(&self.gpu);
            }
            if !slot.garbage_sets.is_empty() {
                let _ = d.free_descriptor_sets(self.dpool, &slot.garbage_sets);
                slot.garbage_sets.clear();
            }
            for mut b in slot.garbage_buffers.drain(..) {
                b.destroy(&self.gpu);
            }
            for mut i in slot.garbage_imports.drain(..) {
                i.destroy(&self.gpu);
            }
            for room in slot.garbage_cinemas.drain(..) {
                room.destroy(&self.gpu);
            }
            // Its decoder buffers go back to the decoder.
            slot.frames.clear();
            // A decoder buffer is read only in a frame that took it over
            // (set_video), so the binding doesn't carry over.
            if slot.shared_bound.take().is_some() | slot.tp10_bound.take().is_some() {
                slot.has_video = false;
                slot.scene_set_dirty = true;
            }
            d.reset_command_buffer(slot.cmd, vk::CommandBufferResetFlags::empty())
                .ctx("reset")?;
            d.begin_command_buffer(
                slot.cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )
            .ctx("begin frame")?;
        }
        slot.egui_vb_used = 0;
        slot.egui_ib_used = 0;
        slot.staging_used = 0;
        let cmd = slot.cmd;
        if let Some(hist) = self.peak.as_mut().and_then(|p| p.take(self.current)) {
            self.hdr_peak.add(&hist);
        }
        if let Some((scores, along)) = self.focus.as_mut().and_then(|f| f.take(self.current)) {
            let gave = self.comfort_focus.ingest(&scores, along);
            self.focus_log.read_back(gave);
        }
        if let Some(measured) = self.glow.read(self.current) {
            self.crop.measured(measured.bars);
            self.film.measured(measured.film);
        }
        self.depth3d.read(self.current);
        if let Some(t) = self.timer.as_mut() {
            // Read before `begin` resets the queries for this frame.
            self.gpu_times = t.read(&self.gpu, self.current);
            t.begin(&self.gpu, cmd, self.current);
        }
        if let Some(measured) = self.focus_drawn[self.current].take()
            && let Some(ms) = self.gpu_times.and_then(|t| t.eyes)
        {
            self.focus_log.gpu(measured, ms);
        }
        self.recording = true;
        Ok(())
    }

    /// The parts of the last frame the GPU finished, two frames back.
    pub fn gpu_times(&self) -> Option<GpuTimes> {
        self.gpu_times
    }

    /// What comfort focus did since the last call, as one line for the log:
    /// how often it measured and how many of those gave a distance, what is
    /// in focus, how often the eyes aimed and what a measurement costs.
    /// `None` when no frame was drawn with it.
    pub fn focus_line(&mut self) -> Option<String> {
        self.focus_log
            .take_line(std::time::Instant::now(), self.comfort_focus.in_focus())
    }

    fn stamp(&mut self, mark: Mark) {
        if !self.recording {
            return;
        }
        let cmd = self.slots[self.current].cmd;
        if let Some(t) = self.timer.as_mut() {
            t.stamp(&self.gpu, cmd, self.current, mark);
        }
    }

    fn staging_alloc(&mut self, bytes: &[u8]) -> Result<(vk::Buffer, u64)> {
        let slot = &mut self.slots[self.current];
        let need = slot.staging_used + bytes.len() as u64 + 256;
        if need > slot.staging.size {
            let bigger = Buffer::new(
                &self.gpu,
                need.max(slot.staging.size * 2),
                vk::BufferUsageFlags::TRANSFER_SRC,
                MemoryLocation::CpuToGpu,
                "egui staging",
            )?;
            let old = std::mem::replace(&mut slot.staging, bigger);
            slot.garbage_buffers.push(old);
            // Earlier copies this frame reference the old buffer; it stays
            // alive until the slot comes round again.
            slot.staging_used = 0;
        }
        let off = (slot.staging_used + 15) & !15;
        slot.staging.bytes()[off as usize..off as usize + bytes.len()].copy_from_slice(bytes);
        slot.staging_used = off + bytes.len() as u64;
        Ok((slot.staging.buffer, off))
    }

    /// How much the next [`Renderer::draw`]s give up away from the gaze;
    /// nothing where the GPU can't shade at lower rates.
    pub fn set_foveation(&mut self, level: Foveation) {
        if level != self.foveation {
            log::info!("eye passes foveated: {level:?}");
            self.foveation = level;
        }
    }

    /// Averages the video's pixels under each of a flat screen's in the next
    /// [`Renderer::draw`]s, so fine detail holds still as the head moves.
    pub fn set_anti_shimmer(&mut self, on: bool) {
        if on != self.anti_shimmer {
            log::info!("anti-shimmer: {on}");
            self.anti_shimmer = on;
        }
    }

    /// The direction the eyes look, in the play space, for the next
    /// [`Renderer::draw`]s: foveated eye passes are sharp around it. `None`
    /// (no eye tracking) looks straight ahead through each lens.
    pub fn set_gaze(&mut self, gaze: Option<Vec3>) {
        self.gaze = gaze;
    }

    /// Lights the background round a flat screen with the picture's edge
    /// colours, or not with `None`. It shows only on an opaque background,
    /// not in a cinema or with a chroma key.
    pub fn set_screen_glow(&mut self, glow: Option<crate::ScreenGlow>) {
        self.glow.set(glow);
    }

    /// Crops a flat video's black bars off its screen.
    pub fn set_crop_bars(&mut self, on: bool) {
        self.crop.set(on);
    }

    /// Ends recording and submits the frame.
    pub fn end_frame(&mut self) -> Result<()> {
        let slot = &self.slots[self.current];
        if let Some((buffer, _)) = slot.shared_bound {
            // Acquired in set_video; released to the decoder once read.
            self.imports.release_nv12(&self.gpu, slot.cmd, buffer);
        }
        if let Some((buffer, _)) = slot.tp10_bound {
            self.imports.release_tp10(&self.gpu, slot.cmd, buffer);
        }
        if let Some(buffer) = self.slots[self.current].ahead_bound.take() {
            let cmd = self.slots[self.current].cmd;
            self.imports.release_nv12(&self.gpu, cmd, buffer);
            self.imports.release_tp10(&self.gpu, cmd, buffer);
        }
        self.stamp(Mark::End);
        let slot = &self.slots[self.current];
        let d = &self.gpu.device;
        // SAFETY: the command buffer is recording; fence is unsignalled after reset.
        unsafe {
            d.end_command_buffer(slot.cmd).ctx("end frame")?;
            d.reset_fences(&[slot.fence]).ctx("reset fence")?;
            let cmds = [slot.cmd];
            d.queue_submit(
                self.gpu.queue,
                &[vk::SubmitInfo::default().command_buffers(&cmds)],
                slot.fence,
            )
            .ctx("submit frame")?;
        }
        self.submitted += 1;
        self.slots[self.current].frame = self.submitted;
        self.recording = false;
        Ok(())
    }

    /// The number of the frame being recorded, for [`Self::finished`].
    pub fn frame(&self) -> u64 {
        self.submitted + 1
    }

    /// Whether the GPU is done with the frame numbered `frame`.
    pub fn finished(&self, frame: u64) -> bool {
        if frame > self.submitted {
            return false;
        }
        // A slot taken over by a later frame waited for this one first.
        self.slots.iter().filter(|s| s.frame == frame).all(|s| {
            // SAFETY: the fence is ours, and submitted.
            unsafe { self.gpu.device.get_fence_status(s.fence) }.unwrap_or(false)
        })
    }

    /// Waits for the GPU to be done with the frame just submitted.
    pub fn wait_finished(&self) -> Result<()> {
        // SAFETY: the fence is ours, and submitted.
        unsafe {
            self.gpu
                .device
                .wait_for_fences(&[self.slots[self.current].fence], true, u64::MAX)
                .ctx("wait for the submitted frame")
        }
    }

    /// Blocks until all submitted frames are done.
    pub fn wait_idle(&self) {
        self.gpu.wait_idle();
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.gpu.wait_idle();
        let gpu = self.gpu.clone();
        let d = &gpu.device;
        // SAFETY: the device is idle; everything below was created by us.
        unsafe {
            for v in &mut self.videos {
                if let Some(mut v) = v.take() {
                    v.destroy(&gpu);
                }
            }
            if let Some(mut c) = self.q10c.take() {
                c.destroy(&gpu);
            }
            if let Some(mut p) = self.dovi.take() {
                p.destroy(&gpu);
            }
            if let Some(mut p) = self.peak.take() {
                p.destroy(&gpu);
            }
            if let Some(mut f) = self.focus.take() {
                f.destroy(&gpu);
            }
            self.glow.destroy(&gpu);
            self.depth3d.destroy(&gpu);
            if let Some(mut s) = self.sky.take() {
                s.destroy(&gpu);
            }
            if let Some(mut t) = self.timer.take() {
                t.destroy(&gpu);
            }
            if let Some(mut t) = self.tp10_eyes.take() {
                t.destroy(&gpu);
            }
            for room in &mut self.cinemas {
                if let Some(room) = room.take() {
                    room.destroy(&gpu);
                }
            }
            if let Some(mut m) = self.rates.take() {
                m.destroy(&gpu);
            }
            self.imports.destroy(&gpu);
            for mut s in self.slots.drain(..) {
                for mut i in s.garbage.drain(..) {
                    i.destroy(&gpu);
                }
                for mut i in s.garbage_imports.drain(..) {
                    i.destroy(&gpu);
                }
                for mut b in s.garbage_buffers.drain(..) {
                    b.destroy(&gpu);
                }
                for room in s.garbage_cinemas.drain(..) {
                    room.destroy(&gpu);
                }
                for mut b in [s.uniform, s.quad_vb, s.egui_vb, s.egui_ib, s.staging] {
                    b.destroy(&gpu);
                }
                d.destroy_fence(s.fence, None);
            }
            for p in self.panels.drain(..).flatten() {
                let mut img = p.image;
                img.destroy(&gpu);
                for (_, mut t) in p.textures {
                    t.image.destroy(&gpu);
                }
            }
            self.white.image.destroy(&gpu);
            self.dummy.destroy(&gpu);
            if let Some((mut image, _)) = self.subtitles.take() {
                image.destroy(&gpu);
            }
            for p in [
                self.scene_pipe,
                self.anti_shimmer_pipe,
                self.comfort_pipe,
                self.focus_pipe,
                self.quad_pipe,
                self.egui_pipe,
            ] {
                d.destroy_pipeline(p, None);
            }
            for l in [self.scene_pl, self.quad_pl, self.egui_pl] {
                d.destroy_pipeline_layout(l, None);
            }
            d.destroy_descriptor_set_layout(self.scene_layout, None);
            d.destroy_descriptor_set_layout(self.tex_layout, None);
            d.destroy_sampler(self.sampler, None);
            d.destroy_descriptor_pool(self.dpool, None);
            d.destroy_command_pool(self.pool, None);
        }
    }
}
