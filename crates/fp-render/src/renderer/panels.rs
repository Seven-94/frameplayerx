//! The panels: egui's pictures painted, copied out and read back, and the
//! subtitles laid over the video.

use super::setup::usage_sampled;
use super::{PANEL_FORMATS, Panel, PanelId, Renderer, Tex};
use crate::Result;
use crate::gpu::Gpu;
use crate::mem::{self, Buffer, Image};
use ash::vk;
use egui::epaint::textures::TexturesDelta;
use egui::epaint::{ClippedPrimitive, Primitive, TextureId};
use gpu_allocator::MemoryLocation;
use std::collections::HashMap;

/// Styled subtitles to lay over a flat picture
/// ([`Renderer::set_subtitle_overlay`]).
pub struct SubtitleOverlay<'a> {
    /// Premultiplied RGBA, sRGB-encoded, `width` by `height`.
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    /// Where it lies, as shares of each eye's upright picture: left, top,
    /// right and bottom.
    pub rect: [f32; 4],
}

impl Renderer {
    /// Creates an off-screen UI panel of `width` x `height` pixels.
    pub fn create_panel(&mut self, width: u32, height: u32) -> Result<PanelId> {
        let mips = 32 - width.max(height).leading_zeros();
        let image = Image::new(
            &self.gpu,
            width,
            height,
            &PANEL_FORMATS,
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
            mips,
            "ui panel",
        )?;
        let set = self.tex_set(image.views[1])?;
        let img = image.image;
        // SAFETY: img was just created with `mips` levels and is not in use;
        // cmd is recording.
        self.one_shot(|gpu, cmd| unsafe {
            mem::barrier(
                gpu,
                cmd,
                img,
                mem::range(0, mips),
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                mem::TOP,
                mem::TRANSFER_WRITE,
            );
            gpu.device.cmd_clear_color_image(
                cmd,
                img,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &vk::ClearColorValue { float32: [0.0; 4] },
                &[mem::range(0, mips)],
            );
            mem::barrier(
                gpu,
                cmd,
                img,
                mem::range(0, mips),
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                mem::TRANSFER_WRITE,
                mem::SHADER_READ,
            );
        })?;
        let panel = Panel {
            image,
            set,
            textures: HashMap::new(),
            painted: false,
            version: 0,
        };
        match self.panels.iter().position(Option::is_none) {
            Some(i) => {
                self.panels[i] = Some(panel);
                Ok(i)
            }
            None => {
                self.panels.push(Some(panel));
                Ok(self.panels.len() - 1)
            }
        }
    }

    pub fn panel_size(&self, id: PanelId) -> Option<(u32, u32)> {
        self.panels
            .get(id)?
            .as_ref()
            .map(|p| (p.image.extent.width, p.image.extent.height))
    }

    /// Destroys a panel (deferred until no frame uses it).
    pub fn destroy_panel(&mut self, id: PanelId) {
        if let Some(Some(p)) = self.panels.get_mut(id).map(Option::take) {
            let slot = &mut self.slots[self.current];
            slot.garbage.push(p.image);
            slot.garbage_sets.push(p.set);
            for (_, t) in p.textures {
                slot.garbage.push(t.image);
                slot.garbage_sets.push(t.set);
            }
        }
    }

