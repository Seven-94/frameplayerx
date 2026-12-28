//! The eye passes for a Q10C picture sampled in the decoder's buffer: the
//! scene shader built with `planes_tp10.wgsl`, so a 10-bit frame needs no
//! conversion pass. Its TP10 texture descriptors exist only as bytes
//! ([`crate::q10c`]), which only a descriptor buffer can hold, and a
//! pipeline reading one descriptor buffer reads all its descriptors from
//! them: so each frame slot has its own, with the scene's parameters in a
//! buffer with a device address beside it.

use crate::gpu::Gpu;
use crate::mem::AddressedBuffer;
use crate::params::SceneParams;
use crate::pipeline::{self, Depth, PipelineDesc, ShadingRate};
use crate::q10c::Sampled;
use crate::{Error, Result, VkContext};
use ash::vk;

/// Binding of the first luma band; the chroma bands follow the luma ones.
const LUMA: u32 = 2;
const BINDINGS: u32 = crate::renderer::SHIFTS_BINDING + 1;

/// One frame slot's descriptors and parameters, mapped for the CPU.
struct SlotBuffers {
    descriptors: AddressedBuffer,
    params: AddressedBuffer,
}

pub(crate) struct Tp10Eyes {
    db: ash::ext::descriptor_buffer::Device,
    set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// The eye passes for a flat picture with anti-shimmer
    /// (`fs_main_anti_shimmer`).
    anti_shimmer_pipeline: vk::Pipeline,
    /// The eye passes with comfort focus (`fs_main_comfort`).
    comfort_pipeline: vk::Pipeline,
    /// Comfort focus's samples (`fs_focus`), read as the eye passes read.
    focus_pipeline: vk::Pipeline,
    /// The eye passes over the cinema, without and with anti-shimmer, made
    /// on its first use.
    cinema_pipelines: [vk::Pipeline; 2],
    set_size: u64,
    /// Where each binding's descriptor is in a slot's buffer.
    offsets: Vec<usize>,
    sampled_size: usize,
    slots: Vec<SlotBuffers>,
}

impl Tp10Eyes {
    /// The pipeline and `slots` frame slots' buffers, drawing into
    /// `color_format` and sampling through `sampler`.
    pub fn new(
        gpu: &Gpu,
        color_format: vk::Format,
        sampler: vk::Sampler,
        slots: usize,
        shading_rate: ShadingRate,
    ) -> Result<Tp10Eyes> {
        let mut t = Tp10Eyes {
            db: ash::ext::descriptor_buffer::Device::new(&gpu.instance, &gpu.device),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            anti_shimmer_pipeline: vk::Pipeline::null(),
            comfort_pipeline: vk::Pipeline::null(),
            focus_pipeline: vk::Pipeline::null(),
            cinema_pipelines: [vk::Pipeline::null(); 2],
            set_size: 0,
            offsets: Vec::new(),
            sampled_size: 0,
            slots: Vec::new(),
        };
        if let Err(e) = t.create(gpu, color_format, sampler, slots, shading_rate) {
            t.destroy(gpu);
            return Err(e);
        }
        Ok(t)
    }

