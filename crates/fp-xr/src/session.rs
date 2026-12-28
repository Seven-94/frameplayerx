//! Session lifecycle, swapchains and the frame loop.

use crate::context::XrContext;
use crate::input::{Actions, InputState};
use crate::{Error, Result, XrContextExt};
use ash::vk::{self, Handle};
use fp_render::{EyeTarget, EyeView, Gpu};
use glam::{Quat, Vec3};
use openxr as xr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What happened while polling events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// Nothing that needs the app's attention.
    None,
    /// The session is running and frames should be produced.
    Running,
    /// The runtime asked us to stop (headset removed, app closed from the
    /// system menu): leave the loop.
    Exit,
}

struct Eye {
    swapchain: xr::Swapchain<xr::Vulkan>,
    images: Vec<vk::Image>,
    views: Vec<vk::ImageView>,
}

/// A flat picture the compositor draws itself, at its own place in the
/// world (`XrCompositionLayerQuad`): UI panels and the pointer. The
/// compositor puts it at its pose for every displayed frame, so it stays put
/// as the head moves, where content in the projection layer is re-warped as
/// if it were far away.
struct QuadLayer {
    swapchain: xr::Swapchain<xr::Vulkan>,
    images: Vec<vk::Image>,
    width: u32,
    height: u32,
    /// The renderer's frame that draws the acquired image. It is released
    /// only when the GPU has finished that frame: SteamVR may show an image
    /// as soon as it is released, with an older picture still in it.
    drawn_in: Option<u64>,
    /// An image has been released at least once: the layer can be shown.
    ready: bool,
}

impl QuadLayer {
    /// Lets the compositor show the acquired image.
    fn release(&mut self) -> Result<()> {
        self.swapchain
            .release_image()
            .ctx("xrReleaseSwapchainImage (quad layer)")?;
        self.drawn_in = None;
        self.ready = true;
        Ok(())
    }
}

/// A quad layer to show this frame.
#[derive(Clone, Copy, Debug)]
pub struct QuadSubmit {
    /// The key the layer was created under.
    pub key: u64,
    /// Centre and orientation in the play space; the picture faces +Z.
    pub pose: (Vec3, Quat),
    /// Width and height in metres.
    pub size: glam::Vec2,
}

pub struct XrSession {
    ctx: Arc<XrContext>,
    gpu: Arc<Gpu>,
    pub session: xr::Session<xr::Vulkan>,
    waiter: xr::FrameWaiter,
    stream: xr::FrameStream<xr::Vulkan>,
    space: xr::Space,
    /// The play space is STAGE, whose origin is on the floor.
    on_floor: bool,
    view_space: xr::Space,
    eyes: Vec<Eye>,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
    actions: Actions,
    state: xr::SessionState,
    running: bool,
    pub blend_mode: xr::EnvironmentBlendMode,
    event_buf: xr::EventDataBuffer,
    /// When the system's recenter (holding the Steam button) moves the play
    /// space; see [`XrSession::recentred_by`].
    recenter_at: Option<xr::Time>,
    /// Dashboard closes left before the first focus, and when the last was;
    /// see [`XrSession::close_dashboard_at_launch`].
    launch_closes: u32,
    launch_closed_at: Option<Instant>,
    quads: std::collections::HashMap<u64, QuadLayer>,
    /// The views the eye pictures last released were drawn for, which a
    /// frame that draws none shows again ([`XrSession::end_frame`]).
    drawn_views: Option<Vec<xr::View>>,
    /// The quad layers of the last frame with [`FrameCtx::eyes`], which one
    /// without them shows again.
    shown_quads: Vec<QuadSubmit>,
    /// When the runtime last said to draw; see [`XrSession::still_shown`].
    told_to_draw: Option<Instant>,
    skipped: Skipped,
    /// Since when the headset has read as taken off.
    off_since: Option<Instant>,
}

