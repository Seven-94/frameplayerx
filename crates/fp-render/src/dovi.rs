//! Shows Dolby Vision IPT-PQ-c2 pictures ([`fp_media::dovi`]) as BT.2020
//! PQ, as each picture's RPU says (`dovi.wgsl`), so the rest of the
//! renderer, HDR measurement and tone mapping included, sees an HDR10
//! picture: the Q10C conversion ([`crate::q10c`]) does it for the Frame's
//! hardware decoder, and [`DoviPlanes`] in place for the planes of a
//! picture the CPU uploaded, or on Windows the GPU copied.

use crate::gpu::Gpu;
use crate::mem::{self, Buffer, Image};
use crate::{Error, Result, VkContext};
use ash::vk;
use fp_media::PixelLayout;
use fp_media::dovi::{Dovi, MAX_PIECES, Piece};
use fp_media::{ColorInfo, info::Transfer};
use gpu_allocator::MemoryLocation;

/// How the pass leaves the planes.
pub(crate) const COLOR: ColorInfo = ColorInfo {
    matrix: fp_media::frame::Matrix::Bt2020,
    full_range: true,
    transfer: Transfer::Pq,
    wide_gamut: true,
};

/// `Component` in dovi.wgsl, in vec4s: the pivot range, the inner pivots,
/// a piece's coefficients each, and the MMR rows.
const COMPONENT: usize = 1 + 2 + MAX_PIECES + 48;
const PARAMS: usize = 3 * COMPONENT + 3 + 1 + 3;
pub(crate) const PARAMS_BYTES: u64 = (PARAMS * 16) as u64;
/// Past any sample: pieces beyond the last don't exist.
const SENTINEL: f32 = 1e9;

/// `Params` in dovi.wgsl.
pub(crate) fn pack(d: &Dovi) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(PARAMS);
    for c in &d.curves {
        let first = c.pivots.first().copied().unwrap_or(0.0);
        let last = c.pivots.last().copied().unwrap_or(1.0);
        out.push([first, last, 0.0, 0.0]);
        let mut inner = [SENTINEL; 8];
        for (slot, &p) in inner.iter_mut().zip(
            c.pivots
                .iter()
                .skip(1)
                .take(c.pivots.len().saturating_sub(2)),
        ) {
            *slot = p;
        }
        out.push([inner[0], inner[1], inner[2], inner[3]]);
        out.push([inner[4], inner[5], inner[6], inner[7]]);
        let mut coeffs = [[0.0; 4]; MAX_PIECES];
        let mut mmr = vec![[0.0; 4]; 48];
        let mut row = 0;
        for (k, piece) in coeffs.iter_mut().zip(&c.pieces) {
            match *piece {
                Piece::Poly(p) => *k = [p[0], p[1], p[2], 0.0],
                Piece::Mmr {
                    order,
                    constant,
                    coefs,
                } => {
                    *k = [constant, row as f32, 0.0, order as f32];
                    for w in coefs.iter().take(order as usize) {
                        mmr[row] = [w[0], w[1], w[2], 0.0];
                        mmr[row + 1] = [w[3], w[4], w[5], w[6]];
                        row += 2;
                    }
                }
            }
        }
        out.extend(coeffs);
        out.extend(mmr);
    }
    for r in d.ycc_to_lms {
        out.push([r[0], r[1], r[2], 0.0]);
    }
    out.push([d.offset[0], d.offset[1], d.offset[2], 0.0]);
    for r in d.lms_to_rgb() {
        out.push([r[0], r[1], r[2], 0.0]);
    }
    out
}

/// One video image set's descriptors and parameters.
struct Set {
    set: vk::DescriptorSet,
    params: Buffer,
}

/// Turns the planes of a Dolby Vision picture the CPU uploaded (I420 of 10
/// bits, or P010) into BT.2020 PQ in place (`dovi_planes.wgsl`).
pub(crate) struct DoviPlanes {
    pool: vk::DescriptorPool,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    i420: vk::Pipeline,
    p010: vk::Pipeline,
    sets: Vec<Set>,
}

impl DoviPlanes {
    /// The pass, for `sets` video image sets; `None` when this GPU can't
    /// write 16-bit planes.
    pub fn new(gpu: &Gpu, sets: usize) -> Option<DoviPlanes> {
        let writable = |f| {
            // SAFETY: a format query on a valid physical device.
            unsafe {
                gpu.instance
                    .get_physical_device_format_properties(gpu.pdev, f)
                    .optimal_tiling_features
                    .contains(vk::FormatFeatureFlags::STORAGE_IMAGE)
            }
        };
        if !gpu.storage_formats
            || ![vk::Format::R16_UNORM, vk::Format::R16G16_UNORM]
                .iter()
                .all(|&f| writable(f))
        {
            log::info!("software-decoded Dolby Vision keeps its colours: no 16-bit storage images");
            return None;
        }
        let mut p = DoviPlanes {
            pool: vk::DescriptorPool::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            i420: vk::Pipeline::null(),
            p010: vk::Pipeline::null(),
            sets: Vec::new(),
        };
        match p.create(gpu, sets) {
            Ok(()) => Some(p),
            Err(e) => {
                log::warn!("software-decoded Dolby Vision keeps its colours: {e}");
                p.destroy(gpu);
                None
            }
        }
    }

