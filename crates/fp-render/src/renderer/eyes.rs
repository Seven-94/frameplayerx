//! The eye passes: planned first, then recorded, or the last ones reused.

use super::quads::{QuadDraw, QuadTexture, QuadVertex};
use super::reuse::{
    EyeFrames, QuadShows, REUSE_MOVE, REUSE_MOVE_CINEMA, Redraw, Shows, Still, moved, shown_params,
};
use super::{EyeTarget, EyeView, Renderer, SHIFTS_BINDING, SKY_BINDING, SLOTS, SUBTITLES_BINDING};
use crate::Result;
use crate::focus::{AimFilter, MEASURE_EVERY, REMEASURE_RAD};
use crate::foveation::Foveation;
use crate::gpu::Gpu;
use crate::mem::{self, Buffer};
use crate::params::{self, SceneParams, VideoParams};
use crate::pipeline::ShadingRate;
use crate::timing::Mark;
use crate::tp10_eyes::Tp10Eyes;
use ash::vk;
use glam::{Mat4, Vec2, Vec3, Vec4, Vec4Swizzles};
use gpu_allocator::MemoryLocation;

/// A frame's eye passes as [`Renderer::prepare`] works them out.
pub(super) struct Planned {
    video: VideoParams,
    eyes: [EyeView; 2],
    vp: [Mat4; 2],
    pub(super) p: SceneParams,
    frame_desc: Option<params::FrameDesc>,
    /// The glow's eye passes, planar and for 10-bit frames read in place.
    glow_eyes: Option<[vk::Pipeline; 2]>,
    measure: Option<f32>,
    measure_glow: bool,
    /// The frame to draw for the depth model.
    pub(super) want_depth: Option<crate::depth3d::Want>,
    want_focus: bool,
    pub(super) tp10: bool,
    sets: Vec<(vk::DescriptorSet, Option<usize>)>,
    quads: bool,
    now: std::time::Instant,
    shows: Shows,
    still: Still,
    /// Why the eye passes must be drawn; `None` when the last can be shown.
    redraw: Option<Redraw>,
}

impl Renderer {
    fn update_scene_set(&mut self) {
        if !self.slots[self.current].scene_set_dirty {
            return;
        }
        let dummy = self.dummy.views[0];
        let shared = self.slots[self.current]
            .shared_bound
            .filter(|_| self.slots[self.current].has_video)
            .and_then(|(buffer, _)| self.imports.nv12_views(buffer));
        const READ: vk::ImageLayout = vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL;
        let views = match (shared, self.slot_video(self.current)) {
            (Some(([y, uv], layout)), _) => vec![(y, layout), (uv, layout), (dummy, READ)],
            (None, Some(v)) => {
                let mut vs: Vec<_> = v.images.iter().map(|i| (i.views[0], READ)).collect();
                vs.resize(3, (dummy, READ));
                vs
            }
            (None, None) => vec![(dummy, READ); 3],
        };
        let set = self.slots[self.current].scene_set;
        self.write_scene_set(set, &views);
        self.slots[self.current].scene_set_dirty = false;
    }

