//! Measures each new HDR frame for [`crate::hdr::PeakDetector`]: a compute
//! pass (shaders/peak.wgsl) over about a quarter of a million samples of the
//! frame, whatever its size, counts their brightness into a histogram in
//! the frame slot's own buffer, read once that slot's fence has signalled.
//! A Q10C frame the eye passes sample in the decoder's buffer is measured
//! there too ([`InPlace`]), through the same TP10 descriptors.

use crate::gpu::Gpu;
use crate::hdr::BINS;
use crate::mem::{AddressedBuffer, Buffer};
use crate::params::{self, FrameDesc};
use crate::q10c::{MAX_CHROMA_BANDS, MAX_LUMA_BANDS, Sampled};
use crate::video::VideoPlanes;
use crate::{Error, Result, VkContext};
use ash::vk;
use fp_media::PixelLayout;
use fp_media::info::Transfer;
use gpu_allocator::MemoryLocation;

/// Samples measured per frame, about.
const SAMPLES: u32 = 1 << 18;
/// Workgroup size each way (peak.wgsl).
const GROUP: u32 = 16;

/// `struct Measure` in peak.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Measure {
    yuv: [[f32; 4]; 4],
    mode: [u32; 4],
    size: [u32; 4],
    bands: [u32; 4],
}

impl Measure {
    /// How to measure a frame `desc` in planes of kind `planes`; `None` for
    /// an SDR one, which has no peak to find.
    fn of(desc: &FrameDesc, planes: u32) -> Option<Measure> {
        let transfer = match desc.color.transfer {
            Transfer::Pq => 1,
            Transfer::Hlg => 2,
            Transfer::Sdr => return None,
        };
        let (rows, off) = params::yuv_matrix(&desc.color, desc.layout);
        Some(Measure {
            yuv: [
                rows[0].to_array(),
                rows[1].to_array(),
                rows[2].to_array(),
                off.to_array(),
            ],
            mode: [
                planes,
                transfer,
                desc.color.wide_gamut as u32,
                step(desc.width, desc.height),
            ],
            size: [desc.width, desc.height, 0, 0],
            bands: [0; 4],
        })
    }

    /// Records the measurement into the histogram `hist` in `cmd`: `layout`
    /// is that of the pipeline `bind` binds with its descriptors, `written`
    /// what the frame's planes wait for.
    fn record(
        &self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        hist: vk::Buffer,
        layout: vk::PipelineLayout,
        written: &[vk::MemoryBarrier2],
        bind: impl FnOnce(),
    ) {
        let [_, _, _, step] = self.mode;
        let [width, height, ..] = self.size;
        let groups = [width, height].map(|n| n.div_ceil(step).div_ceil(GROUP));
        let d = &gpu.device;
        let buffer_barrier =
            |src: (vk::PipelineStageFlags2, vk::AccessFlags2),
             dst: (vk::PipelineStageFlags2, vk::AccessFlags2)| {
                vk::BufferMemoryBarrier2::default()
                    .buffer(hist)
                    .size(vk::WHOLE_SIZE)
                    .src_stage_mask(src.0)
                    .src_access_mask(src.1)
                    .dst_stage_mask(dst.0)
                    .dst_access_mask(dst.1)
            };
        let compute_rw = (
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
        );
        // SAFETY: recording; the histogram isn't in use (its slot's fence was
        // waited for), and the pipeline's layout takes `self` whole.
        unsafe {
            d.cmd_fill_buffer(cmd, hist, 0, vk::WHOLE_SIZE, 0);
            let cleared = [buffer_barrier(crate::mem::TRANSFER_WRITE, compute_rw)];
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default()
                    .memory_barriers(written)
                    .buffer_memory_barriers(&cleared),
            );
            bind();
            d.cmd_push_constants(
                cmd,
                layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                bytemuck::bytes_of(self),
            );
            d.cmd_dispatch(cmd, groups[0], groups[1], 1);
            let host = (vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_READ);
            let counted = [buffer_barrier(compute_rw, host)];
            d.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&counted),
            );
        }
    }
}

