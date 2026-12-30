//! Headless preview: renders the app offscreen with a simulated head and
//! right controller, driven by a small script, and saves screenshots.
//!
//! Script commands (one per line; `#` starts a comment at the start of a
//! line or after a space, so a Jellyfin address's `#item=` stays):
//!
//! | command | effect |
//! |---|---|
//! | `frames N` | run N frames |
//! | `wait SECONDS` | run frames in real time |
//! | `wait-playing [TIMEOUT]` | run until a video is playing |
//! | `look YAW PITCH [ROLL]` | head direction (and roll, to lie on your side) in degrees |
//! | `recenter` | recenter on where the head faces |
//! | `gaze YAW PITCH` / `gaze off` | where the eyes look, in degrees from where the head faces (simulated eye tracking) |
//! | `hands-free on/off` | set Settings › Controls › Hands-free navigation |
//! | `point-with-head on/off` | set Settings › Input devices › Point with your head |
//! | `key SPEC` | press and release a keyboard shortcut or character (`space`, `shift+left`, `k`) |
//! | `mouse-move DX DY` | move the virtual mouse pointer by DX, DY counts |
//! | `mouse-click [left\|right\|middle\|back\|forward]` | press and release a mouse button |
//! | `wheel DY [DX]` | turn the mouse scroll wheel |
//! | `keyboard LANGUAGE [TYPED [CHOICE ...]]` | show the on-screen keyboard of a language (`de`, `zh-TW`), as if TYPED were being composed and the CHOICEs offered for it |
//! | `km-devices [NAMES]` | list connected keyboard/mouse names in Settings › Controls |
//! | `controllers frame/touch/index/vive` | the VR controllers are of that kind |
//! | `gamepad xbox/playstation/off` | a gamepad is connected, its buttons named so |
//! | `pad BUTTON [FRAMES]` | press a gamepad button or push a stick (`south`, `right_trigger`, `left_stick_up`), hold it for FRAMES and let go |
//! | `look-at PANEL X Y` | turn the head to a panel's fractional X, Y: when the head points, its dot goes there |
//! | `foveation off/low/high` | set Settings › General › Display › Foveated rendering |
//! | `anti-shimmer on/off` | set Settings › General › Display › Anti-shimmer |
//! | `film-light on/off/PERCENT` | set Settings › Environment › Dimming › Film light, and how strong it is |
//! | `environment classic/luxe/grand/den/park/dark` | set the global flat-video background |
//! | `video-environment classic/luxe/grand/den/park/dark/global` | set the open video's background |
//! | `format-flat` | play the open video on a flat screen, keeping its stereo layout |
//! | `hide-controls` | hide floating panels and controller rays while a video plays |
//! | `aim YAW PITCH` | controller ray direction in degrees |
//! | `point PANEL X Y` | aim at a panel (`main`, `bar`, `adjust`, `keyboard`, `tracks`, `perf`) at fractional X, Y |
//! | `click` | pull and release the trigger |
//! | `button a/b/x/y/menu/stick/shoulder` | press and release a right-hand button |
//! | `stick X Y FRAMES` | hold the thumbstick |
//! | `squeeze` | squeeze and release the grip |
//! | `grip V` / `trigger V` | hold the grip / trigger at V (0..1) until changed |
//! | `status` | print what is playing and the view settings |
//! | `open LOCATION` | open a file or URL |
//! | `close` | close the open video, as its Close button does |
//! | `seek SECONDS` | play the open video from SECONDS |
//! | `quality NAME` | play `automatic`, `original` or a transcode by its label (`1440p`) |
//! | `loop video` / `loop playlist` | turn Loop video or Up next's Loop on or off |
//! | `autoplay` | turn Autoplay on or off |
//! | `open-list` | play the library's videos as Play all does, from the first |
//! | `shuffle` | shuffle Up next, keeping the current video first |
//! | `shot NAME` | save the left eye as OUT_DIR/NAME.png |
//! | `sbs NAME` | save both eyes side by side |
//! | `screen NAME [TAB]` | show a browser screen (`home`, `library`, `sources`, `settings` and its tab) |
//! | `enter NAME` | open a folder of the listing on screen, as pressing it does |
//! | `tab NAME` | press a tab in the top bar (`home`, `history`, `sources`, `settings`, `playlists`) |
//! | `adjust [TAB]` | open the adjustments panel (at tab TAB) |
//! | `tracks` | open the audio and subtitles picker |
//! | `subtitle-preview [results\|empty\|unavailable\|allowance\|account]` | show a fixture for the OpenSubtitles panel |
//! | `filters` | open the Filters drawer of the source page shown (a Jellyfin grid, a feed) |
//! | `chroma` | turn chroma key on for the open video |
//! | `bookmark` | press Bookmark, as on the control bar |
//! | `cast-ask TITLE` | ask whether a new device may cast (with Casting to this headset on) |
//! | `panel PANEL NAME` | save a panel's image flat, pixel for pixel, as OUT_DIR/NAME.png |
//! | `camera W H [HFOV] [SHIFT_Y] [SSAA]` | set showcase camera size, horizontal FOV (deg), vertical lens shift and supersampling |
//! | `head-offset X Y Z` | offset the camera from `(0, 1.6, 0)` in metres |
//! | `lights LEVEL` / `lights auto` | hold cinema and aurora house lights at `0..1`, or restore auto dimming |
//! | `pointer-hide` / `pointer-show` | hide or show the simulated controller ray and cursor dot |
//! | `wait-cinema [TIMEOUT]` | run until the active cinema room has finished loading on the GPU |
//! | `resume` | resume playback of a paused open video |
//! | `headset off` / `headset on` | take the headset off, or put it back on |
//! | `sweep YAW0 PITCH0 YAW1 PITCH1 FRAMES [L0 L1]` | smooth eased camera pan (with optional lights fade) |
//! | `glide PANEL X0 Y0 X1 Y1 FRAMES` | smooth eased pointer sweep across a panel |
//! | `fade-lights L0 L1 FRAMES` | smooth eased house-lights transition |
//! | `record-start FILE [FPS]` / `record-stop` | pipe supersampled frames into `ffmpeg` |

use crate::Error;
use crate::app::{App, FrameInput};
use crate::cli::Args;
use crate::platform::audio_outputs::{AudioOutput, AudioOutputs};
use fp_render::capture::OffscreenEyes;
use fp_render::math::{Fov, projection, view};
use fp_render::{EyeView, Gpu, Renderer};
use fp_xr::{Controllers, Hand};
use glam::{EulerRot, Quat, Vec2, Vec3};
use std::io::Write;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_SCRIPT: &str = "wait 1.5\nshot home\n";
const EYE_HEIGHT: f32 = 1.6;
const IPD: f32 = 0.064;

struct Recorder {
    child: Child,
    stdin: ChildStdin,
    fps: f32,
    frames: u64,
    path: std::path::PathBuf,
}

struct Sim {
    app: App,
    renderer: Renderer,
    eyes: OffscreenEyes,
    eyes_drawn: bool,
    width: u32,
    height: u32,
    ssaa: u32,
    hfov_deg: f32,
    shift_y: f32,
    centered_eye: bool,
    head_offset: Vec3,
    lights: Option<f32>,
    recorder: Option<Recorder>,
    virtual_time: f64,
    head: Quat,
    /// Where the eyes look, from where the head faces.
    gaze: Option<Quat>,
    hand: Hand,
    controllers: Controllers,
    headset_off: bool,
    start: Instant,
    last: Instant,
    frames: u64,
    gpu_ms: crate::perf::GpuWindow,
    out: std::path::PathBuf,
}

/// The screen a script names.
fn screen_named(name: &str) -> Result<crate::ui::Screen, Error> {
    use crate::ui::Screen;
    Ok(match name {
        "home" => Screen::Home,
        "history" => Screen::History,
        "sources" => Screen::Sources,
        "settings" => Screen::Settings,
        "playlists" => Screen::Playlists,
        "upnext" => Screen::UpNext,
        other => return Err(format!("no screen {other:?}").into()),
    })
}

fn dir_quat(yaw: f32, pitch: f32) -> Quat {
    Quat::from_euler(EulerRot::YXZ, yaw.to_radians(), pitch.to_radians(), 0.0)
}

impl Sim {
    fn head_pos(&self) -> Vec3 {
        Vec3::new(0.0, EYE_HEIGHT, 0.0) + self.head_offset
    }

    fn hand_pos(&self) -> Vec3 {
        self.head_pos() + Vec3::new(0.18, -0.3, -0.25)
    }

    fn render_size(&self) -> (u32, u32) {
        (self.width * self.ssaa, self.height * self.ssaa)
    }

    fn camera_fov(&self) -> Fov {
        let tan_x = (self.hfov_deg * 0.5).to_radians().tan();
        let aspect = self.height as f32 / self.width.max(1) as f32;
        let tan_y = tan_x * aspect;
        let tan_u = tan_y * (1.0 + 2.0 * self.shift_y);
        let tan_d = tan_y * (-1.0 + 2.0 * self.shift_y);
        Fov {
            left: (-tan_x).atan(),
            right: tan_x.atan(),
            up: tan_u.atan(),
            down: tan_d.atan(),
        }
    }