/// Frames the runtime would have had go without pictures
/// ([`XrSession::take_skipped`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    /// It said not to draw.
    pub told: u64,
    /// It said to draw but not where the head faces.
    pub no_pose: u64,
}

/// How long after SteamVR last said to draw the display still shows what it
/// is sent: it goes off about 5 s after the headset reads as taken off.
const STILL_SHOWN: Duration = Duration::from_secs(5);

/// How long the headset reads as taken off before it counts as off: on a
/// loose fit it reads so for up to about half a second, over and over.
const OFF_AFTER: Duration = Duration::from_secs(1);

/// One frame in progress.
pub struct FrameCtx {
    pub state: xr::FrameState,
    /// Eye cameras for rendering (empty when there is nothing to draw for;
    /// see [`XrSession::begin_frame`]).
    pub eyes: Option<[EyeView; 2]>,
    /// Head pose in the play space.
    pub head: Option<(Vec3, Quat)>,
    /// The head pose while it is tracked and the session has input focus:
    /// what hands-free navigation points with.
    pub head_aim: Option<(Vec3, Quat)>,
    pub targets: Option<[EyeTarget; 2]>,
    views: Vec<xr::View>,
}

/// Preferred eye formats, sRGB first.
const FORMATS: [vk::Format; 2] = [vk::Format::R8G8B8A8_SRGB, vk::Format::B8G8R8A8_SRGB];