/// The counts a histogram's bytes hold.
fn histogram(bytes: &[u8]) -> Option<[u32; BINS]> {
    if bytes.len() < BINS * 4 {
        return None;
    }
    let mut hist = [0u32; BINS];
    for (h, b) in hist.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *h = u32::from_le_bytes(*b);
    }
    Some(hist)
}

/// The pipeline layout for a descriptor set and a [`Measure`].
fn pipeline_layout(gpu: &Gpu, set: vk::DescriptorSetLayout) -> Result<vk::PipelineLayout> {
    let sets = [set];
    let ranges = [vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
        .size(size_of::<Measure>() as u32)];
    // SAFETY: valid create info on a valid device; the caller destroys it.
    unsafe {
        gpu.device.create_pipeline_layout(
            &vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&sets)
                .push_constant_ranges(&ranges),
            None,
        )
    }
    .ctx("peak pipeline layout")
}

/// The pipeline measuring with `spv`.
fn pipeline(
    gpu: &Gpu,
    spv: &[u8],
    layout: vk::PipelineLayout,
    flags: vk::PipelineCreateFlags,
) -> Result<vk::Pipeline> {
    let module = gpu.shader(spv)?;
    let info = vk::ComputePipelineCreateInfo::default()
        .flags(flags)
        .stage(
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(c"main"),
        )
        .layout(layout);
    // SAFETY: valid create info; the module isn't needed once the pipeline
    // is made, which the caller destroys.
    unsafe {
        let pipes = gpu
            .device
            .create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
        gpu.device.destroy_shader_module(module, None);
        pipes.map(|p| p[0]).map_err(|(_, result)| Error::Vk {
            context: "peak pipeline",
            result,
        })
    }
}

struct SlotPeak {
    hist: Buffer,
    set: vk::DescriptorSet,
    /// The slot's submission measures a frame.
    pending: bool,
}

pub(crate) struct PeakPass {
    pool: vk::DescriptorPool,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    slots: Vec<SlotPeak>,
    in_place: Option<InPlace>,
}

/// Grid step, in luma texels, that takes about [`SAMPLES`] from a frame.
fn step(width: u32, height: u32) -> u32 {
    let area = width as f64 * height as f64;
    (area / SAMPLES as f64).sqrt().ceil().max(1.0) as u32
}

impl PeakPass {
    /// The pass, with a histogram for each of `slots` frame slots.
    pub fn new(gpu: &Gpu, slots: usize) -> Result<PeakPass> {
        let mut p = PeakPass {
            pool: vk::DescriptorPool::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            slots: Vec::new(),
            in_place: None,
        };
        if let Err(e) = p.create(gpu, slots) {
            p.destroy(gpu);
            return Err(e);
        }
        Ok(p)
    }

