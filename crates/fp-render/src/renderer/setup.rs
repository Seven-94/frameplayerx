//! Making the renderer: its pipelines, its descriptor sets and its slots.

use super::eyes::tp10_eyes;
use super::quads::QuadVertex;
use super::reuse::EyeFrames;
use super::{
    PANEL_FORMATS, Renderer, SHIFTS_BINDING, SKY_BINDING, SLOTS, SUBTITLES_BINDING, Slot, Tex,
};
use crate::focus::{AimFilter, ComfortFocus, FocusLog, FocusPass};
use crate::foveation::{Foveation, RateMaps};
use crate::gpu::Gpu;
use crate::hdr::PeakDetector;
use crate::mem::{self, Buffer, Image};
use crate::params::SceneParams;
use crate::peak::PeakPass;
use crate::pipeline::{self, Depth, PipelineDesc, ShadingRate};
use crate::q10c::Converter;
use crate::timing::FrameTimer;
use crate::{Result, VkContext};
use ash::vk;
use gpu_allocator::MemoryLocation;
use std::sync::Arc;

impl Renderer {
    /// `color_format` is the sRGB format of the eye targets.
    pub fn new(gpu: Arc<Gpu>, color_format: vk::Format) -> Result<Renderer> {
        let d = &gpu.device;
        // SAFETY: plain object creation on a valid device.
        unsafe {
            let pool = d
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(gpu.queue_family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
                .ctx("command pool")?;
            let sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_BUFFER,
                    descriptor_count: 16,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLER,
                    descriptor_count: 1024,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLED_IMAGE,
                    descriptor_count: 2048,
                },
            ];
            let dpool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
                        .max_sets(1024)
                        .pool_sizes(&sizes),
                    None,
                )
                .ctx("descriptor pool")?;
            let sampler = d
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .max_lod(vk::LOD_CLAMP_NONE),
                    None,
                )
                .ctx("sampler")?;

            // Fewer fragments away from the gaze, where the GPU allows it.
            let foveatable = gpu.shading_rates.is_some();
            let (video_rate, panel_rate) = if foveatable {
                (ShadingRate::Attachment, ShadingRate::Full)
            } else {
                (ShadingRate::Unused, ShadingRate::Unused)
            };
            let scene_layout = pipeline::set_layout(
                &gpu,
                &[
                    (0, vk::DescriptorType::UNIFORM_BUFFER),
                    (1, vk::DescriptorType::SAMPLER),
                    (2, vk::DescriptorType::SAMPLED_IMAGE),
                    (3, vk::DescriptorType::SAMPLED_IMAGE),
                    (4, vk::DescriptorType::SAMPLED_IMAGE),
                    (SUBTITLES_BINDING, vk::DescriptorType::SAMPLED_IMAGE),
                    (SKY_BINDING, vk::DescriptorType::SAMPLED_IMAGE),
                    (SHIFTS_BINDING, vk::DescriptorType::SAMPLED_IMAGE),
                ],
            )?;
            let scene_pl = pipeline::layout(&gpu, &[scene_layout], 4)?;
            let eye_pipe = |fragment| {
                pipeline::create(
                    &gpu,
                    &PipelineDesc {
                        spv: crate::SCENE_SPV,
                        fragment,
                        layout: scene_pl,
                        color_format,
                        depth: Depth::None,
                        vertex_stride: 0,
                        instance_stride: 0,
                        attributes: &[],
                        blend: false,
                        descriptor_buffer: false,
                        shading_rate: video_rate,
                    },
                )
            };
            let scene_pipe = eye_pipe(c"fs_main")?;
            let anti_shimmer_pipe = eye_pipe(c"fs_main_anti_shimmer")?;
            let comfort_pipe = eye_pipe(c"fs_main_comfort")?;
            let focus_pipe = pipeline::create(
                &gpu,
                &PipelineDesc {
                    spv: crate::SCENE_SPV,
                    fragment: c"fs_focus",
                    layout: scene_pl,
                    color_format: crate::focus::SAMPLES_FORMAT,
                    depth: Depth::None,
                    vertex_stride: 0,
                    instance_stride: 0,
                    attributes: &[],
                    blend: false,
                    descriptor_buffer: false,
                    shading_rate: ShadingRate::Unused,
                },
            )?;
            let tex_layout = pipeline::set_layout(
                &gpu,
                &[
                    (0, vk::DescriptorType::SAMPLER),
                    (1, vk::DescriptorType::SAMPLED_IMAGE),
                ],
            )?;
            let quad_pl = pipeline::layout(&gpu, &[tex_layout], 64)?;
            let quad_pipe = quad_pipeline(&gpu, quad_pl, color_format, Depth::None, panel_rate)?;
            let egui_pl = pipeline::layout(&gpu, &[tex_layout], 8)?;
            let egui_attrs = [
                vk::VertexInputAttributeDescription {
                    location: 0,
                    binding: 0,
                    format: vk::Format::R32G32_SFLOAT,
                    offset: 0,
                },
                vk::VertexInputAttributeDescription {
                    location: 1,
                    binding: 0,
                    format: vk::Format::R32G32_SFLOAT,
                    offset: 8,
                },
                vk::VertexInputAttributeDescription {
                    location: 2,
                    binding: 0,
                    format: vk::Format::R8G8B8A8_UNORM,
                    offset: 16,
                },
            ];
            let egui_pipe = pipeline::create(
                &gpu,
                &PipelineDesc {
                    spv: crate::EGUI_SPV,
                    fragment: c"fs_main",
                    layout: egui_pl,
                    color_format: PANEL_FORMATS[0],
                    depth: Depth::None,
                    vertex_stride: 20,
                    instance_stride: 0,
                    attributes: &egui_attrs,
                    blend: true,
                    descriptor_buffer: false,
                    shading_rate: ShadingRate::Unused,
                },
            )?;

            let mut r = Renderer {
                gpu: gpu.clone(),
                color_format,
                pool,
                dpool,
                sampler,
                scene_layout,
                scene_pl,
                scene_pipe,
                anti_shimmer_pipe,
                comfort_pipe,
                focus_pipe,
                tex_layout,
                quad_pl,
                quad_pipe,
                egui_pl,
                egui_pipe,
                video_rate,
                panel_rate,
                cinemas: Default::default(),
                cinema_loads: Default::default(),
                white: Tex {
                    image: Image::new(&gpu, 1, 1, &PANEL_FORMATS, usage_sampled(), 1, "white")?,
                    set: vk::DescriptorSet::null(),
                },
                dummy: Image::new(
                    &gpu,
                    1,
                    1,
                    &[vk::Format::R8G8B8A8_UNORM],
                    usage_sampled(),
                    1,
                    "dummy",
                )?,
                panels: Vec::new(),
                slots: Vec::new(),
                submitted: 0,
                videos: [None, None],
                video_cur: 0,
                video_gen: [0, 0],
                q10c: Converter::new(&gpu),
                tp10_eyes: None,
                subtitles: None,
                subtitles_version: 0,
                planned: None,
                last_drawn: None,
                eye_frames: EyeFrames::default(),
                rates: RateMaps::new(&gpu, SLOTS),
                foveation: Foveation::Off,
                anti_shimmer: false,
                gaze: None,
                dovi: crate::dovi::DoviPlanes::new(&gpu, 2),
                peak: PeakPass::new(&gpu, SLOTS)
                    .inspect_err(|e| log::warn!("HDR scenes aren't measured: {e}"))
                    .ok(),
                hdr_peak: PeakDetector::default(),
                peak_measured: None,
                scene_of: None,
                focus: FocusPass::new(&gpu, SLOTS)
                    .inspect_err(|e| log::warn!("comfort focus isn't measured: {e}"))
                    .ok(),
                focus_aim: AimFilter::default(),
                comfort_focus: ComfortFocus::default(),
                focus_measured: None,
                focus_log: FocusLog::default(),
                focus_drawn: [None; SLOTS],
                shown_frame: None,
                shown_pts: 0.0,
                depth3d: Default::default(),
                glow: Default::default(),
                film: Default::default(),
                crop: Default::default(),
                sky: None,
                screen_shape: None,
                timer: FrameTimer::new(&gpu, SLOTS),
                gpu_times: None,
                imports: Default::default(),
                shared_set: None,
                shared_desc: None,
                current: 0,
                recording: false,
            };
            r.white.set = r.tex_set(r.white.image.views[1])?;
            // Initialise the white and dummy images.
            let (white, dummy) = (r.white.image.image, r.dummy.image);
            r.one_shot(|gpu, cmd| {
                for (img, value) in [(white, 1.0f32), (dummy, 0.0)] {
                    mem::barrier(
                        gpu,
                        cmd,
                        img,
                        mem::range(0, 1),
                        vk::ImageLayout::UNDEFINED,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        mem::TOP,
                        mem::TRANSFER_WRITE,
                    );
                    gpu.device.cmd_clear_color_image(
                        cmd,
                        img,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &vk::ClearColorValue {
                            float32: [value; 4],
                        },
                        &[mem::range(0, 1)],
                    );
                    mem::barrier(
                        gpu,
                        cmd,
                        img,
                        mem::range(0, 1),
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                        mem::TRANSFER_WRITE,
                        mem::SHADER_READ,
                    );
                }
            })?;
            r.sky = match crate::sky::Sky::new(&r.gpu) {
                Ok(sky) => {
                    r.one_shot(|gpu, cmd| sky.prepare(gpu, cmd))?;
                    Some(sky)
                }
                Err(e) => {
                    log::warn!("no aurora: {e}");
                    None
                }
            };
            r.tp10_eyes = tp10_eyes(
                &r.gpu,
                color_format,
                r.sampler,
                r.q10c.is_some(),
                video_rate,
            );
            if r.tp10_eyes.is_some()
                && let Some(peak) = r.peak.as_mut()
                && let Err(e) = peak.measure_in_place(&r.gpu)
            {
                log::warn!("10-bit HDR read in place is converted, to be measured: {e}");
            }
            if !foveatable {
                log::info!("eye passes can't be foveated: no fragment shading rate attachments");
            }
            for _ in 0..SLOTS {
                let slot = r.new_slot()?;
                r.slots.push(slot);
            }
            Ok(r)
        }
    }

    fn new_slot(&self) -> Result<Slot> {
        let d = &self.gpu.device;
        // SAFETY: allocation from our pool; fence created signalled so the
        // first wait returns immediately.
        unsafe {
            let cmd = d
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(self.pool)
                        .command_buffer_count(1),
                )
                .ctx("command buffer")?[0];
            let fence = d
                .create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )
                .ctx("fence")?;
            let layouts = [self.scene_layout; 2];
            let sets = d
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.dpool)
                        .set_layouts(&layouts),
                )
                .ctx("scene descriptor sets")?;
            let (scene_set, ahead_set) = (sets[0], sets[1]);
            let uniform = Buffer::new(
                &self.gpu,
                size_of::<SceneParams>() as u64,
                vk::BufferUsageFlags::UNIFORM_BUFFER,
                MemoryLocation::CpuToGpu,
                "scene params",
            )?;
            let cpu = |size, usage, name| {
                Buffer::new(&self.gpu, size, usage, MemoryLocation::CpuToGpu, name)
            };
            Ok(Slot {
                cmd,
                fence,
                frame: 0,
                uniform,
                scene_set,
                scene_set_dirty: true,
                ahead_set,
                ahead_bound: None,
                video_bound: None,
                shared_bound: None,
                tp10_bound: None,
                has_video: false,
                frames: Vec::new(),
                garbage_imports: Vec::new(),
                quad_vb: cpu(64 << 10, vk::BufferUsageFlags::VERTEX_BUFFER, "quads")?,
                egui_vb: cpu(
                    1 << 20,
                    vk::BufferUsageFlags::VERTEX_BUFFER,
                    "egui vertices",
                )?,
                egui_ib: cpu(1 << 20, vk::BufferUsageFlags::INDEX_BUFFER, "egui indices")?,
                egui_vb_used: 0,
                egui_ib_used: 0,
                staging: cpu(4 << 20, vk::BufferUsageFlags::TRANSFER_SRC, "egui staging")?,
                staging_used: 0,
                garbage: Vec::new(),
                garbage_sets: Vec::new(),
                garbage_buffers: Vec::new(),
                garbage_cinemas: Vec::new(),
            })
        }
    }

    pub(crate) fn tex_set(&self, view: vk::ImageView) -> Result<vk::DescriptorSet> {
        self.tex_set_with(view, self.sampler)
    }

    pub(crate) fn tex_set_with(
        &self,
        view: vk::ImageView,
        sampler: vk::Sampler,
    ) -> Result<vk::DescriptorSet> {
        let layouts = [self.tex_layout];
        // SAFETY: allocation from our pool and writes of valid handles.
        unsafe {
            let set = self
                .gpu
                .device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(self.dpool)
                        .set_layouts(&layouts),
                )
                .ctx("texture descriptor set")?[0];
            let samplers = [vk::DescriptorImageInfo::default().sampler(sampler)];
            let images = [vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLER)
                    .image_info(&samplers),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&images),
            ];
            self.gpu.device.update_descriptor_sets(&writes, &[]);
            Ok(set)
        }
    }
}