    /// Points `set`, one of this slot's, at a video's planes `views` and what
    /// every eye pass reads.
    pub(super) fn write_scene_set(
        &self,
        set: vk::DescriptorSet,
        views: &[(vk::ImageView, vk::ImageLayout)],
    ) {
        let dummy = self.dummy.views[0];
        let slot = &self.slots[self.current];
        let ubo = [vk::DescriptorBufferInfo::default()
            .buffer(slot.uniform.buffer)
            .range(vk::WHOLE_SIZE)];
        let samplers = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        let images: Vec<[vk::DescriptorImageInfo; 1]> = views
            .iter()
            .map(|&(view, layout)| {
                [vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(layout)]
            })
            .collect();
        let subtitles = [vk::DescriptorImageInfo::default()
            .image_view(self.subtitles.as_ref().map_or(dummy, |(i, _)| i.views[0]))
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let sky = [vk::DescriptorImageInfo::default()
            .image_view(self.sky.as_ref().map_or(dummy, crate::sky::Sky::view))
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let shifts = [vk::DescriptorImageInfo::default()
            .image_view(self.depth3d.view(self.current).unwrap_or(dummy))
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(SHIFTS_BINDING)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&shifts),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(SUBTITLES_BINDING)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&subtitles),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(SKY_BINDING)
                .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                .image_info(&sky),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&ubo),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&samplers),
        ];
        for (i, info) in images.iter().enumerate() {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(2 + i as u32)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(info),
            );
        }
        // SAFETY: the set is not in use by any pending submission (the slot's
        // fence was waited on in begin_frame).
        unsafe { self.gpu.device.update_descriptor_sets(&writes, &[]) };
    }

    /// Records both eye passes.
    pub fn draw(
        &mut self,
        targets: &[EyeTarget; 2],
        eyes: &[EyeView; 2],
        video: &VideoParams,
        quads: &[QuadDraw],
    ) -> Result<()> {
        self.prepare(targets[0].extent, eyes, video, quads)?;
        self.record_eyes(targets)
    }

    /// Works out the next eye passes, `extent` big, and whether the eye
    /// pictures last drawn already show them, turned to follow the head as
    /// the runtime turns a picture it shows again: the same video frame,
    /// subtitles, parameters and quads drawn into the eyes, comfort focus
    /// off, and the head and gaze still enough. Then [`Self::record_eyes`]
    /// draws them, or [`Self::reuse_eyes`] doesn't.
    pub fn prepare(
        &mut self,
        extent: vk::Extent2D,
        eyes: &[EyeView; 2],
        video: &VideoParams,
        quads: &[QuadDraw],
    ) -> Result<bool> {
        let mut video = *video;
        video.cinema = video.cinema.filter(|cinema| {
            cinema.room.is_available()
                && video.format.projection == fp_core::format::Projection::Flat
        });
        // Until the room is loaded, the picture has its size and place in it
        // with nothing drawn round it.
        if let Some(cinema) = video.cinema
            && self.load_cinema(cinema.room)
            && let Some(room) = &mut self.cinemas[cinema.room.slot()]
            && let Err(e) =
                room.prepare_depth(&self.gpu, extent, &mut self.slots[self.current].garbage)
        {
            log::warn!(
                "{:?} cinema unavailable, showing the flat video: {e}",
                cinema.room
            );
            cinema.room.fail();
            video.cinema = None;
        }
        let now = std::time::Instant::now();
        // The film's light on a cinema, eased from frame to frame.
        let film = video
            .cinema
            .filter(|c| c.film_light > 0.0 && self.cinemas[c.room.slot()].is_some())
            .filter(|c| c.room.film_light())
            .map(|c| {
                let strength = c.film_light * c.room.screen_light(c.size);
                self.film.step(now).map(|part| part * strength)
            });
        let in_depth = self.step_depth(&video);
        self.update_scene_set();
        let vp = eyes.map(|e| e.proj * e.view);
        let inv = vp.map(|m| m.inverse());
        if let Some(cinema) = video.cinema
            && let Some(room) = &mut self.cinemas[cinema.room.slot()]
        {
            let to_room = cinema.pose.inverse();
            let eye = |e: &EyeView| (to_room * e.view.inverse()).w_axis.truncate();
            let between = (eye(&eyes[0]) + eye(&eyes[1])) * 0.5;
            room.place(
                self.current,
                vp.map(|m| m * cinema.pose),
                between,
                cinema.seat - cinema.room.seat(1),
                cinema.size,
                film,
            );
        }
        let slot_idx = self.current;
        let s = &self.slots[slot_idx];
        let frame_desc = match (s.tp10_bound, s.shared_bound) {
            (Some((_, desc)), _) | (None, Some((_, desc))) if s.has_video => Some(desc),
            _ => self.slot_video(slot_idx).map(|v| v.desc),
        };
        if let Some(cinema) = video.cinema
            && self.cinemas[cinema.room.slot()].is_some()
            && s.tp10_bound.is_some()
            && let Some(t) = &mut self.tp10_eyes
            && let Err(e) = t.prepare_cinema(&self.gpu, self.color_format, self.video_rate)
        {
            log::warn!("cinema unavailable for this device, showing the flat video: {e}");
            cinema.room.fail();
            video.cinema = None;
        }
        let flat = video.format.projection == fp_core::format::Projection::Flat
            && self.slots[slot_idx].has_video
            && frame_desc.is_some();
        let crop = if flat { self.crop.shown(now) } else { [0.0; 2] };
        let mut p = params::build(&video, frame_desc.as_ref(), inv, crop);
        #[cfg(target_arch = "x86_64")]
        {
            let picture = frame_desc.map_or((1, 1), |d| (d.width.max(1), d.height.max(1)));
            let bound = self.slots[slot_idx].shared_bound;
            let plane = bound.and_then(|(buffer, _)| self.imports.plane_size(buffer));
            params::part_of_planes(&mut p, picture, plane.unwrap_or(picture));
        }
        self.screen_shape = flat.then(|| p.screen.xyz());
        if flat && let Some((_, rect)) = &self.subtitles {
            p.overlay = Vec4::from(*rect);
        }
        // Where the eye passes shade blocks of pixels as one, for the
        // aurora's fine detail; straight ahead without a gaze, as the
        // shading rate maps take it.
        if self.rates.is_some()
            && let Some((inner, outer)) = crate::foveation::zones(self.foveation)
        {
            let ahead = -eyes
                .iter()
                .map(|e| e.view.inverse().z_axis.truncate())
                .sum::<Vec3>();
            let gaze = self.gaze.unwrap_or(ahead).normalize_or(Vec3::NEG_Z);
            p.fovea = gaze.extend(1.0);
            p.fovea_zones = Vec4::new(inner.to_radians(), outer.to_radians(), 0.0, 0.0);
        }
        if let Some(cinema) = video.cinema {
            let depth = eyes.map(|e| {
                crate::cinema::screen_depth(
                    e.view * video.screen_pose,
                    crate::math::from_near(e.proj, cinema.room.near()),
                    p.screen.xy(),
                    p.screen.z,
                )
            });
            (p.fill.z, p.fill.w) = (depth[0], depth[1]);
        }
        p.hdr = params::hdr_levels(&p, self.hdr_peak.peak_nits());
        let want_depth = in_depth.then(|| {
            let eye = |e: &EyeView| e.view.inverse().w_axis.truncate();
            let between = (eye(&eyes[0]) + eye(&eyes[1])) * 0.5;
            let screen = video.screen_pose.w_axis.truncate();
            self.depth3d.apply(&mut p, between.distance(screen));
            self.depth3d.due(now)
        });
        let want_depth = want_depth.flatten();
        // Screen glow, round a flat screen on an opaque background: not in a
        // cinema, nor over passthrough or a chroma key. Its measurements
        // also find the bars a flat video's crop takes.
        let glow_shows = self.glow.wanted()
            && video.cinema.is_none()
            && p.mode[0] == 0
            && p.bg_color.w >= 1.0
            && p.key2.y == 0.0
            && p.key2.z == 0.0
            && self.slots[slot_idx].has_video
            && frame_desc.is_some();
        let crop_measures = flat && self.crop.wanted();
        let film_measures = flat && film.is_some();
        let (glow, measure_glow) = if (glow_shows || crop_measures || film_measures)
            && self.glow.prepare(
                &self.gpu,
                self.color_format,
                self.video_rate,
                (self.scene_pl, self.tp10_eyes.as_ref().map(|t| t.layout)),
                SLOTS,
            ) {
            (
                glow_shows && self.glow.apply(&mut p, now),
                self.glow.due(now),
            )
        } else {
            self.glow.reset();
            (false, false)
        };
        let glow_eyes =
            glow.then(|| [false, true].map(|tp10| self.glow.eye_pipeline(tp10, self.anti_shimmer)));
        let want_focus = video.settings.comfort_focus
            && !video.settings.in_2d
            && video.format.can_comfort_focus()
            && self.slots[slot_idx].has_video;
        // Where comfort focus measures this frame, if it does.
        let mut measure = None;
        if want_focus {
            let now = std::time::Instant::now();
            // The head's turn: between the two eyes' views.
            let to_world = eyes.map(|e| e.view.inverse());
            let head = crate::focus::head_turn(
                (to_world[0].z_axis + to_world[1].z_axis).truncate(),
                (to_world[0].y_axis + to_world[1].y_axis).truncate(),
            );
            // Where the eyes look whenever the headset tracks them, foveated
            // rendering on or not.
            let aim = self.focus_aim.aim(now, self.gaze, head);
            // Landed somewhere else: what is read there is acted on at once.
            if self.focus_aim.take_landed() {
                self.comfort_focus.landed();
            }
            // Each eye's offset from the point between them, and the head's
            // up, in the room frame, to draw each eye from where it is.
            let room = |v: Vec3| p.anchor_inv.transform_vector3(v);
            let at = to_world.map(|m| m.w_axis.truncate());
            let mid = (at[0] + at[1]) * 0.5;
            let offsets = at.map(|e| room(e - mid));
            let spacing = self.comfort_focus.filmed_with(video.lens_spacing);
            let (lever, line) = crate::focus::redraw_lever(&p, aim, offsets, spacing);
            self.comfort_focus
                .follows_eyes(self.focus_aim.from() != crate::focus::AimFrom::Head);
            let focus = self.comfort_focus.step(now, lever);
            let up = room((to_world[0].y_axis + to_world[1].y_axis).truncate());
            if let Some([along, tilt]) = crate::focus::aim_angles(&p, aim)
                && self.focus.is_some()
                // Not while the aim sweeps across a jump of the eyes.
                && self.focus_aim.settled()
                // Something new to read: another frame, the eyes elsewhere, or
                // a still picture not read for a while.
                && self.focus_measured.is_none_or(|(t, at, frame)| {
                    frame != self.shown_frame
                        || at.angle_between(aim) > REMEASURE_RAD
                        || now.saturating_duration_since(t) >= MEASURE_EVERY
                })
            {
                p.focus.x = along;
                p.focus.y = tilt;
                self.focus_measured = Some((now, aim, self.shown_frame));
                measure = Some(along);
            }
            self.focus_log
                .frame(now, self.focus_aim.from(), measure.is_some());
            self.focus_drawn[slot_idx] = Some(measure.is_some());
            // The measurement reads the video as filmed, without it.
            params::set_comfort_focus(
                &mut p,
                spacing,
                focus.relief,
                focus.distance,
                offsets,
                up,
                (line, focus.side_distance),
            );
        } else {
            self.focus_drawn[slot_idx] = None;
            self.comfort_focus.reset();
            self.focus_aim = AimFilter::default();
            if let Some(f) = self.focus.as_mut() {
                f.discard();
            }
        }
        let tp10 = match (self.slots[slot_idx].tp10_bound, self.tp10_eyes.as_mut()) {
            (Some((buffer, desc)), Some(t)) => self.imports.tp10_picture(buffer).map(|pic| {
                params::sample_tp10(&mut p, desc.height, pic.luma_bands, pic.chroma_bands);
                let subtitles = self.subtitles.as_ref().map(|(i, _)| i.views[0]);
                let sky = self
                    .sky
                    .as_ref()
                    .map_or(self.dummy.views[0], crate::sky::Sky::view);
                let dummy = self.dummy.views[0];
                let shifts = self.depth3d.view(slot_idx).unwrap_or(dummy);
                t.write(slot_idx, &p, pic, [subtitles.unwrap_or(dummy), sky, shifts]);
            }),
            _ => None,
        }
        .is_some();
        // Quad vertices: two triangles per quad.
        let mut verts: Vec<QuadVertex> = Vec::with_capacity(quads.len() * 6);
        let mut sets = Vec::with_capacity(quads.len());
        for q in quads {
            let set = match q.texture {
                QuadTexture::White => self.white.set,
                QuadTexture::Panel(id) => match self.panels.get(id).and_then(Option::as_ref) {
                    Some(p) => p.set,
                    None => continue,
                },
            };
            let [a, b] = q.uv;
            let uvs = [
                Vec2::new(a.x, a.y),
                Vec2::new(b.x, a.y),
                Vec2::new(b.x, b.y),
                Vec2::new(a.x, b.y),
            ];
            for i in [0usize, 1, 2, 0, 2, 3] {
                verts.push(QuadVertex {
                    pos: q.corners[i].to_array(),
                    uv: uvs[i].to_array(),
                    color: q.color,
                });
            }
            sets.push((set, q.eye));
        }
        {
            let slot = &mut self.slots[slot_idx];
            slot.uniform.bytes()[..size_of::<SceneParams>()]
                .copy_from_slice(bytemuck::bytes_of(&p));
            let bytes: &[u8] = bytemuck::cast_slice(&verts);
            if bytes.len() as u64 > slot.quad_vb.size {
                let bigger = Buffer::new(
                    &self.gpu,
                    bytes.len() as u64 * 2,
                    vk::BufferUsageFlags::VERTEX_BUFFER,
                    MemoryLocation::CpuToGpu,
                    "quads",
                )?;
                let old = std::mem::replace(&mut slot.quad_vb, bigger);
                slot.garbage_buffers.push(old);
            }
            slot.quad_vb.bytes()[..bytes.len()].copy_from_slice(bytes);
        }
        let shows = Shows {
            params: shown_params(&p),
            hdr: p.hdr.x,
            frame: self.shown_frame,
            subtitles: self.subtitles_version,
            cinema: video.cinema,
            foveation: self.foveation,
            anti_shimmer: self.anti_shimmer,
            extent: (extent.width, extent.height),
            quads: quads
                .iter()
                .map(|q| QuadShows {
                    texture: match q.texture {
                        QuadTexture::White => None,
                        QuadTexture::Panel(id) => Some((id, self.panel_version(id))),
                    },
                    corners: q.corners,
                    uv: q.uv,
                    color: q.color,
                    eye: q.eye,
                })
                .collect(),
        };
        let still = Still::of(eyes, self.gaze, now);
        let aurora = p.env.x > 0.5 && self.sky.as_ref().is_some_and(|sky| sky.due(now));
        let reach = if video.cinema.is_some() {
            REUSE_MOVE_CINEMA
        } else {
            REUSE_MOVE
        };
        let redraw = if want_focus {
            Some(Redraw::Focus)
        } else {
            match &self.last_drawn {
                None => Some(Redraw::First),
                Some((then, at)) => then
                    .differs(&shows)
                    .or_else(|| moved(at, &still, reach, self.foveation != Foveation::Off))
                    .or_else(|| aurora.then_some(Redraw::Aurora))
                    .or_else(|| {
                        (film.is_some() && self.film.moved_on(now)).then_some(Redraw::FilmLight)
                    }),
            }
        };
        self.planned = Some(Planned {
            video,
            eyes: *eyes,
            vp,
            p,
            frame_desc,
            glow_eyes,
            measure,
            measure_glow,
            want_depth,
            want_focus,
            tp10,
            sets,
            quads: !verts.is_empty(),
            now,
            shows,
            still,
            redraw,
        });
        Ok(redraw.is_none())
    }

    /// Shows the eye pictures last drawn again, as [`Self::prepare`] found
    /// they can be: the eye passes aren't drawn.
    pub fn reuse_eyes(&mut self) {
        let Some(plan) = self.planned.take() else {
            return;
        };
        self.stamp(Mark::Eyes);
        self.stamp(Mark::EyesDone);
        if plan.measure_glow {
            self.record_glow(self.current, plan.tp10, plan.now);
        }
        self.record_depth(&plan);
        self.eye_frames.reused += 1;
    }

    /// Records the eye passes [`Self::prepare`] worked out into `targets`.
    pub fn record_eyes(&mut self, targets: &[EyeTarget; 2]) -> Result<()> {
        let Some(plan) = self.planned.take() else {
            return Ok(());
        };
        self.stamp(Mark::Eyes);
        let r = self.record_planned(targets, &plan);
        self.record_depth(&plan);
        self.stamp(Mark::EyesDone);
        self.film.drew(plan.now);
        self.last_drawn = Some((plan.shows, plan.still));
        // Reusable here, but the runtime had none to show again.
        self.eye_frames.drawn[plan.redraw.unwrap_or(Redraw::First) as usize] += 1;
        r
    }

    /// Eye passes drawn, by why, and reused since the last call.
    pub fn take_eye_frames(&mut self) -> EyeFrames {
        std::mem::take(&mut self.eye_frames)
    }

    fn record_planned(&mut self, targets: &[EyeTarget; 2], plan: &Planned) -> Result<()> {
        let Planned {
            video,
            eyes,
            vp,
            p,
            frame_desc,
            glow_eyes,
            measure,
            measure_glow,
            want_focus,
            tp10,
            ref sets,
            quads,
            now,
            ..
        } = *plan;
        let slot_idx = self.current;
        let slot = &self.slots[slot_idx];
        let (gpu, cmd) = (&self.gpu, slot.cmd);
        let d = &gpu.device;
        let bg = video.background;
        // The aurora, drawn before the eye passes sample it.
        if p.env.x > 0.5
            && let Some(sky) = self.sky.as_mut()
        {
            sky.record(gpu, cmd);
        }
        let anti_shimmer = self.anti_shimmer && frame_desc.is_some() && p.mode[0] == 0;
        let room = video.cinema.and_then(|cinema| {
            self.cinemas[cinema.room.slot()]
                .as_ref()
                .map(|room| (cinema, room))
        });
        for (eye, t) in targets.iter().enumerate() {
            mem::barrier(
                gpu,
                cmd,
                t.image,
                mem::range(0, 1),
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                mem::TOP,
                mem::COLOR_WRITE,
            );
            let attachment = [vk::RenderingAttachmentInfo::default()
                .image_view(t.view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue {
                    color: vk::ClearColorValue { float32: bg },
                })];
            let area = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: t.extent,
            };
            let level = self.foveation;
            let mut rate = match self.rates.as_mut().filter(|_| level != Foveation::Off) {
                Some(m) => Some(
                    m.prepare(
                        gpu,
                        cmd,
                        slot_idx,
                        eye,
                        t.extent,
                        eyes[eye].proj.inverse(),
                        self.gaze
                            .map_or(Vec3::NEG_Z, |g| eyes[eye].view.transform_vector3(g)),
                        level,
                    )?,
                ),
                None => None,
            };
            let mut rendering = vk::RenderingInfo::default()
                .render_area(area)
                .layer_count(1)
                .color_attachments(&attachment);
            let depth = room.map(|(_, room)| room.depth_attachment(gpu, cmd));
            if let Some(depth) = depth.as_ref() {
                rendering = rendering.depth_attachment(depth);
            }
            if let Some(rate) = rate.as_mut() {
                rendering = rendering.push_next(rate);
            }
            // SAFETY: recording with valid pipelines, sets and buffers.
            unsafe {
                d.cmd_begin_rendering(cmd, &rendering);
                d.cmd_set_viewport(
                    cmd,
                    0,
                    &[vk::Viewport {
                        x: 0.0,
                        y: 0.0,
                        width: t.extent.width as f32,
                        height: t.extent.height as f32,
                        min_depth: 0.0,
                        max_depth: 1.0,
                    }],
                );
                d.cmd_set_scissor(cmd, 0, &[area]);
                if let Some((cinema, room)) = room {
                    let proj = crate::math::from_near(eyes[eye].proj, cinema.room.near());
                    room.draw(gpu, cmd, proj * eyes[eye].view, cinema);
                }
                let screen_area = if room.is_some() {
                    if frame_desc.is_some() {
                        crate::cinema::screen_area(
                            vp[eye] * video.screen_pose,
                            p.screen.xy(),
                            p.screen.z,
                            area,
                        )
                    } else {
                        None
                    }
                } else {
                    Some(area)
                };
                if let Some(screen_area) = screen_area {
                    d.cmd_set_scissor(cmd, 0, &[screen_area]);
                    let scene_pl = match self.tp10_eyes.as_ref().filter(|_| tp10) {
                        Some(t) => {
                            if room.is_some() {
                                t.bind_cinema(gpu, cmd, slot_idx, anti_shimmer);
                            } else if let Some([_, glowing]) = glow_eyes {
                                t.bind_with(gpu, cmd, slot_idx, glowing);
                            } else {
                                t.bind(gpu, cmd, slot_idx, anti_shimmer, want_focus);
                            }
                            t.layout
                        }
                        None => {
                            // Comfort focus is for 180° and fisheye video, never
                            // the cinema's flat screen.
                            let pipe = match room {
                                Some((_, room)) => room.scene_pipes[usize::from(anti_shimmer)],
                                None if want_focus => self.comfort_pipe,
                                None => match glow_eyes {
                                    Some([glowing, _]) => glowing,
                                    None if anti_shimmer => self.anti_shimmer_pipe,
                                    None => self.scene_pipe,
                                },
                            };
                            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
                            d.cmd_bind_descriptor_sets(
                                cmd,
                                vk::PipelineBindPoint::GRAPHICS,
                                self.scene_pl,
                                0,
                                &[slot.scene_set],
                                &[],
                            );
                            self.scene_pl
                        }
                    };
                    d.cmd_push_constants(
                        cmd,
                        scene_pl,
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        &(eye as u32).to_le_bytes(),
                    );
                    d.cmd_draw(cmd, 3, 1, 0, 0);
                }
                if quads {
                    d.cmd_set_scissor(cmd, 0, &[area]);
                    let pipe = room.map_or(self.quad_pipe, |(_, room)| room.quad_pipe);
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
                    d.cmd_push_constants(
                        cmd,
                        self.quad_pl,
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        bytemuck::bytes_of(&vp[eye]),
                    );
                    d.cmd_bind_vertex_buffers(cmd, 0, &[slot.quad_vb.buffer], &[0]);
                    for (i, &(set, only)) in sets.iter().enumerate() {
                        if only.is_some_and(|e| e != eye) {
                            continue;
                        }
                        d.cmd_bind_descriptor_sets(
                            cmd,
                            vk::PipelineBindPoint::GRAPHICS,
                            self.quad_pl,
                            0,
                            &[set],
                            &[],
                        );
                        d.cmd_draw(cmd, 6, 1, (i * 6) as u32, 0);
                    }
                }
                d.cmd_end_rendering(cmd);
            }
            if t.final_layout != vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL {
                let dst = if t.final_layout == vk::ImageLayout::TRANSFER_SRC_OPTIMAL {
                    mem::TRANSFER_READ
                } else {
                    mem::SHADER_READ
                };
                mem::barrier(
                    gpu,
                    cmd,
                    t.image,
                    mem::range(0, 1),
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    t.final_layout,
                    mem::COLOR_WRITE,
                    dst,
                );
            }
        }
        if let Some(along) = measure {
            self.record_focus(slot_idx, tp10, along);
        }
        if measure_glow {
            self.record_glow(slot_idx, tp10, now);
        }
        Ok(())
    }

    /// Measures the picture's edge colours for screen glow with the eye
    /// passes' own layout and bindings, as [`Self::record_focus`] does.
    fn record_glow(&mut self, slot_idx: usize, tp10: bool, now: std::time::Instant) {
        let slot = &self.slots[slot_idx];
        let (cmd, scene_set) = (slot.cmd, slot.scene_set);
        let (gpu, scene_pl) = (&self.gpu, self.scene_pl);
        let tp10_eyes = self.tp10_eyes.as_ref().filter(|_| tp10);
        self.glow
            .record(gpu, cmd, slot_idx, tp10, now, |pipe| match tp10_eyes {
                Some(t) => t.bind_with(gpu, cmd, slot_idx, pipe),
                // SAFETY: recording; the pipeline was made with the eye
                // passes' layout and the slot's scene set is written for
                // this frame.
                None => unsafe {
                    let d = &gpu.device;
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipe);
                    d.cmd_bind_descriptor_sets(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        scene_pl,
                        0,
                        &[scene_set],
                        &[],
                    );
                },
            });
    }

    /// Draws comfort focus's samples round the aim, at lattice angle `along`
    /// (`fs_focus`, which takes it from the scene's parameters), with the eye
    /// passes' own pipeline layout and bindings, so they read the frame as
    /// the eye passes just did, then matches them.
    fn record_focus(&mut self, slot_idx: usize, tp10: bool, along: f32) {
        let cmd = self.slots[slot_idx].cmd;
        let Some(focus) = self.focus.as_mut() else {
            return;
        };
        let Some((view, extent)) = focus.begin_samples(&self.gpu, cmd, slot_idx) else {
            return;
        };
        let d = &self.gpu.device;
        let attachment = [vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::DONT_CARE)
            .store_op(vk::AttachmentStoreOp::STORE)];
        let area = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent,
        };
        // SAFETY: recording into the slot's command buffer with valid
        // pipelines and descriptors; the frame's planes are still readable as
        // the eye passes left them.
        unsafe {
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(area)
                    .layer_count(1)
                    .color_attachments(&attachment),
            );
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: extent.width as f32,
                    height: extent.height as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(cmd, 0, &[area]);
            match self.tp10_eyes.as_ref().filter(|_| tp10) {
                Some(t) => t.bind_focus(&self.gpu, cmd, slot_idx),
                None => {
                    d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.focus_pipe);
                    d.cmd_bind_descriptor_sets(
                        cmd,
                        vk::PipelineBindPoint::GRAPHICS,
                        self.scene_pl,
                        0,
                        &[self.slots[slot_idx].scene_set],
                        &[],
                    );
                }
            }
            d.cmd_draw(cmd, 3, 1, 0, 0);
            d.cmd_end_rendering(cmd);
        }
        focus.record(&self.gpu, cmd, slot_idx, along);
    }
}

/// The pipelines that sample 10-bit frames in the decoder's buffers, where
/// the GPU converts Q10C (`has_q10c`) and reads those buffers in place.
/// `FRAMEPLAYERX_TP10_EYES=0` converts them as before, for comparisons.
pub(super) fn tp10_eyes(
    gpu: &Gpu,
    color_format: vk::Format,
    sampler: vk::Sampler,
    has_q10c: bool,
    shading_rate: ShadingRate,
) -> Option<Tp10Eyes> {
    let allowed = std::env::var("FRAMEPLAYERX_TP10_EYES").map_or(true, |v| v.trim() != "0");
    if !has_q10c || gpu.memory_fd.is_none() || !allowed {
        return None;
    }
    // Past the slots' own, one each for a frame drawn for its depth.
    match Tp10Eyes::new(gpu, color_format, sampler, 2 * SLOTS, shading_rate) {
        Ok(t) => {
            log::info!("10-bit HEVC read in place is sampled by the eye passes, not converted");
            Some(t)
        }
        Err(e) => {
            log::warn!("10-bit HEVC read in place is converted: {e}");
            None
        }
    }
}