    fn create(&mut self, gpu: &Gpu, slots: usize) -> Result<()> {
        let d = &gpu.device;
        let bindings = [
            (0, vk::DescriptorType::STORAGE_BUFFER),
            (1, vk::DescriptorType::SAMPLED_IMAGE),
            (2, vk::DescriptorType::SAMPLED_IMAGE),
            (3, vk::DescriptorType::SAMPLED_IMAGE),
        ]
        .map(|(b, t)| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(b)
                .descriptor_type(t)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let n = slots as u32;
        let sizes = [
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: n,
            },
            vk::DescriptorPoolSize {
                ty: vk::DescriptorType::SAMPLED_IMAGE,
                descriptor_count: 3 * n,
            },
        ];
        // SAFETY: plain object creation on a valid device; everything made
        // here is destroyed by `destroy`.
        unsafe {
            self.set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .ctx("peak descriptor set layout")?;
            self.layout = pipeline_layout(gpu, self.set_layout)?;
            self.pipeline = pipeline(
                gpu,
                crate::PEAK_SPV,
                self.layout,
                vk::PipelineCreateFlags::empty(),
            )?;
            self.pool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(n)
                        .pool_sizes(&sizes),
                    None,
                )
                .ctx("peak descriptor pool")?;
            for _ in 0..slots {
                let layouts = [self.set_layout];
                let set = d
                    .allocate_descriptor_sets(
                        &vk::DescriptorSetAllocateInfo::default()
                            .descriptor_pool(self.pool)
                            .set_layouts(&layouts),
                    )
                    .ctx("peak descriptor set")?[0];
                let hist = Buffer::new(
                    gpu,
                    (BINS * 4) as u64,
                    vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
                    MemoryLocation::GpuToCpu,
                    "HDR histogram",
                )?;
                self.slots.push(SlotPeak {
                    hist,
                    set,
                    pending: false,
                });
            }
        }
        Ok(())
    }

    /// Makes the pass that measures frames in the decoder's buffers, where
    /// the eye passes sample them ([`crate::tp10_eyes`]).
    pub fn measure_in_place(&mut self, gpu: &Gpu) -> Result<()> {
        self.in_place = Some(InPlace::new(gpu, self.slots.len())?);
        Ok(())
    }

    /// Whether frames in the decoder's buffers can be measured there.
    pub fn measures_in_place(&self) -> bool {
        self.in_place.is_some()
    }

    /// Records the measurement of the HDR frame `desc` in the decoder's
    /// buffer, `picture`, acquired in slot `slot`'s command buffer `cmd`.
    pub fn record_in_place(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        desc: &FrameDesc,
        picture: &Sampled,
    ) {
        if let Some(p) = &mut self.in_place {
            p.record(gpu, cmd, slot, desc, picture);
        }
    }

    /// Records the measurement of `planes`, the image set an HDR frame was
    /// just written to, into slot `slot`'s command buffer `cmd`. Frames of
    /// other transfers are left alone.
    pub fn record(&mut self, gpu: &Gpu, cmd: vk::CommandBuffer, slot: usize, planes: &VideoPlanes) {
        let views: Vec<vk::ImageView> = planes.images.iter().map(|i| i.views[0]).collect();
        let layout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        self.record_views(gpu, cmd, slot, &planes.desc, &views, layout);
    }

    /// [`PeakPass::record`] for a frame `desc` whose planes `views` are of,
    /// images in `layout`.
    pub fn record_views(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        desc: &FrameDesc,
        views: &[vk::ImageView],
        layout: vk::ImageLayout,
    ) {
        let Some(s) = self.slots.get_mut(slot) else {
            return;
        };
        let (three, plane_code) = match (desc.layout, views) {
            (PixelLayout::I420 { .. }, [y, u, v]) => ([*y, *u, *v], 0),
            (PixelLayout::Nv12 | PixelLayout::P010 | PixelLayout::Q10c, [y, uv, ..]) => {
                ([*y, *uv, *uv], 1)
            }
            _ => return,
        };
        let Some(measure) = Measure::of(desc, plane_code) else {
            return;
        };
        let buffer = [vk::DescriptorBufferInfo::default()
            .buffer(s.hist.buffer)
            .range(vk::WHOLE_SIZE)];
        let images = three.map(|v| {
            [vk::DescriptorImageInfo::default()
                .image_view(v)
                .image_layout(layout)]
        });
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(s.set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .buffer_info(&buffer),
        ];
        for (i, info) in images.iter().enumerate() {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(s.set)
                    .dst_binding(1 + i as u32)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(info),
            );
        }
        // The frame's planes were written by an upload or a conversion for
        // the eye passes; this reads them first.
        let written = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(
                vk::AccessFlags2::TRANSFER_WRITE | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            )
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)];
        let d = &gpu.device;
        // SAFETY: the slot's set isn't in use (its fence was waited for).
        unsafe { d.update_descriptor_sets(&writes, &[]) };
        measure.record(gpu, cmd, s.hist.buffer, self.layout, &written, || {
            // SAFETY: recording; the pipeline and its set are valid, and the
            // images stay alive until this slot comes round.
            unsafe {
                d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
                d.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.layout,
                    0,
                    &[s.set],
                    &[],
                );
            }
        });
        s.pending = true;
    }

    /// The histogram slot `slot`'s last submission counted, if it measured a
    /// frame; call once its fence has signalled.
    pub fn take(&mut self, slot: usize) -> Option<[u32; BINS]> {
        if let Some(hist) = self.in_place.as_mut().and_then(|p| p.take(slot)) {
            return Some(hist);
        }
        let s = self.slots.get_mut(slot)?;
        std::mem::take(&mut s.pending)
            .then(|| histogram(s.hist.bytes()))
            .flatten()
    }

    /// Forgets measurements still on their way (another video).
    pub fn discard(&mut self) {
        for s in &mut self.slots {
            s.pending = false;
        }
        for s in self.in_place.iter_mut().flat_map(|p| &mut p.slots) {
            s.pending = false;
        }
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        if let Some(mut p) = self.in_place.take() {
            p.destroy(gpu);
        }
        for mut s in self.slots.drain(..) {
            s.hist.destroy(gpu);
        }
        // SAFETY: not in use (the renderer waits for its frames first); null
        // handles are ignored, and destroying the pool frees its sets.
        unsafe {
            let d = &gpu.device;
            d.destroy_descriptor_pool(std::mem::take(&mut self.pool), None);
            d.destroy_pipeline(std::mem::take(&mut self.pipeline), None);
            d.destroy_pipeline_layout(std::mem::take(&mut self.layout), None);
            d.destroy_descriptor_set_layout(std::mem::take(&mut self.set_layout), None);
        }
    }
}