pub(super) fn usage_sampled() -> vk::ImageUsageFlags {
    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST
}

pub(super) fn quad_pipeline(
    gpu: &Gpu,
    layout: vk::PipelineLayout,
    color_format: vk::Format,
    depth: Depth,
    shading_rate: ShadingRate,
) -> Result<vk::Pipeline> {
    let attributes = [
        vk::VertexInputAttributeDescription {
            location: 0,
            binding: 0,
            format: vk::Format::R32G32B32_SFLOAT,
            offset: std::mem::offset_of!(QuadVertex, pos) as u32,
        },
        vk::VertexInputAttributeDescription {
            location: 1,
            binding: 0,
            format: vk::Format::R32G32_SFLOAT,
            offset: std::mem::offset_of!(QuadVertex, uv) as u32,
        },
        vk::VertexInputAttributeDescription {
            location: 2,
            binding: 0,
            format: vk::Format::R32G32B32A32_SFLOAT,
            offset: std::mem::offset_of!(QuadVertex, color) as u32,
        },
    ];
    pipeline::create(
        gpu,
        &PipelineDesc {
            spv: crate::QUAD_SPV,
            fragment: c"fs_main",
            layout,
            color_format,
            depth,
            vertex_stride: size_of::<QuadVertex>() as u32,
            instance_stride: 0,
            attributes: &attributes,
            blend: true,
            descriptor_buffer: false,
            shading_rate,
        },
    )
}