    fn step(&mut self) -> Result<bool, Error> {
        let (dt, time) = if let Some(rec) = &self.recorder {
            let dt = 1.0 / rec.fps;
            self.virtual_time += f64::from(dt);
            if let Some(p) = &self.app.playback {
                p.player.set_manual_clock(true);
                p.player.step_manual_clock(f64::from(dt));
            }
            (dt, self.virtual_time)
        } else {
            let dt = self.last.elapsed().as_secs_f32().clamp(0.001, 0.1);
            let t = self.start.elapsed().as_secs_f64();
            self.virtual_time = t;
            (dt, t)
        };
        self.last = Instant::now();
        self.renderer.begin_frame()?;
        self.gpu_ms.push(self.renderer.gpu_times());
        let hands = [Hand::default(), self.hand];
        let head = Some((self.head_pos(), self.head));
        let mut out = self.app.frame(
            &mut self.renderer,
            FrameInput {
                time,
                dt,
                head,
                head_aim: head,
                hands,
                controllers: Some(self.controllers),
                passthrough_available: true,
                layers: false,
                frame_ms: None,
                display_hz: None,
                recentred: false,
                unfocused: self.headset_off,
                headset_off: self.headset_off,
                // Its eyes stand above the floor at 0.
                floor: Some(0.0),
            },
        );
        if let Some(level) = self.lights {
            if let Some(c) = &mut out.video.cinema {
                c.lights = level;
            }
            if let Some(a) = &mut out.video.aurora {
                a.lights = level;
            }
        }
        if let Err(e) = self.renderer.set_video(out.frame.as_ref()) {
            log::warn!("set_video: {e}");
            let _ = self.renderer.set_video(None);
        }
        self.renderer
            .set_upcoming(std::mem::take(&mut out.upcoming));
        let proj = projection(self.camera_fov(), 0.05, 200.0);
        let ipd = if self.centered_eye { 0.0 } else { IPD };
        let right = self.head * Vec3::X * (ipd / 2.0);
        let ev = |p: Vec3| EyeView {
            view: view(p, self.head),
            proj,
        };
        let eyes = [ev(self.head_pos() - right), ev(self.head_pos() + right)];
        self.renderer
            .set_gaze(self.gaze.map(|g| self.head * g * Vec3::NEG_Z));
        self.renderer
            .set_foveation(self.app.settings.display.foveation);
        self.renderer
            .set_anti_shimmer(self.app.settings.display.anti_shimmer);
        let targets = self.eyes.targets();
        let can_reuse = self
            .renderer
            .prepare(targets[0].extent, &eyes, &out.video, &out.quads)?;
        if can_reuse && self.eyes_drawn {
            self.renderer.reuse_eyes();
        } else {
            self.renderer.record_eyes(&targets)?;
            self.eyes_drawn = true;
        }
        self.renderer.end_frame()?;
        self.frames += 1;
        if self.recorder.is_some() {
            let raw = self.eyes.read(&self.renderer, 0)?;
            let rgba = self.resolve_eye(&raw);
            if let Some(rec) = &mut self.recorder {
                rec.stdin.write_all(&rgba)?;
                rec.frames += 1;
            }
        }
        Ok(out.quit)
    }

    /// The library's videos, as their cards open them, by title.
    fn library_requests(&self) -> Vec<crate::playback::OpenRequest> {
        self.app
            .library()
            .search(&fp_library::Query {
                sort: fp_library::Sort::Title,
                ..Default::default()
            })
            .unwrap_or_default()
            .iter()
            .map(crate::playback::OpenRequest::of_record)
            .collect()
    }

    fn frame_pace(&self) -> Duration {
        match &self.recorder {
            Some(_) => Duration::ZERO,
            None => Duration::from_millis(11),
        }
    }

    fn run_frames(&mut self, n: u32) -> Result<(), Error> {
        for _ in 0..n {
            let started = Instant::now();
            self.step()?;
            let pace = self.frame_pace();
            if let Some(left) = pace.checked_sub(started.elapsed()) {
                std::thread::sleep(left);
            }
        }
        Ok(())
    }

    fn resolve_eye(&self, raw: &[u8]) -> Vec<u8> {
        let (rw, rh) = self.render_size();
        supersampled(raw, rw, rh, self.ssaa)
    }