    fn create(
        &mut self,
        gpu: &Gpu,
        color_format: vk::Format,
        sampler: vk::Sampler,
        slots: usize,
        shading_rate: ShadingRate,
    ) -> Result<()> {
        let mut dbp = vk::PhysicalDeviceDescriptorBufferPropertiesEXT::default();
        let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut dbp);
        // SAFETY: valid physical device.
        unsafe {
            gpu.instance
                .get_physical_device_properties2(gpu.pdev, &mut p2);
        }
        self.sampled_size = dbp.sampled_image_descriptor_size;
        if self.sampled_size != 64 {
            return Err(Error::Unsupported(format!(
                "{}-byte texture descriptors",
                self.sampled_size
            )));
        }
        let bindings: Vec<_> = (0..BINDINGS)
            .map(|b| {
                let ty = match b {
                    0 => vk::DescriptorType::UNIFORM_BUFFER,
                    1 => vk::DescriptorType::SAMPLER,
                    _ => vk::DescriptorType::SAMPLED_IMAGE,
                };
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b)
                    .descriptor_type(ty)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            })
            .collect();
        let d = &gpu.device;
        // SAFETY: plain object creation on a valid device; everything made
        // here is destroyed by `destroy`.
        unsafe {
            self.set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default()
                        .flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT)
                        .bindings(&bindings),
                    None,
                )
                .ctx("TP10 eye descriptor set layout")?;
            self.set_size = self
                .db
                .get_descriptor_set_layout_size(self.set_layout)
                .next_multiple_of(dbp.descriptor_buffer_offset_alignment.max(1));
            self.offsets = (0..BINDINGS)
                .map(|b| {
                    self.db
                        .get_descriptor_set_layout_binding_offset(self.set_layout, b)
                        as usize
                })
                .collect();
        }
        self.layout = pipeline::layout(gpu, &[self.set_layout], 4)?;
        self.focus_pipeline = pipeline::create(
            gpu,
            &PipelineDesc {
                spv: crate::SCENE_TP10_SPV,
                fragment: c"fs_focus",
                layout: self.layout,
                color_format: crate::focus::SAMPLES_FORMAT,
                depth: Depth::None,
                vertex_stride: 0,
                instance_stride: 0,
                attributes: &[],
                blend: false,
                descriptor_buffer: true,
                shading_rate: ShadingRate::Unused,
            },
        )?;
        let layout = self.layout;
        let eyes = |fragment| {
            pipeline::create(
                gpu,
                &PipelineDesc {
                    spv: crate::SCENE_TP10_SPV,
                    fragment,
                    layout,
                    color_format,
                    depth: Depth::None,
                    vertex_stride: 0,
                    instance_stride: 0,
                    attributes: &[],
                    blend: false,
                    descriptor_buffer: true,
                    shading_rate,
                },
            )
        };
        self.pipeline = eyes(c"fs_main")?;
        self.anti_shimmer_pipeline = eyes(c"fs_main_anti_shimmer")?;
        self.comfort_pipeline = eyes(c"fs_main_comfort")?;
        for _ in 0..slots {
            let s = self.slot_buffers(gpu, &dbp, sampler)?;
            self.slots.push(s);
        }
        Ok(())
    }

    pub fn prepare_cinema(
        &mut self,
        gpu: &Gpu,
        color_format: vk::Format,
        shading_rate: ShadingRate,
    ) -> Result<()> {
        for (pipe, fragment) in self
            .cinema_pipelines
            .iter_mut()
            .zip([c"fs_main", c"fs_main_anti_shimmer"])
        {
            if *pipe != vk::Pipeline::null() {
                continue;
            }
            *pipe = pipeline::create(
                gpu,
                &PipelineDesc {
                    spv: crate::SCENE_TP10_SPV,
                    fragment,
                    layout: self.layout,
                    color_format,
                    // Behind the seats in front, at `cinema::screen_depth`.
                    depth: Depth::Tested,
                    vertex_stride: 0,
                    instance_stride: 0,
                    attributes: &[],
                    blend: true,
                    descriptor_buffer: true,
                    shading_rate,
                },
            )?;
        }
        Ok(())
    }

    /// A slot's descriptor buffer and parameter buffer, with the parameters'
    /// and the sampler's descriptors written once for good.
    fn slot_buffers(
        &self,
        gpu: &Gpu,
        dbp: &vk::PhysicalDeviceDescriptorBufferPropertiesEXT,
        sampler: vk::Sampler,
    ) -> Result<SlotBuffers> {
        let params_size = size_of::<SceneParams>() as u64;
        let mut descriptors = AddressedBuffer::new(
            gpu,
            self.set_size,
            vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT
                | vk::BufferUsageFlags::SAMPLER_DESCRIPTOR_BUFFER_EXT,
        )?;
        let params =
            match AddressedBuffer::new(gpu, params_size, vk::BufferUsageFlags::UNIFORM_BUFFER) {
                Ok(b) => b,
                Err(e) => {
                    descriptors.destroy(gpu);
                    return Err(e);
                }
            };
        let ubo = vk::DescriptorAddressInfoEXT::default()
            .address(params.address)
            .range(params_size);
        let set = descriptors.bytes();
        // SAFETY: the buffer and the sampler are valid, and each destination
        // has its descriptor's size.
        unsafe {
            let at = self.offsets[0];
            self.db.get_descriptor(
                &vk::DescriptorGetInfoEXT::default()
                    .ty(vk::DescriptorType::UNIFORM_BUFFER)
                    .data(vk::DescriptorDataEXT {
                        p_uniform_buffer: &ubo,
                    }),
                &mut set[at..at + dbp.uniform_buffer_descriptor_size],
            );
            let at = self.offsets[1];
            self.db.get_descriptor(
                &vk::DescriptorGetInfoEXT::default()
                    .ty(vk::DescriptorType::SAMPLER)
                    .data(vk::DescriptorDataEXT {
                        p_sampler: &sampler,
                    }),
                &mut set[at..at + dbp.sampler_descriptor_size],
            );
        }
        Ok(SlotBuffers {
            descriptors,
            params,
        })
    }

    /// Writes slot `slot`'s parameters, `picture`'s bands, the styled
    /// `subtitles`, the aurora's `sky` and the depth's `shifts`, for the frame
    /// being recorded in it (the slot's last one has finished).
    pub fn write(
        &mut self,
        slot: usize,
        params: &SceneParams,
        picture: &Sampled,
        [subtitles, sky, shifts]: [vk::ImageView; 3],
    ) {
        let Some(s) = self.slots.get_mut(slot) else {
            return;
        };
        s.params.bytes().copy_from_slice(bytemuck::bytes_of(params));
        let set = s.descriptors.bytes();
        picture.write_bands(set, &self.offsets[LUMA as usize..]);
        for (view, binding) in [
            (subtitles, crate::renderer::SUBTITLES_BINDING),
            (sky, crate::renderer::SKY_BINDING),
            (shifts, crate::renderer::SHIFTS_BINDING),
        ] {
            let info = vk::DescriptorImageInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
            let at = self.offsets[binding as usize];
            // SAFETY: the view is valid and the destination holds a sampled
            // image descriptor (its size checked in `create`).
            unsafe {
                self.db.get_descriptor(
                    &vk::DescriptorGetInfoEXT::default()
                        .ty(vk::DescriptorType::SAMPLED_IMAGE)
                        .data(vk::DescriptorDataEXT {
                            p_sampled_image: &info,
                        }),
                    &mut set[at..at + self.sampled_size],
                );
            }
        }
    }

    /// Binds the pipeline and slot `slot`'s descriptors for the eye passes,
    /// with or without `anti_shimmer` (a flat picture's) and `comfort` focus
    /// (a 180° or fisheye one's).
    pub fn bind(
        &self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        anti_shimmer: bool,
        comfort: bool,
    ) {
        let pipe = if anti_shimmer {
            self.anti_shimmer_pipeline
        } else if comfort {
            self.comfort_pipeline
        } else {
            self.pipeline
        };
        self.bind_with(gpu, cmd, slot, pipe);
    }

    /// Binds the pipeline drawing comfort focus's samples, with the same
    /// descriptors.
    pub fn bind_focus(&self, gpu: &Gpu, cmd: vk::CommandBuffer, slot: usize) {
        self.bind_with(gpu, cmd, slot, self.focus_pipeline);
    }

    /// Binds the eye passes' pipeline over the cinema, prepared by
    /// [`Self::prepare_cinema`], with or without `anti_shimmer`.
    pub fn bind_cinema(&self, gpu: &Gpu, cmd: vk::CommandBuffer, slot: usize, anti_shimmer: bool) {
        let pipe = self.cinema_pipelines[usize::from(anti_shimmer)];
        self.bind_with(gpu, cmd, slot, pipe);
    }

    /// Binds `pipe`, made with [`Self::layout`], and slot `slot`'s descriptors.
    pub fn bind_with(&self, gpu: &Gpu, cmd: vk::CommandBuffer, slot: usize, pipe: vk::Pipeline) {
        let Some(s) = self.slots.get(slot) else {
            return;
        };
        let binding = [vk::DescriptorBufferBindingInfoEXT::default()
            .address(s.descriptors.address)
            .usage(
                vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT
                    | vk::BufferUsageFlags::SAMPLER_DESCRIPTOR_BUFFER_EXT,
            )];
        // SAFETY: recording; the pipeline, layout and buffer are valid, and
        // the slot's descriptors were written for this frame.
        unsafe {
            gpu.device
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
            self.db.cmd_bind_descriptor_buffers(cmd, &binding);
            self.db.cmd_set_descriptor_buffer_offsets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.layout,
                0,
                &[0],
                &[0],
            );
        }
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        for mut s in self.slots.drain(..) {
            s.descriptors.destroy(gpu);
            s.params.destroy(gpu);
        }
        // SAFETY: not in use (the device is idle); nulls are ignored.
        unsafe {
            let d = &gpu.device;
            d.destroy_pipeline(std::mem::take(&mut self.pipeline), None);
            d.destroy_pipeline(std::mem::take(&mut self.anti_shimmer_pipeline), None);
            d.destroy_pipeline(std::mem::take(&mut self.focus_pipeline), None);
            d.destroy_pipeline(std::mem::take(&mut self.comfort_pipeline), None);
            for pipe in &mut self.cinema_pipelines {
                d.destroy_pipeline(std::mem::take(pipe), None);
            }
            d.destroy_pipeline_layout(std::mem::take(&mut self.layout), None);
            d.destroy_descriptor_set_layout(std::mem::take(&mut self.set_layout), None);
        }
    }
}