    fn upload_egui_texture(
        &mut self,
        panel: PanelId,
        id: TextureId,
        delta: &egui::epaint::ImageDelta,
    ) -> Result<()> {
        let egui::ImageData::Color(img) = &delta.image;
        let [w, h] = img.size;
        let bytes: &[u8] = bytemuck::cast_slice(&img.pixels);
        let (buf, off) = self.staging_alloc(bytes)?;
        let cmd = self.slots[self.current].cmd;
        let need_new = delta.pos.is_none();
        if need_new {
            let image = Image::new(
                &self.gpu,
                w as u32,
                h as u32,
                &[vk::Format::R8G8B8A8_UNORM],
                usage_sampled(),
                1,
                "egui texture",
            )?;
            let set = self.tex_set(image.views[0])?;
            let Some(Some(p)) = self.panels.get_mut(panel) else {
                return Ok(());
            };
            if let Some(old) = p.textures.insert(id, Tex { image, set }) {
                let slot = &mut self.slots[self.current];
                slot.garbage.push(old.image);
                slot.garbage_sets.push(old.set);
            }
        }
        let Some(Some(p)) = self.panels.get(panel) else {
            return Ok(());
        };
        let Some(tex) = p.textures.get(&id) else {
            return Ok(());
        };
        let [x, y] = delta.pos.unwrap_or([0, 0]);
        let old_layout = if need_new {
            vk::ImageLayout::UNDEFINED
        } else {
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
        };
        let gpu = &self.gpu;
        mem::barrier(
            gpu,
            cmd,
            tex.image.image,
            mem::range(0, 1),
            old_layout,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            mem::SHADER_READ,
            mem::TRANSFER_WRITE,
        );
        let region = vk::BufferImageCopy::default()
            .buffer_offset(off)
            .image_subresource(vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            })
            .image_offset(vk::Offset3D {
                x: x as i32,
                y: y as i32,
                z: 0,
            })
            .image_extent(vk::Extent3D {
                width: w as u32,
                height: h as u32,
                depth: 1,
            });
        // SAFETY: recording; region lies inside the image.
        unsafe {
            gpu.device.cmd_copy_buffer_to_image(
                cmd,
                buf,
                tex.image.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
        };
        mem::barrier(
            gpu,
            cmd,
            tex.image.image,
            mem::range(0, 1),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            mem::TRANSFER_WRITE,
            mem::SHADER_READ,
        );
        Ok(())
    }