/// Binding of the first luma band (peak_tp10.wgsl); the chroma bands follow
/// the luma ones.
const LUMA: usize = 1;
const BINDINGS: usize = LUMA + MAX_LUMA_BANDS + MAX_CHROMA_BANDS;

/// One frame slot's descriptors and histogram for [`InPlace`].
struct SlotInPlace {
    descriptors: AddressedBuffer,
    hist: AddressedBuffer,
    /// The slot's submission measures a frame.
    pending: bool,
}

/// Measures a Q10C picture in the decoder's buffer. Its TP10 descriptors only
/// fit a descriptor buffer, and a pipeline reading one descriptor buffer reads
/// all its descriptors from them, so the histogram's is in there too.
struct InPlace {
    db: ash::ext::descriptor_buffer::Device,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// Where each binding's descriptor is in a slot's buffer.
    offsets: Vec<usize>,
    slots: Vec<SlotInPlace>,
}

impl InPlace {
    fn new(gpu: &Gpu, slots: usize) -> Result<InPlace> {
        let mut p = InPlace {
            db: ash::ext::descriptor_buffer::Device::new(&gpu.instance, &gpu.device),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            offsets: Vec::new(),
            slots: Vec::new(),
        };
        if let Err(e) = p.create(gpu, slots) {
            p.destroy(gpu);
            return Err(e);
        }
        Ok(p)
    }

