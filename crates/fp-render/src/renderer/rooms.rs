//! Loading the cinema rooms, off the frame loop, and letting go of them.

use super::setup::quad_pipeline;
use super::{Renderer, SLOTS};
use crate::cinema::Cinema;
use crate::cinema_mesh::RoomData;
use crate::pipeline::{self, Depth, PipelineDesc};
use crate::{CinemaRoom, Result};

impl Renderer {
    /// Lets go of every room but `keep`, which a video is about to need,
    /// so their textures don't stay in memory: one starts loading again
    /// when [`Self::load_cinema`] asks for it.
    pub fn keep_cinema(&mut self, keep: Option<CinemaRoom>) {
        for room in CinemaRoom::ALL {
            if Some(room) == keep {
                continue;
            }
            // A read in progress finishes on its own and is dropped.
            self.cinema_loads[room.slot()] = None;
            if let Some(cinema) = self.cinemas[room.slot()].take() {
                log::info!("{room:?} cinema let go");
                let slot = &mut self.slots[self.current];
                slot.garbage_sets.extend(cinema.pool_sets());
                slot.garbage_cinemas.push(cinema);
            }
        }
    }

    /// Whether `room` is ready to draw. The first call starts reading it on
    /// a thread of its own (opening it, its mesh and decoding its texture take
    /// a while); a call once that is done uploads it. Nothing is drawn of a
    /// room that fails, as the log says.
    pub fn load_cinema(&mut self, room: CinemaRoom) -> bool {
        let i = room.slot();
        if self.cinemas[i].is_some() {
            return true;
        }
        if !room.is_available() {
            return false;
        }
        let load = match self.cinema_loads[i].take() {
            None => {
                let started = std::time::Instant::now();
                let thread = std::thread::Builder::new()
                    .name("cinema load".into())
                    .spawn(move || {
                        let data = crate::cinema_mesh::load(room);
                        log::info!("{room:?} cinema read in {:.0?}", started.elapsed());
                        data
                    });
                match thread {
                    Ok(thread) => self.cinema_loads[i] = Some(thread),
                    Err(e) => {
                        log::warn!("{room:?} cinema not loaded: {e}");
                        room.fail();
                    }
                }
                return false;
            }
            Some(load) if !load.is_finished() => {
                self.cinema_loads[i] = Some(load);
                return false;
            }
            Some(load) => load,
        };
        let started = std::time::Instant::now();
        let made = load
            .join()
            .unwrap_or_else(|_| Err(crate::Error::Unsupported("loading panicked".into())))
            .and_then(|data| self.make_cinema(data));
        match made {
            Ok(cinema) => {
                log::info!("{room:?} cinema uploaded in {:.0?}", started.elapsed());
                self.cinemas[i] = Some(cinema);
                true
            }
            Err(e) => {
                log::warn!("{room:?} cinema unavailable, showing the flat video: {e}");
                room.fail();
                false
            }
        }
    }

    fn make_cinema(&self, data: RoomData) -> Result<Cinema> {
        let (video_rate, panel_rate) = (self.video_rate, self.panel_rate);
        Cinema::new(&self.gpu, |room| {
            room.layout = pipeline::layout(
                &self.gpu,
                &[self.tex_layout, self.tex_layout],
                crate::cinema::PUSH_BYTES,
            )?;
            let layout = room.layout;
            let mesh = |fragment, depth| {
                let format = self.color_format;
                crate::cinema::pipeline(&self.gpu, fragment, layout, format, depth, video_rate)
            };
            room.pipeline = mesh(c"fs_main", Depth::Tested)?;
            // A picture and its backing can be at the same depth: the nearer
            // shows.
            let whole = if data.one_seat {
                Depth::TestedFirst
            } else {
                Depth::Tested
            };
            room.whole_pipe = mesh(c"fs_main", whole)?;
            room.sky_pipe = mesh(c"fs_sky", Depth::Tested)?;
            for (pipe, fragment) in room
                .scene_pipes
                .iter_mut()
                .zip([c"fs_main", c"fs_main_anti_shimmer"])
            {
                *pipe = pipeline::create(
                    &self.gpu,
                    &PipelineDesc {
                        spv: crate::SCENE_SPV,
                        fragment,
                        layout: self.scene_pl,
                        color_format: self.color_format,
                        // Behind the seats in front, at `screen_depth`.
                        depth: Depth::Tested,
                        vertex_stride: 0,
                        instance_stride: 0,
                        attributes: &[],
                        blend: true,
                        descriptor_buffer: false,
                        shading_rate: video_rate,
                    },
                )?;
            }
            room.quad_pipe = quad_pipeline(
                &self.gpu,
                self.quad_pl,
                self.color_format,
                Depth::Attached,
                panel_rate,
            )?;
            room.upload(self, data, SLOTS)?;
            Ok(())
        })
    }
}