impl XrSession {
    /// Creates the session on `gpu` (which must have been created with
    /// `ctx.creator()`), with eye pictures `eye_resolution` pixels across.
    pub fn new(ctx: Arc<XrContext>, gpu: Arc<Gpu>, eye_resolution: u32) -> Result<XrSession> {
        let mut actions = Actions::new(&ctx.instance, ctx.enabled.ext_eye_gaze_interaction)?;
        let info = xr::vulkan::SessionCreateInfo {
            instance: gpu.instance.handle().as_raw() as _,
            physical_device: gpu.pdev.as_raw() as _,
            device: gpu.device.handle().as_raw() as _,
            queue_family_index: gpu.queue_family,
            queue_index: 0,
        };
        // SAFETY: the Vulkan objects were created through this runtime and
        // outlive the session (the app drops the session first).
        let (session, waiter, stream) =
            unsafe { ctx.instance.create_session::<xr::Vulkan>(ctx.system, &info) }
                .ctx("xrCreateSession")?;
        actions.attach(&session)?;
        // STAGE, as games use. With LOCAL SteamVR switches to seated
        // tracking, and the dashboard opened at Quit came up far too high.
        let base = if session
            .enumerate_reference_spaces()
            .ctx("xrEnumerateReferenceSpaces")?
            .contains(&xr::ReferenceSpaceType::STAGE)
        {
            xr::ReferenceSpaceType::STAGE
        } else {
            xr::ReferenceSpaceType::LOCAL
        };
        let space = session
            .create_reference_space(base, xr::Posef::IDENTITY)
            .ctx("play space")?;
        log::info!("play space {base:?}");
        let view_space = session
            .create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)
            .ctx("view space")?;
        let formats = session
            .enumerate_swapchain_formats()
            .ctx("xrEnumerateSwapchainFormats")?;
        let format = FORMATS
            .iter()
            .copied()
            .find(|f| formats.contains(&(f.as_raw() as u32)))
            .ok_or_else(|| Error::Runtime(format!("no sRGB swapchain format among {formats:?}")))?;
        let extent = eye_extent(&ctx, eye_resolution)?;
        let eyes = make_eyes(&session, &gpu, format, extent)?;
        let blend_mode = ctx
            .blend_modes
            .first()
            .copied()
            .unwrap_or(xr::EnvironmentBlendMode::OPAQUE);
        let ((rw, rh), (mw, mh)) = ctx.eye_sizes()?;
        log::info!(
            "XR session: {}x{} per eye (runtime recommends {rw}x{rh}, allows up to {mw}x{mh}),              {format:?}, blend {blend_mode:?}",
            extent.width,
            extent.height
        );
        Ok(XrSession {
            ctx,
            gpu,
            session,
            waiter,
            stream,
            space,
            on_floor: base == xr::ReferenceSpaceType::STAGE,
            view_space,
            eyes,
            extent,
            format,
            actions,
            state: xr::SessionState::UNKNOWN,
            running: false,
            blend_mode,
            event_buf: xr::EventDataBuffer::new(),
            recenter_at: None,
            launch_closes: 3,
            launch_closed_at: None,
            quads: std::collections::HashMap::new(),
            drawn_views: None,
            shown_quads: Vec::new(),
            told_to_draw: None,
            skipped: Skipped::default(),
            off_since: None,
        })
    }

    /// Makes the eye pictures `resolution` pixels across. Call between
    /// frames.
    pub fn set_eye_resolution(&mut self, resolution: u32) -> Result<()> {
        let extent = eye_extent(&self.ctx, resolution)?;
        if extent == self.extent {
            return Ok(());
        }
        let eyes = make_eyes(&self.session, &self.gpu, self.format, extent)?;
        self.gpu.wait_idle();
        for e in std::mem::replace(&mut self.eyes, eyes) {
            for v in e.views {
                // SAFETY: GPU idle; views were created by us.
                unsafe { self.gpu.device.destroy_image_view(v, None) };
            }
        }
        self.extent = extent;
        self.drawn_views = None;
        log::info!("eye pictures {}x{}", extent.width, extent.height);
        Ok(())
    }

    /// Runs the display at `hz`, through SteamVR's setting for this app: it
    /// changes the rate at once, while `XR_FB_display_refresh_rate` offers
    /// only the current rate and refuses requests.
    pub fn set_refresh_rate(&self, hz: u32) {
        self.ctx.set_steamvr_refresh_rate(hz);
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn state(&self) -> xr::SessionState {
        self.state
    }

    /// Whether the headset was taken off and is still off. One that hasn't
    /// been on since the app started doesn't count.
    pub fn taken_off(&self) -> bool {
        self.off_since.is_some_and(|t| t.elapsed() >= OFF_AFTER)
    }

    /// The floor's height in the play space, metres, where the runtime knows
    /// it: the STAGE space's origin is on the floor.
    pub fn floor(&self) -> Option<f32> {
        self.on_floor.then_some(0.0)
    }

    /// Whether the runtime supports a blend mode showing the real world.
    pub fn supports_passthrough_blend(&self) -> bool {
        self.ctx
            .blend_modes
            .contains(&xr::EnvironmentBlendMode::ALPHA_BLEND)
    }

    pub fn set_passthrough(&mut self, on: bool) {
        self.blend_mode = if on && self.supports_passthrough_blend() {
            xr::EnvironmentBlendMode::ALPHA_BLEND
        } else {
            xr::EnvironmentBlendMode::OPAQUE
        };
    }

    /// Asks the runtime to end the session; [`XrSession::poll`] reports
    /// [`SessionEvent::Exit`] once it has.
    pub fn request_exit(&self) {
        if self.running
            && let Err(e) = self.session.request_exit()
        {
            log::warn!("xrRequestExitSession: {e}");
        }
    }

    /// Closes SteamVR's dashboard while it covers the app before the app's
    /// first focus, 3 times at most, 2 s apart: Steam leaves it, with its
    /// game menu, in front of a non-Steam shortcut it starts, where SteamVR
    /// closes it for a store game. Call once per loop iteration.
    pub fn close_dashboard_at_launch(&mut self) {
        match self.state {
            xr::SessionState::FOCUSED => self.launch_closes = 0,
            xr::SessionState::VISIBLE
                if self.launch_closes > 0
                    && self
                        .launch_closed_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) =>
            {
                self.ctx.hide_steamvr_dashboard();
                self.launch_closes -= 1;
                self.launch_closed_at = Some(Instant::now());
            }
            _ => {}
        }
    }

    /// Processes runtime events. Call once per loop iteration.
    pub fn poll(&mut self) -> Result<SessionEvent> {
        let mut result = SessionEvent::None;
        while let Some(event) = self
            .ctx
            .instance
            .poll_event(&mut self.event_buf)
            .ctx("xrPollEvent")?
        {
            match event {
                xr::Event::SessionStateChanged(e) => {
                    let before = std::mem::replace(&mut self.state, e.state());
                    self.off_since = off_since(self.off_since, before, self.state, Instant::now());
                    log::info!("XR session state: {:?}", self.state);
                    match self.state {
                        xr::SessionState::READY => {
                            self.session
                                .begin(xr::ViewConfigurationType::PRIMARY_STEREO)
                                .ctx("xrBeginSession")?;
                            self.running = true;
                        }
                        xr::SessionState::STOPPING => {
                            self.session.end().ctx("xrEndSession")?;
                            self.running = false;
                        }
                        xr::SessionState::EXITING | xr::SessionState::LOSS_PENDING => {
                            return Ok(SessionEvent::Exit);
                        }
                        _ => {}
                    }
                }
                xr::Event::ReferenceSpaceChangePending(e)
                    if matches!(
                        e.reference_space_type(),
                        xr::ReferenceSpaceType::STAGE | xr::ReferenceSpaceType::LOCAL
                    ) =>
                {
                    log::info!("system recenter");
                    self.recenter_at = Some(e.change_time());
                }
                xr::Event::InteractionProfileChanged(_) => {
                    self.actions.find_controllers(&self.session);
                }
                xr::Event::InstanceLossPending(_) => return Ok(SessionEvent::Exit),
                _ => {}
            }
        }
        if self.running {
            result = SessionEvent::Running;
        }
        Ok(result)
    }

    /// Whether the system recentered and the moved play space is in use by
    /// `time` (a frame's predicted display time); true once per recenter.
    /// The space stays level, so it only turns to where the head faces.
    pub fn recentred_by(&mut self, time: xr::Time) -> bool {
        match self.recenter_at {
            Some(at) if time.as_nanos() >= at.as_nanos() => {
                self.recenter_at = None;
                true
            }
            _ => false,
        }
    }

    /// Waits for the next frame and locates the views. Draw into
    /// [`XrSession::acquire_eyes`], or show the last eye pictures again,
    /// then call [`XrSession::end_frame`] after submitting GPU work.
    ///
    /// SteamVR says not to draw as soon as the headset reads as taken off,
    /// which a loose fit can set off for a frame or half a second, over and
    /// over, while the display goes on showing what it is sent. Those frames
    /// are drawn as any other.
    pub fn begin_frame(&mut self) -> Result<FrameCtx> {
        let state = self.waiter.wait().ctx("xrWaitFrame")?;
        self.stream.begin().ctx("xrBeginFrame")?;
        let mut ctx = FrameCtx {
            state,
            eyes: None,
            head: None,
            head_aim: None,
            targets: None,
            views: Vec::new(),
        };
        if state.should_render {
            self.told_to_draw = Some(Instant::now());
        } else {
            self.skipped.told += 1;
            if !self.still_shown() {
                return Ok(ctx);
            }
        }
        let located = self.session.locate_views(
            xr::ViewConfigurationType::PRIMARY_STEREO,
            state.predicted_display_time,
            &self.space,
        );
        let (flags, views) = match located {
            // Not asked to draw this frame, so it can go without.
            Err(_) if !state.should_render => return Ok(ctx),
            located => located.ctx("xrLocateViews")?,
        };
        if !flags.contains(xr::ViewStateFlags::ORIENTATION_VALID) || views.len() < 2 {
            self.skipped.no_pose += u64::from(state.should_render);
            return Ok(ctx);
        }
        if let Ok(loc) = self
            .view_space
            .locate(&self.space, state.predicted_display_time)
        {
            let head = crate::pose(loc.pose);
            ctx.head = Some(head);
            let tracked = xr::SpaceLocationFlags::POSITION_VALID
                | xr::SpaceLocationFlags::ORIENTATION_VALID
                | xr::SpaceLocationFlags::ORIENTATION_TRACKED;
            if self.state == xr::SessionState::FOCUSED && loc.location_flags.contains(tracked) {
                ctx.head_aim = Some(head);
            }
        }
        let eye = |v: &xr::View| {
            let (p, q) = crate::pose(v.pose);
            EyeView {
                view: fp_render::math::view(p, q),
                proj: fp_render::math::projection(
                    fp_render::math::Fov {
                        left: v.fov.angle_left,
                        right: v.fov.angle_right,
                        up: v.fov.angle_up,
                        down: v.fov.angle_down,
                    },
                    0.05,
                    200.0,
                ),
            }
        };
        ctx.eyes = Some([eye(&views[0]), eye(&views[1])]);
        ctx.views = views;
        Ok(ctx)
    }

    /// This frame's eye pictures to draw into, which
    /// [`XrSession::end_frame`] shows. Call at most once a frame, and only
    /// with [`FrameCtx::eyes`].
    pub fn acquire_eyes(&mut self, ctx: &mut FrameCtx) -> Result<[EyeTarget; 2]> {
        let mut targets = Vec::new();
        for e in &mut self.eyes {
            let i = e.swapchain.acquire_image().ctx("xrAcquireSwapchainImage")? as usize;
            e.swapchain
                .wait_image(xr::Duration::INFINITE)
                .ctx("xrWaitSwapchainImage")?;
            targets.push(EyeTarget {
                image: e.images[i],
                view: e.views[i],
                extent: self.extent,
                final_layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            });
        }
        let targets = [targets[0], targets[1]];
        ctx.targets = Some(targets);
        Ok(targets)
    }

    /// Whether there are eye pictures to show again, drawn at the current
    /// size.
    pub fn can_reuse_eyes(&self) -> bool {
        self.drawn_views.is_some()
    }

    /// Whether the display still shows what it is sent, whatever the
    /// session's state: the runtime said to draw no more than
    /// [`STILL_SHOWN`] ago.
    fn still_shown(&self) -> bool {
        self.told_to_draw.is_some_and(|t| t.elapsed() < STILL_SHOWN)
    }

    /// The frames the runtime skipped since the last call.
    pub fn take_skipped(&mut self) -> Skipped {
        std::mem::take(&mut self.skipped)
    }

    /// Quad layers need RGBA8 sRGB swapchains (the format panels are
    /// painted in); otherwise everything stays in the projection layer.
    pub fn supports_quad_layers(&self) -> bool {
        self.format == vk::Format::R8G8B8A8_SRGB
    }

    fn quad_layer(&mut self, key: u64, width: u32, height: u32) -> Result<&mut QuadLayer> {
        let stale = self
            .quads
            .get(&key)
            .is_some_and(|q| (q.width, q.height) != (width, height));
        if stale {
            self.quads.remove(&key);
        }
        if !self.quads.contains_key(&key) {
            let swapchain = self
                .session
                .create_swapchain(&xr::SwapchainCreateInfo {
                    create_flags: xr::SwapchainCreateFlags::EMPTY,
                    usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                        | xr::SwapchainUsageFlags::TRANSFER_DST,
                    format: self.format.as_raw() as u32,
                    sample_count: 1,
                    width,
                    height,
                    face_count: 1,
                    array_size: 1,
                    mip_count: 1,
                })
                .ctx("xrCreateSwapchain (quad layer)")?;
            let images = swapchain
                .enumerate_images()
                .ctx("xrEnumerateSwapchainImages")?
                .into_iter()
                .map(vk::Image::from_raw)
                .collect();
            self.quads.insert(
                key,
                QuadLayer {
                    swapchain,
                    images,
                    width,
                    height,
                    drawn_in: None,
                    ready: false,
                },
            );
        }
        Ok(self.quads.get_mut(&key).expect("inserted above"))
    }

    /// The image to draw a quad layer's new picture into (created on first
    /// use, `width`x`height`). The caller records the writes into the
    /// renderer's frame `frame`; the picture shows once
    /// [`XrSession::release_quads`] finds that done. Not for a layer that is
    /// [`XrSession::quad_layer_busy`].
    pub fn quad_layer_image(
        &mut self,
        key: u64,
        width: u32,
        height: u32,
        frame: u64,
    ) -> Result<vk::Image> {
        let q = self.quad_layer(key, width, height)?;
        let i = q
            .swapchain
            .acquire_image()
            .ctx("xrAcquireSwapchainImage (quad layer)")? as usize;
        q.swapchain
            .wait_image(xr::Duration::INFINITE)
            .ctx("xrWaitSwapchainImage (quad layer)")?;
        q.drawn_in = Some(frame);
        Ok(q.images[i])
    }

    /// Whether a quad layer's last picture is still being drawn.
    pub fn quad_layer_busy(&self, key: u64) -> bool {
        self.quads.get(&key).is_some_and(|q| q.drawn_in.is_some())
    }

    /// Shows the quad layers' new pictures whose frame is `finished`.
    pub fn release_quads(&mut self, finished: impl Fn(u64) -> bool) -> Result<()> {
        for q in self.quads.values_mut() {
            if q.drawn_in.is_some_and(&finished) {
                q.release()?;
            }
        }
        Ok(())
    }

    /// Whether one of `quads` comes into view this frame with its picture
    /// still being drawn. That is worth waiting for: until it is released
    /// the layer shows what it held when it was last in view, or nothing.
    pub fn quads_awaited(&self, quads: &[QuadSubmit]) -> bool {
        quads.iter().any(|s| {
            let shown = self.shown_quads.iter().any(|old| old.key == s.key);
            self.quads
                .get(&s.key)
                .is_some_and(|q| q.drawn_in.is_some() && !(shown && q.ready))
        })
    }

    /// Whether a quad layer has a picture to show.
    pub fn quad_layer_ready(&self, key: u64) -> bool {
        self.quads
            .get(&key)
            .is_some_and(|q| q.ready || q.drawn_in.is_some())
    }

    /// A quad layer whose picture never changes: `fill` writes it once,
    /// waiting for the GPU, and it is released straight away.
    pub fn static_quad_layer(
        &mut self,
        key: u64,
        width: u32,
        height: u32,
        fill: impl FnOnce(vk::Image) -> std::result::Result<(), String>,
    ) -> Result<()> {
        if self.quad_layer_ready(key) {
            return Ok(());
        }
        let image = self.quad_layer_image(key, width, height, 0)?;
        fill(image).map_err(Error::Runtime)?;
        self.quads.get_mut(&key).expect("created above").release()
    }

    /// Releases the eye pictures and submits them, then `quads`
    /// on top of it in order. A frame without [`FrameCtx::eyes`] shows the
    /// last one's again while it would be seen: for a frame with no layers
    /// SteamVR shows a picture of its own, over passthrough too, and hides
    /// the quads, so a single one flashed everything black.
    pub fn end_frame(&mut self, ctx: FrameCtx, quads: &[QuadSubmit]) -> Result<()> {
        let time = ctx.state.predicted_display_time;
        if ctx.targets.is_some() {
            for e in &mut self.eyes {
                e.swapchain.release_image().ctx("xrReleaseSwapchainImage")?;
            }
            self.drawn_views = Some(ctx.views);
        }
        let seen = self.still_shown()
            || matches!(
                self.state,
                xr::SessionState::VISIBLE | xr::SessionState::FOCUSED
            );
        if ctx.eyes.is_some() {
            self.shown_quads.clear();
            self.shown_quads.extend_from_slice(quads);
        }
        // Drawn this frame, or shown again as drawn for the views then: the
        // runtime turns them to where the head is now.
        let Some(shown) = self
            .drawn_views
            .as_ref()
            .filter(|_| ctx.eyes.is_some() || seen)
        else {
            return self
                .stream
                .end(time, self.blend_mode, &[])
                .ctx("xrEndFrame");
        };
        let rect = xr::Rect2Di {
            offset: xr::Offset2Di { x: 0, y: 0 },
            extent: xr::Extent2Di {
                width: self.extent.width as i32,
                height: self.extent.height as i32,
            },
        };
        let views: Vec<xr::CompositionLayerProjectionView<xr::Vulkan>> = shown
            .iter()
            .zip(&self.eyes)
            .map(|(v, e)| {
                xr::CompositionLayerProjectionView::new()
                    .pose(v.pose)
                    .fov(v.fov)
                    .sub_image(
                        xr::SwapchainSubImage::new()
                            .swapchain(&e.swapchain)
                            .image_rect(rect)
                            .image_array_index(0),
                    )
            })
            .collect();
        let mut flags = xr::CompositionLayerFlags::EMPTY;
        if self.blend_mode == xr::EnvironmentBlendMode::ALPHA_BLEND {
            flags |= xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA;
        }
        let layer = xr::CompositionLayerProjection::new()
            .layer_flags(flags)
            .space(&self.space)
            .views(&views);
        let quad_layers: Vec<xr::CompositionLayerQuad<xr::Vulkan>> = self
            .shown_quads
            .iter()
            .filter_map(|s| {
                let q = self.quads.get(&s.key).filter(|q| q.ready)?;
                Some(
                    xr::CompositionLayerQuad::new()
                        // Rounded corners and the ray's soft edges are alpha.
                        .layer_flags(xr::CompositionLayerFlags::BLEND_TEXTURE_SOURCE_ALPHA)
                        .space(&self.space)
                        .eye_visibility(xr::EyeVisibility::BOTH)
                        .sub_image(
                            xr::SwapchainSubImage::new()
                                .swapchain(&q.swapchain)
                                .image_rect(xr::Rect2Di {
                                    offset: xr::Offset2Di { x: 0, y: 0 },
                                    extent: xr::Extent2Di {
                                        width: q.width as i32,
                                        height: q.height as i32,
                                    },
                                })
                                .image_array_index(0),
                        )
                        .pose(crate::to_pose(s.pose.0, s.pose.1))
                        .size(xr::Extent2Df {
                            width: s.size.x,
                            height: s.size.y,
                        }),
                )
            })
            .collect();
        let mut all: Vec<&xr::CompositionLayerBase<xr::Vulkan>> = vec![&*layer];
        all.extend(quad_layers.iter().map(|q| &**q));
        self.stream
            .end(time, self.blend_mode, &all)
            .ctx("xrEndFrame")
    }

    /// The eye pictures' width the runtime recommends: on SteamVR, what its
    /// resolution settings come to.
    pub fn recommended_width(&self) -> Result<u32> {
        Ok(self.ctx.eye_sizes()?.0.0)
    }

    /// Controller state at `time`.
    pub fn input(&self, time: xr::Time) -> InputState {
        self.actions.read(&self.session, &self.space, time)
    }

    pub fn buzz(&self, hand: usize, amplitude: f32, millis: i64) {
        self.actions.buzz(&self.session, hand, amplitude, millis);
    }

    /// Interaction profiles that accepted bindings.
    pub fn bindings(&self) -> &[crate::BoundProfile] {
        &self.actions.bound
    }

    /// Whether the session currently owns input focus (false while the SteamVR
    /// dashboard or another system overlay is up).
    pub fn is_focused(&self) -> bool {
        self.state == xr::SessionState::FOCUSED
    }
}