    fn create(&mut self, gpu: &Gpu, sets: usize) -> Result<()> {
        let d = &gpu.device;
        let bindings = [
            (0, vk::DescriptorType::SAMPLED_IMAGE),
            (1, vk::DescriptorType::SAMPLED_IMAGE),
            (2, vk::DescriptorType::SAMPLED_IMAGE),
            (3, vk::DescriptorType::STORAGE_IMAGE),
            (4, vk::DescriptorType::UNIFORM_BUFFER),
            (5, vk::DescriptorType::STORAGE_IMAGE),
            (6, vk::DescriptorType::STORAGE_IMAGE),
            (7, vk::DescriptorType::STORAGE_IMAGE),
        ]
        .map(|(b, t)| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(b)
                .descriptor_type(t)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let n = sets as u32;
        let sizes = [
            (vk::DescriptorType::UNIFORM_BUFFER, n),
            (vk::DescriptorType::SAMPLED_IMAGE, 3 * n),
            (vk::DescriptorType::STORAGE_IMAGE, 4 * n),
        ]
        .map(|(ty, descriptor_count)| vk::DescriptorPoolSize {
            ty,
            descriptor_count,
        });
        // SAFETY: plain object creation on a valid device; everything made
        // here is destroyed by `destroy`.
        unsafe {
            self.set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .ctx("Dolby Vision descriptor set layout")?;
            let layouts = [self.set_layout];
            self.layout = d
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts),
                    None,
                )
                .ctx("Dolby Vision pipeline layout")?;
            let module = gpu.shader(crate::DOVI_PLANES_SPV)?;
            let infos = [c"i420", c"p010"].map(|name| {
                vk::ComputePipelineCreateInfo::default()
                    .stage(
                        vk::PipelineShaderStageCreateInfo::default()
                            .stage(vk::ShaderStageFlags::COMPUTE)
                            .module(module)
                            .name(name),
                    )
                    .layout(self.layout)
            });
            let pipes = d.create_compute_pipelines(vk::PipelineCache::null(), &infos, None);
            d.destroy_shader_module(module, None);
            match pipes {
                Ok(p) => (self.i420, self.p010) = (p[0], p[1]),
                Err((p, result)) => {
                    for p in p {
                        d.destroy_pipeline(p, None);
                    }
                    return Err(Error::Vk {
                        context: "Dolby Vision pipelines",
                        result,
                    });
                }
            }
            self.pool = d
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(n)
                        .pool_sizes(&sizes),
                    None,
                )
                .ctx("Dolby Vision descriptor pool")?;
            for _ in 0..sets {
                let set = d
                    .allocate_descriptor_sets(
                        &vk::DescriptorSetAllocateInfo::default()
                            .descriptor_pool(self.pool)
                            .set_layouts(&layouts),
                    )
                    .ctx("Dolby Vision descriptor set")?[0];
                let params = Buffer::new(
                    gpu,
                    PARAMS_BYTES,
                    vk::BufferUsageFlags::UNIFORM_BUFFER,
                    MemoryLocation::CpuToGpu,
                    "Dolby Vision parameters",
                )?;
                self.sets.push(Set { set, params });
            }
        }
        Ok(())
    }

    /// Records the pass over video image set `index`'s planes `images` of
    /// `layout`, just uploaded and ready for the scene shader, and left so,
    /// for a picture of `dovi`. False for planes it doesn't take. The set
    /// mustn't be in flight.
    pub fn record(
        &mut self,
        gpu: &Gpu,
        cmd: vk::CommandBuffer,
        index: usize,
        layout: PixelLayout,
        images: &[Image],
        dovi: &Dovi,
    ) -> bool {
        let Some(s) = self.sets.get_mut(index) else {
            return false;
        };
        // (binding read, binding written) of each plane, and the pipeline.
        let (planes, pipeline): (&[(u32, u32)], _) = match (layout, images.len()) {
            (PixelLayout::I420 { bits: 10 }, 3) => (&[(0, 3), (1, 6), (2, 7)], self.i420),
            (PixelLayout::P010, 2) => (&[(0, 3), (1, 5)], self.p010),
            _ => return false,
        };
        let packed = pack(dovi);
        let bytes: &[u8] = bytemuck::cast_slice(&packed);
        let dst = s.params.bytes();
        if dst.len() < bytes.len() {
            return false;
        }
        dst[..bytes.len()].copy_from_slice(bytes);
        let buffer = [vk::DescriptorBufferInfo::default()
            .buffer(s.params.buffer)
            .range(vk::WHOLE_SIZE)];
        let infos: Vec<[vk::DescriptorImageInfo; 1]> = images
            .iter()
            .map(|i| {
                [vk::DescriptorImageInfo::default()
                    .image_view(i.views[0])
                    .image_layout(vk::ImageLayout::GENERAL)]
            })
            .collect();
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(s.set)
                .dst_binding(4)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&buffer),
        ];
        for (info, &(read, written)) in infos.iter().zip(planes) {
            for (binding, ty) in [
                (read, vk::DescriptorType::SAMPLED_IMAGE),
                (written, vk::DescriptorType::STORAGE_IMAGE),
            ] {
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(s.set)
                        .dst_binding(binding)
                        .descriptor_type(ty)
                        .image_info(info),
                );
            }
        }
        let compute_rw = (
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
        );
        let written = (
            vk::PipelineStageFlags2::ALL_COMMANDS,
            vk::AccessFlags2::SHADER_STORAGE_WRITE | vk::AccessFlags2::TRANSFER_WRITE,
        );
        let chroma = images[1].extent;
        let d = &gpu.device;
        // SAFETY: the set and its buffer aren't in flight (the caller's
        // promise); the images live while the set does.
        unsafe {
            d.update_descriptor_sets(&writes, &[]);
            for i in images {
                mem::barrier(
                    gpu,
                    cmd,
                    i.image,
                    mem::range(0, 1),
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::ImageLayout::GENERAL,
                    written,
                    compute_rw,
                );
            }
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, pipeline);
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &[s.set],
                &[],
            );
            d.cmd_dispatch(cmd, chroma.width.div_ceil(8), chroma.height.div_ceil(8), 1);
            for i in images {
                mem::barrier(
                    gpu,
                    cmd,
                    i.image,
                    mem::range(0, 1),
                    vk::ImageLayout::GENERAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    compute_rw,
                    mem::SHADER_READ,
                );
            }
        }
        true
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        for mut s in self.sets.drain(..) {
            s.params.destroy(gpu);
        }
        let d = &gpu.device;
        // SAFETY: nothing of the pass is in use any more; null handles are
        // ignored.
        unsafe {
            d.destroy_pipeline(std::mem::take(&mut self.i420), None);
            d.destroy_pipeline(std::mem::take(&mut self.p010), None);
            d.destroy_pipeline_layout(std::mem::take(&mut self.layout), None);
            d.destroy_descriptor_pool(std::mem::take(&mut self.pool), None);
            d.destroy_descriptor_set_layout(std::mem::take(&mut self.set_layout), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fp_media::dovi::Curve;

    #[test]
    fn parameters_are_packed_as_the_shader_reads_them() {
        let poly = Curve {
            pivots: vec![0.0, 0.25, 1.0],
            pieces: vec![Piece::Poly([0.0, 1.0, 0.0]), Piece::Poly([0.1, 0.9, 0.0])],
        };
        let mmr = Curve {
            pivots: vec![0.0, 1.0],
            pieces: vec![Piece::Mmr {
                order: 2,
                constant: 0.5,
                coefs: [[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0], [8.0; 7], [9.0; 7]],
            }],
        };
        let identity = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let d = Dovi {
            curves: [poly, mmr.clone(), mmr],
            ycc_to_lms: identity,
            offset: [0.0, 0.5, 0.5],
            lms: identity,
        };
        let p = pack(&d);
        assert_eq!(p.len(), PARAMS);
        // The first component: its range, one inner pivot, two pieces.
        assert_eq!(p[0][..2], [0.0, 1.0]);
        assert_eq!(p[1], [0.25, SENTINEL, SENTINEL, SENTINEL]);
        assert_eq!(p[3], [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(p[4], [0.1, 0.9, 0.0, 0.0]);
        // The second: an MMR piece of order 2, its rows from 0.
        let c = COMPONENT;
        assert_eq!(p[c + 3], [0.5, 0.0, 0.0, 2.0]);
        assert_eq!(p[c + 3 + MAX_PIECES], [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(p[c + 3 + MAX_PIECES + 1], [4.0, 5.0, 6.0, 7.0]);
        assert_eq!(p[c + 3 + MAX_PIECES + 2], [8.0, 8.0, 8.0, 0.0]);
        // Then the matrices: identity LMS gives the HPE matrix alone.
        let m = 3 * COMPONENT;
        assert_eq!(p[m + 3], [0.0, 0.5, 0.5, 0.0]);
        assert!((p[m + 4][0] - 3.064_397).abs() < 1e-5);
    }
}