    fn create(&mut self, gpu: &Gpu, slots: usize) -> Result<()> {
        let mut dbp = vk::PhysicalDeviceDescriptorBufferPropertiesEXT::default();
        let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut dbp);
        // SAFETY: valid physical device.
        unsafe {
            gpu.instance
                .get_physical_device_properties2(gpu.pdev, &mut p2);
        }
        let bindings: Vec<_> = (0..BINDINGS)
            .map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b as u32)
                    .descriptor_type(if b < LUMA {
                        vk::DescriptorType::STORAGE_BUFFER
                    } else {
                        vk::DescriptorType::SAMPLED_IMAGE
                    })
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        // SAFETY: plain object creation on a valid device; everything made
        // here is destroyed by `destroy`.
        let set_size = unsafe {
            self.set_layout = gpu
                .device
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default()
                        .flags(vk::DescriptorSetLayoutCreateFlags::DESCRIPTOR_BUFFER_EXT)
                        .bindings(&bindings),
                    None,
                )
                .ctx("in-place peak descriptor set layout")?;
            self.offsets = (0..BINDINGS)
                .map(|b| {
                    self.db
                        .get_descriptor_set_layout_binding_offset(self.set_layout, b as u32)
                        as usize
                })
                .collect();
            self.db.get_descriptor_set_layout_size(self.set_layout)
        };
        self.layout = pipeline_layout(gpu, self.set_layout)?;
        self.pipeline = pipeline(
            gpu,
            crate::PEAK_TP10_SPV,
            self.layout,
            vk::PipelineCreateFlags::DESCRIPTOR_BUFFER_EXT,
        )?;
        let hist_size = (BINS * 4) as u64;
        for _ in 0..slots {
            let mut descriptors = AddressedBuffer::new(
                gpu,
                set_size,
                vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT,
            )?;
            let hist = match AddressedBuffer::new(
                gpu,
                hist_size,
                vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
            ) {
                Ok(b) => b,
                Err(e) => {
                    descriptors.destroy(gpu);
                    return Err(e);
                }
            };
            let range = vk::DescriptorAddressInfoEXT::default()
                .address(hist.address)
                .range(hist_size);
            let at = self.offsets[0];
            // SAFETY: the histogram is valid, and the destination has its
            // descriptor's size.
            unsafe {
                self.db.get_descriptor(
                    &vk::DescriptorGetInfoEXT::default()
                        .ty(vk::DescriptorType::STORAGE_BUFFER)
                        .data(vk::DescriptorDataEXT {
                            p_storage_buffer: &range,
                        }),
                    &mut descriptors.bytes()[at..at + dbp.storage_buffer_descriptor_size],
                );
            }
            self.slots.push(SlotInPlace {
                descriptors,
                hist,
                pending: false,
            });
        }
        Ok(())
    }

    fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        slot: usize,
        desc: &FrameDesc,
        picture: &Sampled,
    ) {
        let Some(s) = self.slots.get_mut(slot) else {
            return;
        };
        let Some(mut measure) = Measure::of(desc, 1) else {
            return;
        };
        // TP10 reads 10-bit values as they are, unlike P010.
        measure.yuv[3][3] = 1.0;
        let (luma, chroma) = (picture.luma_bands, picture.chroma_bands);
        measure.bands = [luma.step, luma.count, chroma.step, chroma.count];
        picture.write_bands(s.descriptors.bytes(), &self.offsets[LUMA..]);
        let binding = [vk::DescriptorBufferBindingInfoEXT::default()
            .address(s.descriptors.address)
            .usage(vk::BufferUsageFlags::RESOURCE_DESCRIPTOR_BUFFER_EXT)];
        measure.record(gpu, cmd, s.hist.buffer, self.layout, &[], || {
            // SAFETY: recording; the pipeline, layout and buffer are valid,
            // and the slot's descriptors were just written for this frame.
            unsafe {
                gpu.device
                    .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
                self.db.cmd_bind_descriptor_buffers(cmd, &binding);
                self.db.cmd_set_descriptor_buffer_offsets(
                    cmd,
                    vk::PipelineBindPoint::COMPUTE,
                    self.layout,
                    0,
                    &[0],
                    &[0],
                );
            }
        });
        s.pending = true;
    }

    fn take(&mut self, slot: usize) -> Option<[u32; BINS]> {
        let s = self.slots.get_mut(slot)?;
        std::mem::take(&mut s.pending)
            .then(|| histogram(s.hist.bytes()))
            .flatten()
    }

    fn destroy(&mut self, gpu: &Gpu) {
        for mut s in self.slots.drain(..) {
            s.descriptors.destroy(gpu);
            s.hist.destroy(gpu);
        }
        // SAFETY: not in use (the renderer waits for its frames first); null
        // handles are ignored.
        unsafe {
            let d = &gpu.device;
            d.destroy_pipeline(std::mem::take(&mut self.pipeline), None);
            d.destroy_pipeline_layout(std::mem::take(&mut self.layout), None);
            d.destroy_descriptor_set_layout(std::mem::take(&mut self.set_layout), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_the_same_number_of_samples_whatever_the_size() {
        for (w, h) in [
            (1920, 1080),
            (3840, 2160),
            (7680, 3840),
            (8192, 4096),
            (640, 360),
        ] {
            let s = step(w, h);
            let n = w.div_ceil(s) * h.div_ceil(s);
            assert!(n <= SAMPLES * 11 / 10, "{w}x{h}: step {s}, {n} samples");
            assert!(n >= SAMPLES / 2 || s == 1, "{w}x{h}: step {s}, {n} samples");
        }
        assert_eq!(step(320, 240), 1);
    }
}