    fn save(&mut self, name: &str, both: bool) -> Result<(), Error> {
        if both && self.centered_eye {
            self.centered_eye = false;
            self.step()?;
            self.centered_eye = true;
        }
        self.renderer.wait_idle();
        let l_raw = self.eyes.read(&self.renderer, 0)?;
        let l = self.resolve_eye(&l_raw);
        let (w, h) = (self.width, self.height);
        let img = if both {
            let r_raw = self.eyes.read(&self.renderer, 1)?;
            let r = self.resolve_eye(&r_raw);
            let mut out = image::RgbaImage::new(w * 2, h);
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    out.put_pixel(x, y, image::Rgba([l[i], l[i + 1], l[i + 2], 255]));
                    out.put_pixel(x + w, y, image::Rgba([r[i], r[i + 1], r[i + 2], 255]));
                }
            }
            out
        } else {
            image::RgbaImage::from_raw(w, h, l).ok_or("bad image size")?
        };
        let path = self.out.join(format!("{name}.png"));
        img.save(&path)?;
        println!("saved {}", path.display());
        Ok(())
    }

    fn stop_recording(&mut self) -> Result<(), Error> {
        if let Some(p) = &self.app.playback {
            p.player.set_manual_clock(false);
        }
        if let Some(mut rec) = self.recorder.take() {
            drop(rec.stdin);
            let status = rec.child.wait()?;
            if !status.success() {
                return Err(format!("ffmpeg exited with {status}").into());
            }
            println!("recorded {} frames to {}", rec.frames, rec.path.display());
        }
        Ok(())
    }

    fn save_panel(&mut self, panel: &str, name: &str) -> Result<(), Error> {
        let id = self
            .app
            .panel_id(panel)
            .ok_or(format!("panel {panel} is not visible"))?;
        let (w, h, mut px) = self.renderer.read_panel(id)?;
        // egui paints premultiplied alpha; PNG wants it straight.
        for p in px.chunks_mut(4) {
            let a = p[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        let img = image::RgbaImage::from_raw(w, h, px).ok_or("bad panel size")?;
        let path = self.out.join(format!("{name}.png"));
        img.save(&path)?;
        println!("saved {}", path.display());
        Ok(())
    }

    fn command(&mut self, line: &str) -> Result<bool, Error> {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| -> Result<f32, Error> {
            Ok(parts
                .get(i)
                .ok_or(format!("missing argument in {line:?}"))?
                .parse::<f32>()?)
        };
        match parts.first().copied() {
            None => {}
            Some("frames") => self.run_frames(num(1)? as u32)?,
            Some("wait") => {
                let until = Instant::now() + Duration::from_secs_f32(num(1)?);
                while Instant::now() < until {
                    if self.step()? {
                        return Ok(true);
                    }
                    std::thread::sleep(Duration::from_millis(11));
                }
            }
            Some("wait-playing") => {
                let timeout = num(1).unwrap_or(20.0);
                let until = Instant::now() + Duration::from_secs_f32(timeout);
                loop {
                    self.step()?;
                    let playing = self
                        .app
                        .playback
                        .as_ref()
                        .is_some_and(|p| p.player.current_frame().is_some());
                    if playing {
                        break;
                    }
                    if Instant::now() > until {
                        return Err(format!(
                            "not playing after {timeout}s: {:?}",
                            self.app.ui.opening.error
                        )
                        .into());
                    }
                    std::thread::sleep(Duration::from_millis(11));
                }
            }
            // Opens a folder of the listing on screen, as pressing it does:
            // `enter NAME` (the name may contain spaces).
            Some("enter") => {
                let name = line.trim().strip_prefix("enter").unwrap_or("").trim();
                let b = self
                    .app
                    .ui
                    .sources
                    .folder_mut()
                    .ok_or("no folder listing on screen")?;
                let location = b
                    .entries
                    .iter()
                    .find(|e| e.name == name)
                    .map(|e| e.location.clone())
                    .ok_or_else(|| format!("no folder {name:?} here"))?;
                let list = b.enter(name, location);
                self.app.apply(list);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("tab") => {
                let screen = screen_named(parts.get(1).copied().unwrap_or("home"))?;
                self.app.ui.press_tab(screen);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("screen") => {
                use crate::ui::SettingsTab;
                let screen = screen_named(parts.get(1).copied().unwrap_or("home"))?;
                let ui = &mut self.app.ui;
                ui.screen = screen;
                ui.details.open = None;
                ui.controller.open = None;
                ui.controller.grip = false;
                ui.km.listening = None;
                // At its top: Sources shows the list, not a source or a
                // form.
                ui.sources.open = None;
                ui.sources.form = None;
                ui.sources.pin_form = None;
                ui.profiles.form = None;
                if let Some(tab) = parts.get(2) {
                    ui.settings_page.tab = match *tab {
                        "general" => SettingsTab::General,
                        "profiles" => SettingsTab::Profiles,
                        "playback" => SettingsTab::Playback,
                        "position" => SettingsTab::VideoPosition,
                        "environment" => SettingsTab::Environment,
                        "picture" => SettingsTab::Picture,
                        "sound" => SettingsTab::Sound,
                        "passthrough" => SettingsTab::Passthrough,
                        "controller" => SettingsTab::FrameController,
                        // The Frame controller tab with the right A button's choices open.
                        "controller-open" => {
                            ui.controller.open = Some(crate::ui::RemapSlot::Button(
                                crate::input::bindings::RIGHT,
                                crate::input::bindings::Button::South,
                            ));
                            SettingsTab::FrameController
                        }
                        // ...with the right Y's grip choices open.
                        "controller-grip" => {
                            ui.controller.grip = true;
                            ui.controller.open = Some(crate::ui::RemapSlot::Grip(
                                crate::input::bindings::RIGHT,
                                crate::input::bindings::Button::North,
                            ));
                            SettingsTab::FrameController
                        }
                        // ...and with the left thumbstick's choices open.
                        "controller-stick" => {
                            ui.controller.open = Some(crate::ui::RemapSlot::Axis(
                                crate::input::bindings::LEFT,
                                crate::input::bindings::Axis::StickX,
                            ));
                            SettingsTab::FrameController
                        }
                        "keyboard" => SettingsTab::InputDevices,
                        "keyboard-listening" => {
                            ui.km.listening = Some(crate::input::km_bindings::KeyAction::PlayPause);
                            SettingsTab::InputDevices
                        }
                        "haptics" => SettingsTab::Haptics,
                        "remote" => SettingsTab::Remote,
                        "updates" => SettingsTab::Updates,
                        "about" => SettingsTab::About,
                        other => return Err(format!("no settings tab {other:?}").into()),
                    };
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("panel") => {
                let name = parts.get(1).copied().unwrap_or("main");
                let file = parts.get(2).copied().unwrap_or(name);
                // A missing panel shouldn't lose the rest of the shots.
                if let Err(e) = self.save_panel(name, file) {
                    log::warn!("{line}: {e}");
                }
            }
            Some("adjust") => {
                self.app.ui.adjust.open = true;
                // `adjust N` opens tab N.
                if let Some(tab) = parts.get(1).and_then(|t| t.parse().ok()) {
                    self.app.ui.adjust.tab = tab;
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // One adjustment of the playing video, by its name in
            // settings.json: `view brightness -0.2`.
            Some("view") => {
                let key = parts.get(1).ok_or("view needs an adjustment")?;
                let value: serde_json::Value = parts
                    .get(2)
                    .and_then(|v| serde_json::from_str(v).ok())
                    .ok_or("view needs a value")?;
                if let Some(p) = &mut self.app.playback {
                    let mut v = serde_json::to_value(p.settings).map_err(|e| e.to_string())?;
                    v[*key] = value;
                    p.settings = serde_json::from_value(v).map_err(|e| e.to_string())?;
                    p.settings_dirty = true;
                }
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            // The playing video's adjustments as a preset, as New preset
            // saves them, under the rest of the line: `save-preset Night`.
            Some("save-preset") => {
                self.app.apply(crate::ui::AdjustAction::SavePreset);
                let name = line.trim().strip_prefix("save-preset").unwrap_or("").trim();
                if let Some(p) = self
                    .app
                    .settings
                    .presets
                    .last_mut()
                    .filter(|_| !name.is_empty())
                {
                    p.name = name.to_string();
                }
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            // The adjust panel's presets listed to rename or delete, as Edit
            // shows them: `edit-presets`.
            Some("edit-presets") => {
                self.app.ui.adjust.presets.editing = true;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("filters") => {
                use crate::ui::SourcePage;
                match self.app.ui.sources.open.as_mut().map(|s| &mut s.page) {
                    Some(SourcePage::Feed(f)) => f.filters_open = true,
                    Some(SourcePage::Catalog(j)) => j.show_filters(true),
                    _ => return Err("no Jellyfin grid or feed is open".into()),
                }
                self.app.repaint_all();
                self.run_frames(6)?;
            }
            Some("tracks") => {
                self.app.ui.tracks.open = true;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A battery this full, charging with "charging", for the clocks.
            Some("battery") => {
                let percent = parts.get(1).and_then(|p| p.parse().ok()).unwrap_or(80);
                self.app.battery.hold(crate::platform::battery::Battery {
                    percent,
                    charging: parts.get(2) == Some(&"charging"),
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The picker on the subtitles' size, height, depth and colour.
            Some("subtitle-style") => {
                self.app.ui.tracks.open = true;
                self.app.ui.tracks.style = true;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("subtitle-preview") => {
                subtitle_preview(&mut self.app, parts.get(1).copied().unwrap_or("results"))?;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Pauses the open video, so a short test clip doesn't end (and
            // hide the player's panels) before the shots that follow.
            Some("pause") => {
                if let Some(p) = &self.app.playback {
                    p.player.pause();
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("resume") => {
                if let Some(p) = &self.app.playback {
                    p.player.play();
                }
                self.app.repaint_all();
            }
            Some("headset") => {
                self.headset_off = match parts.get(1).copied() {
                    Some("off") => true,
                    Some("on") => false,
                    _ => return Err("headset needs off or on".into()),
                };
                self.run_frames(3)?;
            }
            Some("close") => {
                self.app.apply(crate::ui::PlayerAction::Close);
                self.run_frames(3)?;
            }
            // The library's videos as Play all plays them, from the first.
            Some("open-list") => {
                let list = self.library_requests();
                self.app.apply(crate::ui::QueueAction::PlayAll(list, 0));
                self.run_frames(3)?;
            }
            Some("autoplay") => {
                self.app.apply(crate::ui::QueueAction::ToggleAutoplay);
                self.run_frames(3)?;
            }
            Some("loop") => {
                let action: crate::ui::Action = match parts.get(1).copied() {
                    Some("video") => crate::ui::PlayerAction::ToggleLoop.into(),
                    Some("playlist") => crate::ui::QueueAction::ToggleLoop.into(),
                    _ => return Err("loop needs video or playlist".into()),
                };
                self.app.apply(action);
                self.run_frames(3)?;
            }
            Some("environment" | "video-environment") => {
                use fp_core::view::BackgroundEnvironment::*;
                let local = parts[0] == "video-environment";
                let choice = match parts.get(1).copied() {
                    Some("classic") => Classic,
                    Some("luxe") => Luxe,
                    Some("grand") => Grand,
                    Some("den") => Den,
                    Some("park") => Park,
                    Some("dark") => Colour,
                    Some("aurora") => Aurora,
                    Some("global") if local => UseGlobal,
                    _ => {
                        return Err(
                            "expected classic, luxe, grand, den, park, dark, aurora, or global for a video"
                                .into(),
                        );
                    }
                };
                if local {
                    let p = self.app.playback.as_mut().ok_or("no video open")?;
                    p.settings.environment = choice;
                    p.settings_dirty = true;
                } else {
                    self.app.settings.set_environment(choice);
                }
                self.run_frames(3)?;
            }
            Some("format-flat") => {
                let p = self.app.playback.as_ref().ok_or("no video open")?;
                let mut format = p.format;
                format.projection = fp_core::format::Projection::Flat;
                self.app
                    .apply(crate::ui::AdjustAction::SetFormat(Some(format)));
                self.run_frames(3)?;
            }
            Some("hide-controls") => {
                self.app.apply(crate::ui::Action::HideControls);
                self.run_frames(3)?;
            }
            Some("seek") => {
                let at = num(1)? as f64;
                if let Some(p) = &self.app.playback {
                    p.player.seek(at, true);
                }
                self.run_frames(2)?;
            }
            Some("quality") => {
                use crate::playback::Quality;
                let name = parts.get(1).ok_or("quality needs a name")?;
                let quality = match *name {
                    "automatic" => Quality::Automatic,
                    "original" => Quality::Original,
                    // "1080p", or "1080p@20" for the one at 20 Mbit/s.
                    name => {
                        let p = self.app.playback.as_ref().ok_or("no video open")?;
                        let (label, rate) = match name.split_once('@') {
                            Some((label, rate)) => (label, Some(rate)),
                            None => (name, None),
                        };
                        let t = p.targets.iter().find(|t| {
                            t.label == label
                                && rate.is_none_or(|r| {
                                    t.bitrate.is_some_and(|b| r == (b / 1_000_000).to_string())
                                })
                        });
                        Quality::Transcode(t.ok_or(format!("no transcode {name}"))?.id.clone())
                    }
                };
                self.app.apply(crate::ui::TrackAction::Quality(quality));
                self.run_frames(3)?;
            }
            // Passthrough videos are fully unlocked.
            Some("unlocked") => {
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The open video uses its own mask, as an `_alpha` video does.
            Some("mask") => {
                if let Some(p) = &mut self.app.playback {
                    p.format.alpha_packed = true;
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The notice for software decoding falling behind, as a 10-bit
            // VP9 video gets it; with `slow-decode failed` as an HEVC one
            // gets it when the hardware decoder didn't start, and with
            // `slow-decode browser` when Free decoder would make room.
            Some("slow-decode") => {
                let failed = parts.get(1) == Some(&"failed");
                let browser = parts.get(1) == Some(&"browser");
                if let Some(p) = &mut self.app.playback {
                    let v = p.player.info().video_stream().cloned();
                    if let Some(mut v) = v {
                        if failed || browser {
                            v.codec = "hevc".into();
                            v.bit_depth = 8;
                            v.pixel_format = "yuv420p".into();
                        } else {
                            v.codec = "vp9".into();
                            v.bit_depth = 10;
                            v.pixel_format = "yuv420p10le".into();
                        }
                        let error = if failed {
                            Some(fp_media::Error::HardwareMemory("STREAMON".into()))
                        } else {
                            browser.then(|| {
                                fp_media::Error::HardwareBusy("no room".into(), Default::default())
                            })
                        };
                        p.notice = Some(crate::playback::slow_decode_notice(
                            &v,
                            true,
                            error.as_ref(),
                            &fp_media::SessionHolders {
                                nobody_else: failed,
                                browser_blocks: browser,
                                ..Default::default()
                            },
                        ));
                    }
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // `haptics on` / `haptics off`, as Settings › General does.
            Some("haptics") => {
                self.app.settings.haptics_enabled = parts.get(1) != Some(&"off");
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // `remote on` / `remote off`: the phone and browser remote, as
            // Settings › Remote control does.
            Some("remote") => {
                self.app.settings.remote.web_enabled = parts.get(1) != Some(&"off");
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // `subtitles always ar`, as Settings › Sound and subtitles does.
            Some("foveation") => {
                use fp_core::display::Foveation;
                self.app.settings.display.foveation = match parts.get(1).copied() {
                    Some("off") => Foveation::Off,
                    Some("low") => Foveation::Low,
                    Some("high") => Foveation::High,
                    _ => return Err("foveation needs off, low or high".into()),
                };
            }
            Some("film-light") => {
                let lights = &mut self.app.settings.house_lights;
                lights.film = parts.get(1) != Some(&"off");
                match parts.get(1).map(|p| p.parse::<f32>()) {
                    Some(Ok(percent)) => lights.film_strength = percent / 100.0,
                    _ if matches!(parts.get(1), Some(&"on" | &"off")) => {}
                    _ => return Err("film-light needs on, off or a percentage".into()),
                }
                self.run_frames(3)?;
            }
            Some("anti-shimmer") => {
                self.app.settings.display.anti_shimmer = parts.get(1) != Some(&"off");
            }
            Some("keyboard") => {
                let language = parts.get(1).copied().unwrap_or("en");
                let typed = parts.get(2).copied().unwrap_or_default();
                let choices: Vec<_> = parts.iter().skip(3).map(ToString::to_string).collect();
                self.app.settings.keyboard = Some(language.to_string());
                let keyboard = &mut self.app.ui.keyboard;
                keyboard.enter(keyboard.field);
                keyboard.preview = true;
                keyboard.composing = crate::input::ime::Composing {
                    typed: typed.replace('_', " "),
                    more: !choices.is_empty(),
                    choices,
                    ..Default::default()
                };
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("subtitles") => {
                use crate::settings::SubtitleMode;
                self.app.settings.subtitles = match parts.get(1).copied() {
                    Some("off") => SubtitleMode::Off,
                    Some("foreign-parts") => SubtitleMode::ForeignParts,
                    Some("always") => SubtitleMode::Always,
                    _ => SubtitleMode::Automatic,
                };
                if let Some(lang) = parts.get(2) {
                    self.app.settings.subtitle_language = Some(lang.to_string());
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Send diagnostics, with WORDS written in it once gathered;
            // `diagnostics shown WORDS` opens the report too, and saves it
            // as diagnostics.txt.
            Some("diagnostics") => {
                self.app.apply(crate::ui::ReportAction::OpenDiagnostics);
                let shown = parts.get(1) == Some(&"shown");
                let words = parts[if shown { 2 } else { 1 }.min(parts.len())..].join(" ");
                for _ in 0..600 {
                    if self
                        .app
                        .ui
                        .diagnostics
                        .as_ref()
                        .is_none_or(|f| f.gathered.is_some())
                    {
                        break;
                    }
                    self.run_frames(1)?;
                }
                if let Some(f) = &mut self.app.ui.diagnostics {
                    f.words = words;
                    if shown {
                        f.shown = Some((String::new(), String::new()));
                    }
                }
                self.app.repaint_all();
                self.run_frames(3)?;
                if let Some((_, text)) = self
                    .app
                    .ui
                    .diagnostics
                    .as_ref()
                    .and_then(|f| f.shown.as_ref())
                {
                    std::fs::write(self.out.join("diagnostics.txt"), text)?;
                }
            }
            // The diagnostics page as after sending, with reference N.
            Some("diagnostics-sent") => {
                if let Some(f) = &mut self.app.ui.diagnostics {
                    f.sent = true;
                    f.reference = parts.get(1).and_then(|n| n.parse().ok());
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // What's New with every change this build holds, as after an
            // upgrade from FROM (`whats-new 0.20.0`), else from a version
            // not known.
            Some("whats-new") => {
                let current = fp_updater::Version::parse(env!("CARGO_PKG_VERSION"))
                    .map_err(|e| e.to_string())?;
                self.app.ui.whats_new = crate::whats_new::everything(&current).map(|mut w| {
                    w.from = parts.get(1).map(ToString::to_string);
                    w
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The message the open copy shows when another was started.
            Some("already-open") => {
                self.app.another_copy_started();
                self.run_frames(2)?;
            }
            // The page offered after a crash, its report made from this
            // run's log as if it had ended in a crash; `crash-report shown`
            // opens the report.
            Some("crash-report") => {
                let log = std::fs::read_to_string(crate::logger::log_path()).unwrap_or_default();
                self.app.offer_crash_report(&format!(
                    "{log}          [FATAL] crashed with signal 11
"
                ));
                if let Some(c) = &mut self.app.ui.crash {
                    c.shown = parts.get(1) == Some(&"shown");
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Lists the subtitle languages in Settings › Sound and subtitles.
            Some("languages") => {
                self.app.ui.settings_page.subtitle_languages_open = true;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Lists the sound outputs there: the ones the machine has, or
            // made-up ones with `audio-outputs example`.
            Some("audio-outputs") => {
                if parts.get(1) == Some(&"example") {
                    let output = |name: &str, description: &str| AudioOutput {
                        name: name.into(),
                        description: description.into(),
                    };
                    self.app.ui.settings_page.audio_outputs = AudioOutputs::fixed(vec![
                        output("speakers", "Built-in Audio Playback"),
                        output("headphones", "Bluetooth Headphones"),
                        output("usb", "USB Headset"),
                        output("usb.2", "USB Headset"),
                    ]);
                }
                self.app.ui.settings_page.audio_outputs_open = true;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Turns the global chroma key on, or off with `chroma-global off`
            // (Settings > Passthrough).
            Some("chroma-global") => {
                self.app.settings.default_view.chroma_key = parts.get(1) != Some(&"off");
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("bookmark") => {
                self.app.apply(crate::ui::PlayerAction::AddBookmark);
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            // Marks the part that repeats: `loop-part start|end|clear`.
            Some("loop-part") => {
                let mark = match parts.get(1).copied() {
                    Some("start") => crate::ui::PartMark::Start,
                    Some("end") => crate::ui::PartMark::End,
                    _ => crate::ui::PartMark::Clear,
                };
                self.app.apply(crate::ui::PlayerAction::LoopPart(mark));
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            // Turns chroma key on for the open video (the Passthrough tab).
            Some("chroma") => {
                if let Some(p) = &mut self.app.playback {
                    p.settings.chroma_key = true;
                    p.settings.key_own = Some(true);
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // `look YAW PITCH [ROLL]`, degrees; a roll lies you on your side.
            Some("look") => {
                let roll = num(3).unwrap_or(0.0).to_radians();
                self.head = dir_quat(num(1)?, num(2)?) * Quat::from_rotation_z(roll);
            }
            Some(way @ ("hands-free" | "point-with-head")) => {
                let on = match parts.get(1).copied() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err(format!("{way} needs on or off").into()),
                };
                let settings = &mut self.app.settings;
                if way == "hands-free" {
                    settings.hands_free = on;
                } else {
                    settings.keyboard_mouse.point_with_head = on;
                }
                self.run_frames(2)?;
            }
            Some("look-at") => {
                let name = parts.get(1).copied().unwrap_or("main");
                let target = self
                    .app
                    .panel_point(name, num(2)?, num(3)?)
                    .ok_or(format!("panel {name} is not visible"))?;
                let dir = (target - self.head_pos()).normalize();
                self.head = Quat::from_rotation_arc(Vec3::NEG_Z, dir);
            }
            Some("gaze") => {
                self.gaze = match parts.get(1) {
                    Some(&"off") => None,
                    _ => Some(dir_quat(num(1)?, num(2)?)),
                };
            }
            Some("recenter") => {
                self.app.apply(crate::ui::Action::Recenter);
                self.run_frames(2)?;
            }
            Some("aim") => {
                self.hand.aim = Some((self.hand_pos(), dir_quat(num(1)?, num(2)?)));
            }
            Some("point") => {
                let name = parts.get(1).copied().unwrap_or("main");
                let target = self
                    .app
                    .panel_point(name, num(2)?, num(3)?)
                    .ok_or(format!("panel {name} is not visible"))?;
                let dir = (target - self.hand_pos()).normalize();
                self.hand.aim = Some((self.hand_pos(), Quat::from_rotation_arc(Vec3::NEG_Z, dir)));
                self.run_frames(2)?;
            }
            Some("click") => {
                self.hand.trigger = 1.0;
                self.run_frames(2)?;
                self.hand.trigger = 0.0;
                self.run_frames(3)?;
            }
            Some("button") => {
                let b = parts.get(1).copied().unwrap_or("primary");
                // The simulated hand is the right one: A/south plays, B/east
                // goes back ("primary"/"secondary" are the old names).
                let set = |h: &mut Hand, v: bool| match b {
                    "east" | "b" | "secondary" => h.east = v,
                    "north" | "y" => h.north = v,
                    "west" | "x" => h.west = v,
                    "stick" => h.stick_click = v,
                    "menu" => h.menu = v,
                    "shoulder" => h.shoulder = v,
                    _ => h.south = v,
                };
                set(&mut self.hand, true);
                self.run_frames(2)?;
                set(&mut self.hand, false);
                self.run_frames(2)?;
            }
            Some("stick") => {
                self.hand.stick = Vec2::new(num(1)?, num(2)?);
                self.run_frames(num(3).unwrap_or(10.0) as u32)?;
                self.hand.stick = Vec2::ZERO;
                self.run_frames(2)?;
            }
            Some("grip") => self.hand.squeeze = num(1)?,
            Some("key") => {
                let spec = parts.get(1).ok_or("key needs a key spec")?;
                let crate::input::km_bindings::InputBind::Key { code, mods } =
                    crate::input::km_bindings::InputBind::parse_script(spec)
                        .ok_or_else(|| format!("unknown key {spec:?}"))?
                else {
                    return Err(format!("expected a keyboard key, got {spec:?}").into());
                };
                let text = crate::input::evdev::us_qwerty_text(code, mods, false);
                self.app.push_km(crate::input::evdev::KmEvent::Key {
                    code,
                    mods,
                    pressed: true,
                    repeat: false,
                    text,
                });
                self.run_frames(2)?;
                self.app.push_km(crate::input::evdev::KmEvent::Key {
                    code,
                    mods,
                    pressed: false,
                    repeat: false,
                    text: None,
                });
                self.run_frames(2)?;
            }
            Some("mouse-move") => {
                self.app.push_km(crate::input::evdev::KmEvent::MouseMove {
                    dx: num(1)?,
                    dy: num(2)?,
                });
                self.run_frames(2)?;
            }
            Some("mouse-click") => {
                use crate::input::evdev::RawMouseButton;
                use crate::input::km_bindings::{Modifiers, MouseBtn};
                let button = match parts.get(1).copied().unwrap_or("left") {
                    "left" => RawMouseButton::Left,
                    "right" => RawMouseButton::Other(MouseBtn::Right),
                    "middle" => RawMouseButton::Other(MouseBtn::Middle),
                    "back" => RawMouseButton::Other(MouseBtn::Back),
                    "forward" => RawMouseButton::Other(MouseBtn::Forward),
                    other => return Err(format!("no mouse button {other:?}").into()),
                };
                self.app.push_km(crate::input::evdev::KmEvent::MouseButton {
                    button,
                    pressed: true,
                    mods: Modifiers::NONE,
                });
                self.run_frames(2)?;
                self.app.push_km(crate::input::evdev::KmEvent::MouseButton {
                    button,
                    pressed: false,
                    mods: Modifiers::NONE,
                });
                self.run_frames(3)?;
            }
            Some("wheel") => {
                let dy = num(1)?;
                let dx = num(2).unwrap_or(0.0);
                self.app
                    .push_km(crate::input::evdev::KmEvent::MouseWheel { dx, dy });
                self.run_frames(2)?;
            }
            Some("km-devices") => {
                let rest = line.trim().strip_prefix("km-devices").unwrap_or("").trim();
                self.app.ui.km.status.connected = rest
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                // Named devices stand for a keyboard with letter keys.
                let status = &mut self.app.ui.km.status;
                status.keyboard = !status.connected.is_empty();
                status.keys = status.keyboard;
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            Some("controllers") => {
                self.controllers = match parts.get(1) {
                    Some(&"frame") => Controllers::Frame,
                    Some(&"touch") => Controllers::Touch,
                    Some(&"index") => Controllers::Index,
                    Some(&"vive") => Controllers::Vive,
                    _ => return Err("controllers needs frame, touch, index or vive".into()),
                };
                self.run_frames(2)?;
            }
            Some("gamepad") => {
                use crate::input::gamepad::PadNames;
                self.app.ui.km.status.gamepad = match parts.get(1) {
                    Some(&"xbox") => Some(PadNames::Xbox),
                    Some(&"playstation") => Some(PadNames::PlayStation),
                    Some(&"off") => None,
                    _ => return Err("gamepad needs xbox, playstation or off".into()),
                };
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            Some("pad") => {
                use crate::input::km_bindings::InputBind;
                let name = parts.get(1).ok_or("pad needs a button")?;
                let Some(InputBind::Pad { button }) =
                    InputBind::parse_script(&format!("pad:{name}"))
                else {
                    return Err(format!("no gamepad button {name:?}").into());
                };
                for (push, held, frames) in
                    [(1.0, false, num(2).unwrap_or(2.0) as u32), (0.0, true, 3)]
                {
                    let change = crate::input::gamepad::PadChange { button, push, held };
                    self.app.push_km(crate::input::evdev::KmEvent::Pad(change));
                    self.run_frames(frames)?;
                }
            }
            Some("trigger") => self.hand.trigger = num(1)?,
            Some("status") => println!("status: {}", self.app.status_line()),
            // The open video's decoding counters, without its name.
            Some("stats") => {
                if let Some(p) = &self.app.playback {
                    let st = p.player.stats();
                    println!(
                        "stats: {} hardware={} shown={} dropped={} stalls={} ahead={:.1}/{:.1}",
                        st.video_decoder,
                        st.hardware,
                        st.frames_shown,
                        st.frames_dropped,
                        st.stalls,
                        st.read_ahead.0,
                        st.read_ahead.1
                    );
                }
            }
            // The GPU's time per frame since the last `gpu`, and the eye
            // pictures drawn and shown again: `gpu`.
            Some("gpu") => {
                if let Some(line) = self.gpu_ms.take_line() {
                    println!("{line}");
                }
                println!("eye pictures {}", self.renderer.take_eye_frames());
            }
            Some("squeeze") => {
                self.hand.squeeze = 1.0;
                self.run_frames(2)?;
                self.hand.squeeze = 0.0;
                self.run_frames(2)?;
            }
            Some("open") => {
                // The rest of the line, so paths may contain spaces.
                let arg = line.trim().strip_prefix("open").unwrap_or("").trim();
                if arg.is_empty() {
                    return Err("open needs a location".into());
                }
                let loc = crate::cli::location(arg);
                self.app.open(crate::playback::OpenRequest {
                    location: loc,
                    ..Default::default()
                });
            }
            // Opens a video of a source as its card does, the source picking
            // the stream: `open-in SOURCE LOCATION` (a feed scene's address).
            Some("open-in") => {
                let source = parts.get(1).ok_or("open-in needs a source")?.to_string();
                let location = parts.get(2).ok_or("open-in needs a location")?.to_string();
                let name = location.rsplit('/').next().unwrap_or_default().to_string();
                let entry = fp_core::source::Entry::new(
                    name,
                    location.clone(),
                    fp_core::source::EntryKind::Video,
                );
                self.app.open(crate::playback::OpenRequest {
                    location,
                    source_id: Some(source),
                    entry: Some(entry),
                    ..Default::default()
                });
            }
            // Browses a folder of a source, as the Sources screen does:
            // `browse SOURCE [LOCATION]` (the location may contain spaces).
            Some("browse") => {
                let source = parts.get(1).ok_or("browse needs a source")?.to_string();
                let rest = line.trim().strip_prefix("browse").unwrap_or("").trim();
                let location = rest.strip_prefix(source.as_str()).unwrap_or("").trim();
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.details.open = None;
                self.app
                    .browse(source, (!location.is_empty()).then(|| location.to_string()));
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Downloads a video, as its Download button does:
            // `download SOURCE LOCATION` (the location without spaces).
            Some("download") => {
                let source = parts.get(1).ok_or("download needs a source")?.to_string();
                let location = parts.get(2).ok_or("download needs a location")?.to_string();
                let name = fp_sources::urlutil::last_segment(&location);
                self.app.apply(crate::ui::DownloadAction::Start {
                    req: Box::new(crate::playback::OpenRequest {
                        entry: Some(fp_core::source::Entry::new(
                            name.clone(),
                            location.clone(),
                            fp_core::source::EntryKind::Video,
                        )),
                        location,
                        source_id: Some(source),
                        ..Default::default()
                    }),
                    title: name,
                });
                self.run_frames(3)?;
            }
            // Downloads the first video found in a source, looking into its
            // first folders in turn: `download-first SOURCE [LOCATION]`.
            Some("download-first") => {
                let source = parts
                    .get(1)
                    .ok_or("download-first needs a source")?
                    .to_string();
                let (_, opener) = self.app.downloads();
                let src = opener.source(&source).ok_or("no such source")?;
                let mut at = parts.get(2).map(|l| (*l).to_string());
                let mut found = None;
                for _ in 0..6 {
                    let entries = src.list(at.as_deref())?;
                    if let Some(video) = entries
                        .iter()
                        .find(|e| e.kind == fp_core::source::EntryKind::Video)
                    {
                        found = Some(video.clone());
                        break;
                    }
                    match entries
                        .iter()
                        .find(|e| e.kind == fp_core::source::EntryKind::Directory)
                    {
                        Some(folder) => at = Some(folder.location.clone()),
                        None => break,
                    }
                }
                let video = found.ok_or("no video found")?;
                println!("downloading {} ({:?} bytes)", video.name, video.size);
                self.app.apply(crate::ui::DownloadAction::Start {
                    req: Box::new(crate::playback::OpenRequest {
                        location: video.location.clone(),
                        source_id: Some(source),
                        title: Some(video.name.clone()),
                        entry: Some(video.clone()),
                        ..Default::default()
                    }),
                    title: video.name,
                });
                self.run_frames(3)?;
            }
            // Waits up to SECS for the downloads to finish, saying how they
            // go every few seconds: `wait-downloads SECS`.
            Some("wait-downloads") => {
                let until = Instant::now() + Duration::from_secs_f32(num(1)?);
                let mut said = Instant::now();
                // A download is noted once its server answers.
                let started = Instant::now();
                while Instant::now() < until {
                    if self.step()? {
                        return Ok(true);
                    }
                    let (downloads, _) = self.app.downloads();
                    let progress = downloads.progress();
                    let waiting = self
                        .app
                        .library()
                        .all_downloads()?
                        .iter()
                        .any(|(_, d)| d.state == fp_library::DownloadState::Waiting);
                    if said.elapsed() >= Duration::from_secs(5) {
                        said = Instant::now();
                        if let Some(p) = progress {
                            println!(
                                "download {}: {} of {:?} bytes, {:.1} MB/s",
                                p.media_id,
                                p.received,
                                p.size,
                                p.speed / 1e6
                            );
                        }
                    }
                    if !waiting && started.elapsed() > Duration::from_secs(3) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(11));
                }
                for (location, d) in self.app.library().all_downloads()? {
                    println!(
                        "{location}: {:?}, {} of {:?} bytes, {} subtitles, {} scripts {}",
                        d.state,
                        d.received,
                        d.size,
                        d.subtitles.len(),
                        d.scripts.len(),
                        d.error.unwrap_or_default()
                    );
                }
            }
            // A source's downloads, as pressing it in Downloads shows them:
            // `downloads-of SOURCE`.
            Some("downloads-of") => {
                let source = parts
                    .get(1)
                    .ok_or("downloads-of needs a source")?
                    .to_string();
                self.app.open_downloads_of(source);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A folder row's ⋯ sheet for a video: `folder-sheet SOURCE
            // LOCATION` (the location without spaces).
            Some("folder-sheet") => {
                let source = parts
                    .get(1)
                    .ok_or("folder-sheet needs a source")?
                    .to_string();
                let location = parts
                    .get(2)
                    .ok_or("folder-sheet needs a location")?
                    .to_string();
                let name = fp_sources::urlutil::last_segment(&location);
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.playlists.picking = Some(crate::ui::Picking {
                    reqs: vec![crate::playback::OpenRequest {
                        location,
                        source_id: Some(source),
                        ..Default::default()
                    }],
                    title: name,
                    from_row: true,
                    play: None,
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The order of the folder being browsed: `browse-sort newest`.
            Some("browse-sort") => {
                let name = parts.get(1).ok_or("browse-sort needs an order")?;
                let sort: fp_sources::EntrySort = serde_json::from_str(&format!("\"{name}\""))
                    .map_err(|_| format!("no browse order {name:?}"))?;
                self.app.settings.browse_sort = sort;
                if let Some(b) = self.app.ui.sources.folder_mut() {
                    fp_sources::sort_entries_by(&mut b.entries, sort);
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Opens a source in its own browser, as Home's row does:
            // `open-source SOURCE` (`on-device` for the headset itself).
            Some("open-source") => {
                let source = parts
                    .get(1)
                    .ok_or("open-source needs a source")?
                    .to_string();
                self.app.apply(crate::ui::SourceAction::Open(source));
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Searches the catalog open, as typing in its header does.
            Some("catalog-search" | "jellyfin-search") => {
                let text = line.trim().split_once(' ').map_or("", |(_, text)| text);
                use crate::ui::catalog::Body;
                if let Some(crate::ui::SourceView {
                    page: crate::ui::SourcePage::Catalog(j),
                    ..
                }) = self.app.ui.sources.open.as_mut()
                    && let Some(p) = j.pages.last_mut()
                    && let Body::Home { search, typed, .. } | Body::Search { search, typed, .. } =
                        &mut p.body
                {
                    *search = text.trim().to_string();
                    // Typed long enough ago for the search to go now.
                    *typed = Instant::now().checked_sub(Duration::from_secs(1));
                } else {
                    return Err("catalog-search needs a catalog page open".into());
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The form adding a source of a kind: `add-source library`.
            Some("add-source") => {
                let kind = parts.get(1).ok_or("add-source needs a kind")?;
                let kind: fp_sources::SourceKind =
                    serde_json::from_value(serde_json::Value::String(kind.to_string()))
                        .map_err(|e| format!("no source kind {kind:?}: {e}"))?;
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.sources.open = None;
                self.app.ui.sources.form = Some(crate::ui::SourceForm {
                    kind,
                    ..Default::default()
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Code-linking screens from the loopback mock, without a live
            // Plex account or production polling: `plex-link-preview URL waiting`.
            Some("plex-link-preview") => {
                use crate::ui::plex::LinkState;
                use fp_sources::plex::auth::{PlexAuthClient, PlexCredentials};
                let endpoint = parts
                    .get(1)
                    .ok_or("plex-link-preview needs a loopback API")?;
                let state = parts.get(2).copied().unwrap_or("waiting");
                let api = PlexAuthClient::with_test_endpoint(endpoint)?;
                let mut pin = api.initiate("ui-preview")?;
                if state == "expired" {
                    pin.expires_at = 0;
                }
                let state = match state {
                    "waiting" | "expired" => LinkState::Waiting {
                        pin,
                        polled: Instant::now(),
                        polling: true,
                    },
                    "servers" => {
                        let credentials =
                            PlexCredentials::manual("preview-token".into(), "ui-preview".into());
                        let servers = api.resources(&credentials)?;
                        LinkState::Servers {
                            credentials,
                            servers,
                        }
                    }
                    _ => return Err("plex-link-preview needs waiting, expired or servers".into()),
                };
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.sources.open = None;
                self.app.ui.sources.form = Some(crate::ui::SourceForm {
                    kind: fp_sources::SourceKind::Plex,
                    plex: crate::ui::plex::Connect {
                        state,
                        ..Default::default()
                    },
                    ..Default::default()
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The library's videos made a playlist, as Add to playlist does:
            // `playlist NAME`.
            Some("playlist") => {
                let name = parts.get(1).ok_or("playlist needs a name")?.to_string();
                let reqs = self.library_requests();
                self.app.apply(crate::ui::PlaylistAction::AddVideos {
                    playlist: None,
                    name,
                    reqs,
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The first playlist's page: `open-playlist`.
            Some("open-playlist") => {
                let first = self.app.library().playlists()?.into_iter().next();
                self.app.ui.screen = crate::ui::Screen::Playlists;
                self.app.ui.playlists.open = first.map(|p| p.id);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The library's videos queued with Add to queue: `queue-all`.
            Some("queue-all") => {
                for req in self.library_requests() {
                    self.app
                        .apply(crate::ui::QueueAction::Add { req, next: false });
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("shuffle") => {
                self.app.apply(crate::ui::QueueAction::Shuffle);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The first video's details, as its title opens them: `details`.
            Some("details") => {
                let first = self.app.library().search(&fp_library::Query {
                    sort: fp_library::Sort::Title,
                    limit: Some(1),
                    ..Default::default()
                })?;
                let on = self.app.ui.screen;
                self.app.ui.details.open = first.first().map(|r| (on, r.id));
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Up next, as the control bar's button shows it: `up-next`.
            Some("up-next") => {
                self.app.apply(crate::ui::QueueAction::Show);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The picker for the library's first video: `pick`.
            Some("pick") => {
                let reqs: Vec<_> = self.library_requests().into_iter().take(1).collect();
                let title = reqs
                    .first()
                    .map(crate::playback::OpenRequest::shown_title)
                    .unwrap_or_default();
                self.app.ui.playlists.picking = Some(crate::ui::Picking {
                    reqs,
                    title,
                    from_row: false,
                    play: None,
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The form editing a source, as its pencil opens: `edit-source ID`.
            Some("edit-source") => {
                let id = parts.get(1).ok_or("edit-source needs a source")?;
                let form = self
                    .app
                    .source_config(id)
                    .map(crate::ui::edit_form)
                    .ok_or_else(|| format!("no source {id:?}"))?;
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.sources.form = Some(form);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The Folders tab of the library open, as its chip opens it:
            // `library-folders`.
            Some("library-folders") => {
                if let Some(crate::ui::SourceView {
                    source,
                    page: crate::ui::SourcePage::Library(l),
                    ..
                }) = self.app.ui.sources.open.as_mut()
                {
                    l.folders = true;
                    l.folder = Some(crate::ui::Browse {
                        source: source.clone(),
                        loading: true,
                        ..Default::default()
                    });
                    let source = source.clone();
                    self.app.browse(source, None);
                }
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Gives a source a PIN, which locks it: `lock SOURCE PIN`.
            Some("lock") => {
                let source = parts.get(1).ok_or("lock needs a source")?.to_string();
                let pin = parts.get(2).ok_or("lock needs a PIN")?.to_string();
                self.app.apply(crate::ui::SourceAction::SetPin {
                    source,
                    pin: Some(pin),
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Removes a source, as its form's Remove does: `remove-source SOURCE`.
            Some("remove-source") => {
                let source = parts
                    .get(1)
                    .ok_or("remove-source needs a source")?
                    .to_string();
                self.app.apply(crate::ui::SourceAction::Remove(source));
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // `unlock SOURCE PIN`, as the PIN form does.
            Some("unlock") => {
                let source = parts.get(1).ok_or("unlock needs a source")?.to_string();
                let pin = parts.get(2).ok_or("unlock needs a PIN")?.to_string();
                self.app
                    .apply(crate::ui::SourceAction::Unlock { source, pin });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A new device asks to cast: `cast-ask TITLE...`.
            Some("cast-ask") => {
                self.app.ui.bar.cast_ask = Some(crate::ui::player::CastAsk {
                    media: fp_remote::CastMedia {
                        id: 0,
                        uri: String::new(),
                        metadata: String::new(),
                    },
                    title: parts[1..].join(" "),
                    address: "192.168.1.20".into(),
                    since: Instant::now(),
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // The PIN form of a source: `pin-form SOURCE [set] [wrong]
            // [downloads]` (asked for from Downloads).
            Some("pin-form") => {
                let source = parts.get(1).ok_or("pin-form needs a source")?.to_string();
                let name = self.app.source_name(&source);
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.sources.pin_form = Some(crate::ui::PinForm {
                    source,
                    name,
                    set: parts.contains(&"set"),
                    wrong: parts.contains(&"wrong"),
                    downloads: parts.contains(&"downloads"),
                    ..Default::default()
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Profiles on disk, the first named, a `*` after a name giving
            // it a PIN and `:PICTURE` one of the pictures: `profiles Sam
            // Bea:cat* Kai`.
            Some("profiles") => {
                let pin = crate::pin::hash(&format!("{:04}", std::process::id() % 10_000));
                for (i, name) in parts[1..].iter().enumerate() {
                    let (name, locked) =
                        name.strip_suffix('*').map_or((*name, false), |n| (n, true));
                    let (name, icon) = name
                        .split_once(':')
                        .map_or((name, None), |(n, i)| (n, Some(i)));
                    let mut p = if i == 0 {
                        crate::profiles::list().remove(0)
                    } else {
                        crate::profiles::create(name, i as u8)?
                    };
                    p.name = name.to_string();
                    p.pin = locked.then(|| pin.clone());
                    p.set_icon(icon);
                    p.save()?;
                }
                self.app.ui.profiles.all = crate::profiles::list();
                self.app.ui.profiles.open = crate::profiles::current();
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A picture of its own for profile INDEX, as a server's account
            // picture would be: `profile-picture INDEX FILE`.
            Some("profile-picture") => {
                let i = num(1).unwrap_or(0.0) as usize;
                let file = parts.get(2).ok_or("profile-picture needs a file")?;
                let mut p = crate::profiles::list()
                    .get(i)
                    .cloned()
                    .ok_or("profile-picture: no such profile")?;
                if !p.set_picture(&std::fs::read(file)?, "preview")? {
                    return Err(format!("{file} isn't a picture").into());
                }
                p.save()?;
                self.app.ui.profiles.all = crate::profiles::list();
                self.app.ui.profiles.open = crate::profiles::current();
                self.app.repaint_all();
                self.run_frames(6)?;
            }
            // Account pictures to choose from, as the open profile's servers
            // would send them: `account-pictures NAME=FILE...`.
            Some("account-pictures") => {
                let folder = fp_core::dirs::own_cache_dir().join("account-pictures");
                let mut pictures = Vec::new();
                for arg in &parts[1..] {
                    let (name, file) = arg
                        .split_once('=')
                        .ok_or("account-pictures needs NAME=FILE")?;
                    let dir = folder.join(name);
                    let written = crate::profiles::write_picture(&dir, &std::fs::read(file)?)?
                        .ok_or_else(|| format!("{file} isn't a picture"))?;
                    pictures.push(crate::ui::profiles::AccountPicture {
                        source: name.to_lowercase(),
                        name: name.to_string(),
                        path: dir.join(written),
                    });
                }
                self.app.ui.profiles.account_pictures = pictures;
                self.app.repaint_all();
                self.run_frames(6)?;
            }
            // "Who's watching?": `who [pin INDEX] [wrong]`.
            Some("who") => {
                self.app.ui.profiles.all = crate::profiles::list();
                self.app.ui.profiles.who = Some(crate::ui::profiles::Who {
                    pin_for: (parts.get(1) == Some(&"pin")).then(|| num(2).unwrap_or(1.0) as usize),
                    // A wrong PIN is cleared.
                    pin: if parts.contains(&"pin") && !parts.contains(&"wrong") {
                        "12".into()
                    } else {
                        String::new()
                    },
                    wrong: parts.contains(&"wrong"),
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Adds a profile as Settings › Profiles does, starting with the
            // sources named: `add-profile NAME [SOURCE...]`, naming the first
            // `Sam` if it has no name.
            Some("add-profile") => {
                let name = parts.get(1).ok_or("add-profile needs a name")?;
                self.app.apply(crate::ui::ProfileAction::Save(Box::new(
                    crate::ui::profiles::ProfileForm {
                        name: name.to_string(),
                        first_name: "Sam".into(),
                        colour: 1,
                        unlocked: true,
                        copy: parts[2..].iter().map(ToString::to_string).collect(),
                        ..Default::default()
                    },
                )));
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A switch as the main loop makes it: `open-profile INDEX`, or
            // `open-profile who` for "Who's watching?".
            Some("open-profile") => {
                let change = match parts.get(1).copied() {
                    Some("who") => crate::app::ProfileChange::Who,
                    _ => {
                        let i = num(1).unwrap_or(0.0) as usize;
                        let p = crate::profiles::list()
                            .get(i)
                            .cloned()
                            .ok_or("open-profile: no such profile")?;
                        crate::app::ProfileChange::Open(Box::new(p))
                    }
                };
                let stand_in = App::who_is_watching(
                    crate::settings::Settings::load(&crate::settings::Settings::headset_path()),
                    None,
                )?;
                let old = std::mem::replace(&mut self.app, stand_in);
                let next = crate::app::next_app(old, &mut self.renderer, change)?;
                std::mem::replace(&mut self.app, next).shutdown();
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("who-off") => {
                self.app.ui.profiles.who = None;
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // Settings › Profiles' form: `profile-form add [SOURCE...]` (the
            // sources ticked), `profile-form edit INDEX`, `profile-form
            // locked INDEX` or `profile-form deleting INDEX` (its PIN asked
            // for first).
            Some("profile-form") => {
                let index = num(2).unwrap_or(1.0) as usize;
                let form = match parts.get(1).copied().unwrap_or("add") {
                    "add" => crate::ui::profiles::ProfileForm {
                        colour: 2,
                        unlocked: true,
                        copy: parts[2..].iter().map(ToString::to_string).collect(),
                        ..Default::default()
                    },
                    kind => {
                        let p = self
                            .app
                            .ui
                            .profiles
                            .all
                            .get(index)
                            .cloned()
                            .unwrap_or_default();
                        crate::ui::profiles::ProfileForm {
                            editing: Some(p.id.clone()),
                            name: p.name.clone(),
                            colour: p.colour,
                            unlocked: kind == "edit",
                            deleting: kind == "deleting",
                            ..Default::default()
                        }
                    }
                };
                self.app.ui.screen = crate::ui::Screen::Settings;
                self.app.ui.settings_page.tab = crate::ui::SettingsTab::Profiles;
                self.app.ui.profiles.form = Some(form);
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            // A linked Plex account with a Plex Home, without plex.tv:
            // `plex-home [pin]` (a member with a PIN picked).
            Some("plex-home") => {
                use crate::ui::plex::{LinkState, PlexHome};
                use fp_sources::plex::auth::{PlexCredentials, PlexHomeUser, PlexResource};
                let account = PlexCredentials::manual(String::new(), "ui-preview".into());
                let member = |id: &str, name: &str, own, protected| PlexHomeUser {
                    id: id.into(),
                    name: name.into(),
                    own,
                    protected,
                };
                let users = vec![
                    member("1", "Sam", true, true),
                    member("2", "Bea", false, true),
                    member("3", "Kai", false, false),
                ];
                let mut home = PlexHome::new(account.clone(), users);
                if parts.contains(&"pin")
                    && let Some(h) = home.as_mut()
                {
                    h.asking = Some((1, "12".into()));
                }
                let server = |name: &str, owned| PlexResource {
                    name: name.into(),
                    machine_identifier: name.into(),
                    access_token: None,
                    connections: Vec::new(),
                    owned,
                    provides: "server".into(),
                };
                self.app.ui.screen = crate::ui::Screen::Sources;
                self.app.ui.sources.open = None;
                self.app.ui.sources.form = Some(crate::ui::SourceForm {
                    kind: fp_sources::SourceKind::Plex,
                    plex: crate::ui::plex::Connect {
                        state: LinkState::Servers {
                            credentials: account,
                            servers: vec![server("Living room", true), server("Grandma's", false)],
                        },
                        home,
                        ..Default::default()
                    },
                    ..Default::default()
                });
                self.app.repaint_all();
                self.run_frames(3)?;
            }
            Some("shot") => self.save(parts.get(1).copied().unwrap_or("shot"), false)?,
            Some("sbs") => self.save(parts.get(1).copied().unwrap_or("sbs"), true)?,
            Some("camera") => {
                self.stop_recording()?;
                let w = (num(1)? as u32).max(64);
                let h = (num(2)? as u32).max(64);
                let hfov = num(3).unwrap_or(self.hfov_deg).clamp(20.0, 140.0);
                let shift_y = num(4).unwrap_or(0.0).clamp(-0.5, 0.5);
                let ssaa = (num(5).unwrap_or(1.0) as u32).clamp(1, 4);
                self.width = w;
                self.height = h;
                self.hfov_deg = hfov;
                self.shift_y = shift_y;
                self.ssaa = ssaa;
                self.centered_eye = true;
                let (rw, rh) = self.render_size();
                let cur = self.eyes.targets()[0].extent;
                if cur.width != rw || cur.height != rh {
                    let new_eyes = OffscreenEyes::new(&self.renderer, rw, rh)?;
                    let mut old_eyes = std::mem::replace(&mut self.eyes, new_eyes);
                    old_eyes.destroy(&self.renderer);
                }
                // The renderer takes eyes that didn't move for the same
                // picture, whatever the lens.
                self.eyes_drawn = false;
                self.run_frames(2)?;
            }
            Some("wait-cinema") => {
                let timeout = num(1).unwrap_or(30.0);
                let until = Instant::now() + Duration::from_secs_f32(timeout);
                loop {
                    self.step()?;
                    let ready = self
                        .app
                        .playback
                        .as_ref()
                        .and_then(|p| p.cinema_room(&self.app.settings, true))
                        .is_some_and(|room| self.renderer.load_cinema(room));
                    if ready {
                        break;
                    }
                    if Instant::now() > until {
                        return Err(format!("cinema not loaded after {timeout}s").into());
                    }
                    std::thread::sleep(Duration::from_millis(11));
                }
                self.run_frames(8)?;
            }
            Some("head-offset") => {
                self.head_offset = Vec3::new(num(1)?, num(2)?, num(3)?);
                if self.hand.active {
                    let rot = self.hand.aim.map_or(Quat::IDENTITY, |(_, r)| r);
                    self.hand.aim = Some((self.hand_pos(), rot));
                }
                self.run_frames(2)?;
            }
            Some("lights") => {
                if parts.get(1) == Some(&"auto") {
                    self.lights = None;
                } else {
                    self.lights = Some(num(1)?.clamp(0.0, 1.0));
                }
                self.run_frames(2)?;
            }
            Some("pointer-hide") => {
                self.hand.active = false;
                self.hand.aim = None;
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            Some("pointer-show") => {
                self.hand.active = true;
                self.hand.aim = Some((self.hand_pos(), Quat::IDENTITY));
                self.app.repaint_all();
                self.run_frames(2)?;
            }
            Some("sweep") => {
                let (y0, p0, y1, p1) = (num(1)?, num(2)?, num(3)?, num(4)?);
                let frames = (num(5)? as u32).max(1);
                let lights_fade = match (num(6).ok(), num(7).ok()) {
                    (Some(l0), Some(l1)) => Some((l0.clamp(0.0, 1.0), l1.clamp(0.0, 1.0))),
                    _ => None,
                };
                for i in 0..frames {
                    let t = ease_in_out((i + 1) as f32 / frames as f32);
                    self.head = dir_quat(y0 + (y1 - y0) * t, p0 + (p1 - p0) * t);
                    if let Some((l0, l1)) = lights_fade {
                        self.lights = Some(l0 + (l1 - l0) * t);
                    }
                    self.run_frames(1)?;
                }
            }
            Some("glide") => {
                let name = parts.get(1).copied().unwrap_or("main");
                let (x0, y0, x1, y1) = (num(2)?, num(3)?, num(4)?, num(5)?);
                let frames = (num(6)? as u32).max(1);
                self.hand.active = true;
                for i in 0..frames {
                    let t = ease_in_out((i + 1) as f32 / frames as f32);
                    let target = self
                        .app
                        .panel_point(name, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t)
                        .ok_or(format!("panel {name} is not visible"))?;
                    let dir = (target - self.hand_pos()).normalize();
                    self.hand.aim =
                        Some((self.hand_pos(), Quat::from_rotation_arc(Vec3::NEG_Z, dir)));
                    self.run_frames(1)?;
                }
            }
            Some("fade-lights") => {
                let (l0, l1) = (num(1)?.clamp(0.0, 1.0), num(2)?.clamp(0.0, 1.0));
                let frames = (num(3)? as u32).max(1);
                for i in 0..frames {
                    let t = ease_in_out((i + 1) as f32 / frames as f32);
                    self.lights = Some(l0 + (l1 - l0) * t);
                    self.run_frames(1)?;
                }
            }
            Some("record-start") => {
                self.stop_recording()?;
                let file = parts.get(1).ok_or("record-start needs a file name")?;
                let fps = num(2).unwrap_or(60.0).clamp(1.0, 120.0);
                let path = self.out.join(file);
                let bin = std::env::var("FFMPEG").unwrap_or_else(|_| "ffmpeg".into());
                let out_arg = ffmpeg_output_arg(&bin, &path);
                let size_arg = format!("{}x{}", self.width, self.height);
                let fps_arg = format!("{fps}");
                let mut cmd = Command::new(&bin);
                cmd.args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgba",
                    "-s",
                    &size_arg,
                    "-r",
                    &fps_arg,
                    "-i",
                    "-",
                ]);
                if file.ends_with(".webm") {
                    cmd.args([
                        "-c:v",
                        "libvpx-vp9",
                        "-b:v",
                        "0",
                        "-crf",
                        "20",
                        "-pix_fmt",
                        "yuv420p",
                    ]);
                } else {
                    cmd.args([
                        "-c:v",
                        "libx264",
                        "-preset",
                        "slow",
                        "-crf",
                        "17",
                        "-pix_fmt",
                        "yuv420p",
                        "-movflags",
                        "+faststart",
                    ]);
                }
                cmd.arg(&out_arg)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit());
                let mut child = cmd.spawn().map_err(|e| format!("spawning {bin:?}: {e}"))?;
                let stdin = child.stdin.take().ok_or("no ffmpeg stdin")?;
                if let Some(p) = &self.app.playback {
                    p.player.set_manual_clock(true);
                }
                self.recorder = Some(Recorder {
                    child,
                    stdin,
                    fps,
                    frames: 0,
                    path,
                });
            }
            Some("record-stop") => self.stop_recording()?,
            Some(c) => return Err(format!("unknown script command {c:?}").into()),
        }
        Ok(false)
    }
}

// Fixture rows exercise the same panel as a real search without an API key.
fn subtitle_preview(app: &mut App, state: &str) -> Result<(), Error> {
    use crate::ui::subtitle_search::Search;
    use fp_sources::opensubtitles::{
        Error as SubtitleError, Language, MatchKind, Subtitle, SubtitleFile,
    };
    if app.playback.is_none() {
        return Err("subtitle-preview needs a playing video".into());
    }
    let mut search = Search::new("The Last Crossing".into(), "en".into());
    search.submitted = Some(search.query.clone());
    search.languages = [
        ("en", "English"),
        ("pt-br", "Brazilian Portuguese"),
        ("pt-pt", "Portuguese"),
    ]
    .into_iter()
    .map(|(code, name)| Language {
        code: code.into(),
        name: name.into(),
    })
    .collect();
    app.ui.subtitle_account.available = true;
    app.ui.subtitle_account.quota = Default::default();
    match state {
        "results" | "allowance" => {
            let file = |id, name: &str, part| SubtitleFile {
                id,
                name: name.into(),
                part,
            };
            search.set_results(vec![
                Subtitle {
                    language: "en".into(),
                    release: "The Last Crossing 2024 1080p BluRay".into(),
                    fps: Some(23.976),
                    sdh: true,
                    forced: false,
                    machine_translated: false,
                    ai_translated: false,
                    match_kind: MatchKind::File,
                    files: vec![
                        file(
                            1,
                            "The.Last.Crossing.2024.1080p.BluRay.H264.Example.CD1.srt",
                            Some(1),
                        ),
                        file(
                            2,
                            "The.Last.Crossing.2024.1080p.BluRay.H264.Example.CD2.srt",
                            Some(2),
                        ),
                    ],
                },
                Subtitle {
                    language: "en".into(),
                    release: "The Last Crossing 2024 WEB-DL".into(),
                    fps: Some(25.0),
                    sdh: false,
                    forced: false,
                    machine_translated: false,
                    ai_translated: false,
                    match_kind: MatchKind::Identity,
                    files: vec![file(3, "The.Last.Crossing.2024.WEB-DL.srt", None)],
                },
            ]);
            search.selected = Some(1);
            if state == "allowance" {
                search.error = Some(SubtitleError::AllowanceExhausted);
                app.ui.subtitle_account.quota.remaining = Some(0);
                let reset = fp_core::time::unix_now() + 5 * 3600 + 20 * 60;
                let (year, month, day) = fp_sources::timeutil::civil_from_days(reset / 86_400);
                let secs = reset % 86_400;
                app.ui.subtitle_account.quota.reset_time_utc = Some(format!(
                    "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
                    secs / 3600,
                    secs / 60 % 60,
                    secs % 60
                ));
            }
        }
        "empty" => search.query.year = Some(2024),
        "unavailable" => search.error = Some(SubtitleError::Unavailable),
        "account" => search.account_open = true,
        _ => return Err(format!("unknown subtitle preview state {state:?}").into()),
    }
    app.ui.tracks.open = true;
    app.ui.subtitle_search = Some(search);
    Ok(())
}

pub fn run(args: &Args, out: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(out)?;
    let gpu = Arc::new(Gpu::headless()?);
    let renderer = Renderer::new(gpu.clone(), ash::vk::Format::R8G8B8A8_SRGB)?;
    crate::headset::allow_hardware(&renderer);
    let size = args.size.unwrap_or(1024);
    let eyes = OffscreenEyes::new(&renderer, size, size)?;
    let mut app = crate::app::make_app(
        crate::settings::Settings::load(&crate::settings::Settings::path()),
        fp_library::Library::open_default(),
        None,
    )?;
    // The rows a Steam Frame shows, so screenshots cover long values.
    app.set_about(vec![
        ("Mode".into(), "Preview (no headset)".into()),
        (
            "GPU".into(),
            format!("{} ({})", gpu.device_name, gpu.driver),
        ),
        (
            "Controllers".into(),
            "Steam Frame, Touch, Index, Vive, Simple controller, Hand tracking".into(),
        ),
    ]);
    if let Some(o) = &args.open {
        app.open(crate::playback::OpenRequest {
            location: crate::cli::location(o),
            ..Default::default()
        });
    }
    let script = match &args.script {
        Some(p) => std::fs::read_to_string(p)?,
        None => DEFAULT_SCRIPT.to_string(),
    };
    let mut sim = Sim {
        app,
        renderer,
        eyes,
        eyes_drawn: false,
        width: size,
        height: size,
        ssaa: 1,
        hfov_deg: 100.0,
        shift_y: 0.0,
        centered_eye: false,
        head_offset: Vec3::ZERO,
        lights: None,
        recorder: None,
        virtual_time: 0.0,
        head: Quat::IDENTITY,
        gaze: None,
        hand: Hand {
            active: true,
            aim: None,
            ..Default::default()
        },
        controllers: Controllers::default(),
        headset_off: false,
        start: Instant::now(),
        last: Instant::now(),
        frames: 0,
        gpu_ms: Default::default(),
        out: out.to_path_buf(),
    };
    sim.hand.aim = Some((sim.hand_pos(), Quat::IDENTITY));
    for (n, line) in script.lines().enumerate() {
        let line = without_comment(line);
        if line.is_empty() {
            continue;
        }
        log::info!("script {}: {line}", n + 1);
        match sim.command(line) {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => {
                let _ = sim.stop_recording();
                let Sim {
                    app,
                    renderer,
                    mut eyes,
                    ..
                } = sim;
                renderer.wait_idle();
                eyes.destroy(&renderer);
                app.shutdown();
                renderer.wait_idle();
                return Err(format!("script line {}: {line}: {e}", n + 1).into());
            }
        }
    }
    sim.stop_recording()?;
    println!(
        "{} frames rendered; eye pictures {}",
        sim.frames,
        sim.renderer.take_eye_frames()
    );
    if let Some(line) = sim.gpu_ms.take_line() {
        println!("{line}");
    }
    if let Some(line) = sim.renderer.focus_line() {
        println!("{line}");
    }
    let Sim {
        app,
        renderer,
        mut eyes,
        ..
    } = sim;
    renderer.wait_idle();
    eyes.destroy(&renderer);
    app.shutdown();
    renderer.wait_idle();
    drop(renderer);
    Ok(())
}

/// `line` trimmed, without its comment.
fn without_comment(line: &str) -> &str {
    let line = line.trim();
    if line.starts_with('#') {
        return "";
    }
    line.find(" #").map_or(line, |i| line[..i].trim_end())
}

fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * t).cos()
}

/// Converts a WSL `/mnt/<drive>/...` path for a Windows `ffmpeg.exe` binary.
fn ffmpeg_output_arg(bin: &str, path: &Path) -> String {
    let raw = path.to_string_lossy();
    if bin.to_ascii_lowercase().ends_with(".exe")
        && let Some(rest) = raw.strip_prefix("/mnt/")
        && let Some((drive, tail)) = rest.split_once('/')
        && drive.len() == 1
    {
        return format!("{}:/{tail}", drive.to_ascii_uppercase());
    }
    raw.into_owned()
}

fn srgb_lut() -> [f32; 256] {
    std::array::from_fn(|i| {
        let s = i as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn linear_to_srgb_u8(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// An eye's picture `rw` by `rh` made `ssaa` times smaller each way, each
/// pixel the mean light of those it covers.
fn supersampled(raw: &[u8], rw: u32, rh: u32, ssaa: u32) -> Vec<u8> {
    let (rw, rh, n) = (rw as usize, rh as usize, ssaa.max(1) as usize);
    let (w, h) = (rw / n, rh / n);
    let lut = srgb_lut();
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let pixel = |i: usize| ((y * n + i / n) * rw + x * n + i % n) * 4;
            for c in 0..3 {
                let light: f32 = (0..n * n).map(|i| lut[raw[pixel(i) + c] as usize]).sum();
                out.push(linear_to_srgb_u8(light / (n * n) as f32));
            }
            out.push(255);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{supersampled, without_comment};

    #[test]
    fn supersampling_averages_light_not_numbers() {
        // Two black and two white pixels, left and right of each other.
        let raw: Vec<u8> = [0u8, 255, 0, 255]
            .iter()
            .flat_map(|&v| [v, v, v, 0])
            .collect();
        assert_eq!(supersampled(&raw, 2, 2, 2), [188, 188, 188, 255]);
        let same = supersampled(&raw, 2, 2, 1);
        assert_eq!(same[..8], [0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn comments_leave_addresses_whole() {
        assert_eq!(without_comment("# a comment"), "");
        assert_eq!(without_comment("  frames 8   # settle"), "frames 8");
        assert_eq!(
            without_comment("open-in emby mb:http://emby:8096#item=12"),
            "open-in emby mb:http://emby:8096#item=12"
        );
    }
}