    /// Paints egui output into a panel. `pixels_per_point` maps egui points
    /// to panel pixels.
    pub fn paint_panel(
        &mut self,
        panel: PanelId,
        primitives: &[ClippedPrimitive],
        delta: &TexturesDelta,
        pixels_per_point: f32,
    ) -> Result<()> {
        for (id, d) in &delta.set {
            self.upload_egui_texture(panel, *id, d)?;
        }
        let Some(Some(p)) = self.panels.get(panel) else {
            return Ok(());
        };
        let (pw, ph) = (p.image.extent.width, p.image.extent.height);
        let (img, view, mips) = (p.image.image, p.image.level0, p.image.mips);

        // Gather geometry into the slot's buffers.
        let mut draws: Vec<(vk::DescriptorSet, vk::Rect2D, u32, u32, i32)> = Vec::new();
        {
            let slot = &mut self.slots[self.current];
            let mut vbytes = Vec::new();
            let mut ibytes = Vec::new();
            let (mut vcount, mut icount) = (
                (slot.egui_vb_used / 20) as i32,
                (slot.egui_ib_used / 4) as u32,
            );
            for cp in primitives {
                let Primitive::Mesh(mesh) = &cp.primitive else {
                    continue;
                };
                if mesh.indices.is_empty() {
                    continue;
                }
                let set = match p.textures.get(&mesh.texture_id) {
                    Some(t) => t.set,
                    None => self.white.set,
                };
                let r = cp.clip_rect;
                let x0 = (r.min.x * pixels_per_point).round().clamp(0.0, pw as f32) as i32;
                let y0 = (r.min.y * pixels_per_point).round().clamp(0.0, ph as f32) as i32;
                let x1 = (r.max.x * pixels_per_point).round().clamp(0.0, pw as f32) as i32;
                let y1 = (r.max.y * pixels_per_point).round().clamp(0.0, ph as f32) as i32;
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let scissor = vk::Rect2D {
                    offset: vk::Offset2D { x: x0, y: y0 },
                    extent: vk::Extent2D {
                        width: (x1 - x0) as u32,
                        height: (y1 - y0) as u32,
                    },
                };
                vbytes.extend_from_slice(bytemuck::cast_slice(&mesh.vertices));
                ibytes.extend_from_slice(bytemuck::cast_slice(&mesh.indices));
                draws.push((set, scissor, icount, mesh.indices.len() as u32, vcount));
                vcount += mesh.vertices.len() as i32;
                icount += mesh.indices.len() as u32;
            }
            for (buf, used, bytes, usage, name) in [
                (
                    &mut slot.egui_vb,
                    &mut slot.egui_vb_used,
                    &vbytes,
                    vk::BufferUsageFlags::VERTEX_BUFFER,
                    "egui vertices",
                ),
                (
                    &mut slot.egui_ib,
                    &mut slot.egui_ib_used,
                    &ibytes,
                    vk::BufferUsageFlags::INDEX_BUFFER,
                    "egui indices",
                ),
            ] {
                let need = *used + bytes.len() as u64;
                if need > buf.size {
                    // Grow; geometry already written this frame is copied over.
                    let mut bigger = Buffer::new(
                        &self.gpu,
                        (need * 2).max(buf.size * 2),
                        usage,
                        MemoryLocation::CpuToGpu,
                        name,
                    )?;
                    let keep = *used as usize;
                    bigger.bytes()[..keep].copy_from_slice(&buf.bytes()[..keep]);
                    let old = std::mem::replace(buf, bigger);
                    slot.garbage_buffers.push(old);
                }
                buf.bytes()[*used as usize..need as usize].copy_from_slice(bytes);
                *used = need;
            }
        }
        let slot = &self.slots[self.current];
        let (cmd, gpu) = (slot.cmd, &self.gpu);
        let d = &gpu.device;
        mem::barrier(
            gpu,
            cmd,
            img,
            mem::range(0, 1),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            mem::SHADER_READ,
            mem::COLOR_WRITE,
        );
        let attachment = [vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: [0.0; 4] },
            })];
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D {
                width: pw,
                height: ph,
            },
        };
        // SAFETY: recording into the slot's command buffer with valid handles.
        unsafe {
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&attachment),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.egui_pipe);
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: pw as f32,
                    height: ph as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            let size = [pw as f32 / pixels_per_point, ph as f32 / pixels_per_point];
            d.cmd_push_constants(
                cmd,
                self.egui_pl,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                bytemuck::cast_slice(&size),
            );
            d.cmd_bind_vertex_buffers(cmd, 0, &[slot.egui_vb.buffer], &[0]);
            d.cmd_bind_index_buffer(cmd, slot.egui_ib.buffer, 0, vk::IndexType::UINT32);
            for (set, scissor, first, count, base) in draws {
                d.cmd_set_scissor(cmd, 0, &[scissor]);
                d.cmd_bind_descriptor_sets(
                    cmd,
                    vk::PipelineBindPoint::GRAPHICS,
                    self.egui_pl,
                    0,
                    &[set],
                    &[],
                );
                d.cmd_draw_indexed(cmd, count, 1, first, base, 0);
            }
            d.cmd_end_rendering(cmd);
        }
        generate_mips(gpu, cmd, img, pw, ph, mips);
        // Free textures egui no longer needs (after this frame).
        if let Some(Some(p)) = self.panels.get_mut(panel) {
            p.painted = true;
            p.version += 1;
            let slot = &mut self.slots[self.current];
            for id in &delta.free {
                if let Some(t) = p.textures.remove(id) {
                    slot.garbage.push(t.image);
                    slot.garbage_sets.push(t.set);
                }
            }
        }
        Ok(())
    }

    /// Lays `subtitles` over a flat picture from the next [`Renderer::draw`]
    /// on, or takes them off; between `begin_frame` and `draw`, and only
    /// when they change.
    pub fn set_subtitle_overlay(&mut self, subtitles: Option<SubtitleOverlay>) -> Result<()> {
        let old = self.subtitles.take();
        self.subtitles_version += 1;
        if let Some(s) = subtitles
            && s.width > 0
            && s.height > 0
            && s.rgba.len() >= (s.width * s.height * 4) as usize
        {
            let (buf, off) = self.staging_alloc(s.rgba)?;
            let image = Image::new(
                &self.gpu,
                s.width,
                s.height,
                &[vk::Format::R8G8B8A8_UNORM],
                usage_sampled(),
                1,
                "subtitles",
            )?;
            let (gpu, cmd) = (&self.gpu, self.slots[self.current].cmd);
            mem::barrier(
                gpu,
                cmd,
                image.image,
                mem::range(0, 1),
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                mem::TOP,
                mem::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .buffer_offset(off)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: s.width,
                    height: s.height,
                    depth: 1,
                });
            // SAFETY: recording; the staging bytes hold width*height texels.
            unsafe {
                gpu.device.cmd_copy_buffer_to_image(
                    cmd,
                    buf,
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            };
            mem::barrier(
                gpu,
                cmd,
                image.image,
                mem::range(0, 1),
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                mem::TRANSFER_WRITE,
                mem::SHADER_READ,
            );
            self.subtitles = Some((image, s.rect));
        }
        if let Some((image, _)) = old {
            self.slots[self.current].garbage.push(image);
        }
        // Frames still in flight keep the old one until their slot comes round.
        for slot in &mut self.slots {
            slot.scene_set_dirty = true;
        }
        Ok(())
    }

    /// How many times a panel has been painted (0: never, or no such panel).
    pub fn panel_version(&self, panel: PanelId) -> u64 {
        match self.panels.get(panel) {
            Some(Some(p)) if p.painted => p.version,
            _ => 0,
        }
    }

    /// Copies a panel's picture into `dst`, an image of the same size and a
    /// compatible RGBA8 format (an OpenXR quad layer's swapchain image, left
    /// in COLOR_ATTACHMENT_OPTIMAL as OpenXR expects). Recorded into this
    /// frame, after the panel's paint; call between `begin_frame` and
    /// `end_frame`.
    pub fn copy_panel_to(&mut self, panel: PanelId, dst: vk::Image) -> Result<()> {
        let Some(Some(p)) = self.panels.get(panel) else {
            return Err(crate::Error::Unsupported("no such panel".into()));
        };
        if !self.recording {
            return Err(crate::Error::Unsupported("copy outside a frame".into()));
        }
        let (src, extent) = (p.image.image, p.image.extent);
        let cmd = self.slots[self.current].cmd;
        let gpu = &self.gpu;
        // The whole image is overwritten: its old contents can go.
        mem::barrier(
            gpu,
            cmd,
            dst,
            mem::range(0, 1),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            mem::TOP,
            mem::TRANSFER_WRITE,
        );
        mem::barrier(
            gpu,
            cmd,
            src,
            mem::range(0, 1),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            mem::SHADER_READ,
            mem::TRANSFER_READ,
        );
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let region = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            });
        // SAFETY: recording; both images are extent-sized and in the
        // transfer layouts set above.
        unsafe {
            gpu.device.cmd_copy_image(
                cmd,
                src,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                dst,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
            );
        };
        mem::barrier(
            gpu,
            cmd,
            src,
            mem::range(0, 1),
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            mem::TRANSFER_READ,
            mem::SHADER_READ,
        );
        mem::barrier(
            gpu,
            cmd,
            dst,
            mem::range(0, 1),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            mem::TRANSFER_WRITE,
            mem::COLOR_WRITE,
        );
        Ok(())
    }

    /// Fills `dst` (`width`×`height`, RGBA8, e.g. an OpenXR swapchain image)
    /// with `rgba` and leaves it in COLOR_ATTACHMENT_OPTIMAL. Waits for the
    /// GPU; for small, static pictures.
    pub fn upload_rgba(&self, dst: vk::Image, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        let mut staging = Buffer::new(
            &self.gpu,
            rgba.len() as u64,
            vk::BufferUsageFlags::TRANSFER_SRC,
            MemoryLocation::CpuToGpu,
            "upload",
        )?;
        staging.bytes()[..rgba.len()].copy_from_slice(rgba);
        let buf = staging.buffer;
        let r = self.one_shot(|gpu, cmd| {
            mem::barrier(
                gpu,
                cmd,
                dst,
                mem::range(0, 1),
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                mem::TOP,
                mem::TRANSFER_WRITE,
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                });
            // SAFETY: recording; the buffer holds width*height texels.
            unsafe {
                gpu.device.cmd_copy_buffer_to_image(
                    cmd,
                    buf,
                    dst,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &[region],
                );
            };
            mem::barrier(
                gpu,
                cmd,
                dst,
                mem::range(0, 1),
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                mem::TRANSFER_WRITE,
                mem::COLOR_WRITE,
            );
        });
        staging.destroy(&self.gpu);
        r
    }

    /// Reads a painted panel back as `(width, height, RGBA8)`: sRGB-encoded,
    /// premultiplied alpha, as egui painted it. For screenshots of the UI
    /// (the desktop preview); waits for the GPU.
    pub fn read_panel(&self, panel: PanelId) -> Result<(u32, u32, Vec<u8>)> {
        let Some(Some(p)) = self.panels.get(panel) else {
            return Err(crate::Error::Unsupported("no such panel".into()));
        };
        let (image, extent) = (p.image.image, p.image.extent);
        let mut readback = Buffer::new(
            &self.gpu,
            extent.width as u64 * extent.height as u64 * 4,
            vk::BufferUsageFlags::TRANSFER_DST,
            MemoryLocation::GpuToCpu,
            "panel readback",
        )?;
        let buffer = readback.buffer;
        self.wait_idle();
        let read = self.one_shot(|gpu, cmd| {
            mem::barrier(
                gpu,
                cmd,
                image,
                mem::range(0, 1),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                mem::SHADER_READ,
                mem::TRANSFER_READ,
            );
            let region = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: extent.width,
                    height: extent.height,
                    depth: 1,
                });
            // SAFETY: level 0 is in TRANSFER_SRC; the buffer holds it.
            unsafe {
                gpu.device.cmd_copy_image_to_buffer(
                    cmd,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    buffer,
                    &[region],
                );
            };
            mem::barrier(
                gpu,
                cmd,
                image,
                mem::range(0, 1),
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                mem::TRANSFER_READ,
                mem::SHADER_READ,
            );
        });
        let n = (extent.width * extent.height * 4) as usize;
        let px = read.map(|()| readback.bytes()[..n].to_vec());
        readback.destroy(&self.gpu);
        Ok((extent.width, extent.height, px?))
    }
}