/// Since when the headset has read as taken off, once the session's state
/// goes `from` one `to` another at `now`: SteamVR stops showing the app then,
/// while its dashboard leaves the app VISIBLE behind it.
fn off_since(
    since: Option<Instant>,
    from: xr::SessionState,
    to: xr::SessionState,
    now: Instant,
) -> Option<Instant> {
    let shown = |s| matches!(s, xr::SessionState::VISIBLE | xr::SessionState::FOCUSED);
    if shown(to) {
        None
    } else if shown(from) {
        Some(now)
    } else {
        since
    }
}

/// The eye pictures' size for `resolution` pixels across: the runtime's
/// recommended shape, within its largest.
fn eye_extent(ctx: &XrContext, resolution: u32) -> Result<vk::Extent2D> {
    let ((rw, rh), (mw, mh)) = ctx.eye_sizes()?;
    let width = resolution.min(mw).max(1);
    let height = (u64::from(width) * u64::from(rh) / u64::from(rw.max(1))) as u32;
    Ok(vk::Extent2D {
        width,
        height: height.clamp(1, mh.max(1)),
    })
}

/// Each eye's swapchain at `extent`, with a view of every image.
fn make_eyes(
    session: &xr::Session<xr::Vulkan>,
    gpu: &Gpu,
    format: vk::Format,
    extent: vk::Extent2D,
) -> Result<Vec<Eye>> {
    let mut eyes = Vec::new();
    for _ in 0..2 {
        let swapchain = session
            .create_swapchain(&xr::SwapchainCreateInfo {
                create_flags: xr::SwapchainCreateFlags::EMPTY,
                usage_flags: xr::SwapchainUsageFlags::COLOR_ATTACHMENT
                    | xr::SwapchainUsageFlags::SAMPLED,
                format: format.as_raw() as u32,
                sample_count: 1,
                width: extent.width,
                height: extent.height,
                face_count: 1,
                array_size: 1,
                mip_count: 1,
            })
            .ctx("xrCreateSwapchain")?;
        let images: Vec<vk::Image> = swapchain
            .enumerate_images()
            .ctx("xrEnumerateSwapchainImages")?
            .into_iter()
            .map(vk::Image::from_raw)
            .collect();
        let mut views = Vec::new();
        for &img in &images {
            views.push(fp_render::mem::view(gpu, img, format, 0, 1)?);
        }
        eyes.push(Eye {
            swapchain,
            images,
            views,
        });
    }
    Ok(eyes)
}

impl Drop for XrSession {
    fn drop(&mut self) {
        self.gpu.wait_idle();
        for e in &self.eyes {
            for &v in &e.views {
                // SAFETY: GPU idle; views were created by us.
                unsafe { self.gpu.device.destroy_image_view(v, None) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xr::SessionState as S;

    #[test]
    fn the_headset_is_off_from_when_the_app_stops_showing_until_it_shows_again() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        // Started with the headset on the desk: it hasn't come off.
        assert_eq!(off_since(None, S::READY, S::SYNCHRONIZED, at(0)), None);
        assert_eq!(off_since(None, S::SYNCHRONIZED, S::VISIBLE, at(1)), None);
        // SteamVR's dashboard over the app.
        assert_eq!(off_since(None, S::FOCUSED, S::VISIBLE, at(2)), None);
        let off = off_since(None, S::VISIBLE, S::SYNCHRONIZED, at(3));
        assert_eq!(off, Some(at(3)));
        assert_eq!(off_since(off, S::SYNCHRONIZED, S::STOPPING, at(4)), off);
        assert_eq!(off_since(off, S::SYNCHRONIZED, S::VISIBLE, at(5)), None);
    }
}