/// Blits level 0 down the mip chain and leaves every level shader-readable.
fn generate_mips(gpu: &Gpu, cmd: vk::CommandBuffer, image: vk::Image, w: u32, h: u32, mips: u32) {
    let d = &gpu.device;
    mem::barrier(
        gpu,
        cmd,
        image,
        mem::range(0, 1),
        vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        mem::COLOR_WRITE,
        mem::TRANSFER_READ,
    );
    let (mut mw, mut mh) = (w as i32, h as i32);
    for level in 1..mips {
        let (nw, nh) = ((mw / 2).max(1), (mh / 2).max(1));
        mem::barrier(
            gpu,
            cmd,
            image,
            mem::range(level, 1),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            mem::SHADER_READ,
            mem::TRANSFER_WRITE,
        );
        let sub = |l| vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            mip_level: l,
            base_array_layer: 0,
            layer_count: 1,
        };
        let blit = vk::ImageBlit {
            src_subresource: sub(level - 1),
            src_offsets: [vk::Offset3D::default(), vk::Offset3D { x: mw, y: mh, z: 1 }],
            dst_subresource: sub(level),
            dst_offsets: [vk::Offset3D::default(), vk::Offset3D { x: nw, y: nh, z: 1 }],
        };
        // SAFETY: recording; levels are in the right layouts.
        unsafe {
            d.cmd_blit_image(
                cmd,
                image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::LINEAR,
            );
        };
        mem::barrier(
            gpu,
            cmd,
            image,
            mem::range(level, 1),
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            mem::TRANSFER_WRITE,
            mem::TRANSFER_READ,
        );
        mw = nw;
        mh = nh;
    }
    mem::barrier(
        gpu,
        cmd,
        image,
        mem::range(0, mips),
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        mem::TRANSFER_READ,
        mem::SHADER_READ,
    );
}
