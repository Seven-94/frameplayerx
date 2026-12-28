//! How the open video is shown: its format, its adjustments and the presets.

use super::App;
use crate::playback::Playback;
use crate::settings::Settings;
use crate::ui::AdjustAction;
use fp_core::format::{Projection, StereoLayout, VideoFormat};

impl App {
    pub(super) fn adjust_action(&mut self, a: AdjustAction) {
        match a {
            AdjustAction::SetFormat(f) => self.set_format(f),
            AdjustAction::Set(look) => self.edit_view(|p, _| p.settings = *look),
            AdjustAction::SaveKey { picked } => {
                if let Some(p) = &mut self.playback {
                    if picked {
                        p.colour_picked();
                    }
                    p.key_changed();
                }
            }
            AdjustAction::Save => {
                if let Some(p) = &mut self.playback {
                    match p.save_settings(&self.services.library) {
                        Ok(true) => self.ui.toast(tr!("toast-adjustments-saved")),
                        Ok(false) => {}
                        Err(e) => self.ui.toast(tr!(
                            "error-save-adjustments",
                            error = crate::errors::library(&e)
                        )),
                    }
                }
            }
            AdjustAction::Reset => self.edit_view(|p, s| {
                p.settings = s.new_video_view();
            }),
            AdjustAction::SavePreset => {
                if let Some(p) = &self.playback {
                    let (view, format) = p.preset_parts(&self.settings);
                    if let Some(name) = self.settings.add_preset(view, format) {
                        self.ui.toast(tr!("toast-preset-saved", name = name));
                    }
                }
            }
            AdjustAction::ApplyPreset(i) => {
                self.apply_preset(i);
            }
        }
    }

    fn set_format(&mut self, f: Option<VideoFormat>) {
        let mut reopen = false;
        if let Some(p) = &mut self.playback {
            let was_flat = p.format.projection == Projection::Flat;
            p.set_format(&self.services.library, f);
            if !was_flat {
                p.place_flat(self.placement.offsets.main[0]);
            }
            // Frame sequential and deinterlaced video decode
            // differently.
            let v = p.player.info().video_stream();
            let paired = v.is_some_and(|v| v.frame_sequential);
            let sequential = p.format.stereo == StereoLayout::FrameSequential;
            let deinterlaced = v.is_some_and(|v| v.deinterlaced);
            let interlaced = v.is_some_and(|v| {
                !v.mvc && !v.mv_hevc && !sequential && p.format.interlaced.unwrap_or(v.interlaced)
            });
            reopen = p.record_id.is_some() && (paired != sequential || deinterlaced != interlaced);
        }
        if reopen {
            self.reopen();
        }
        self.ui.invalidate();
    }

    /// Changes the open video's view adjustments (saved later with the
    /// rest of them).
    fn edit_view(&mut self, edit: impl FnOnce(&mut Playback, &Settings)) {
        if let Some(p) = &mut self.playback {
            edit(p, &self.settings);
            p.settings_dirty = true;
        }
    }

    /// Sets the preset after the one the playing video matches, and names it.
    pub(super) fn next_preset(&mut self) {
        let Some(p) = &self.playback else { return };
        let next = self.settings.next_preset(p.matching_preset(&self.settings));
        match next.and_then(|i| self.apply_preset(i)) {
            Some(name) => self.ui.toast(tr!("toast-preset", name = name)),
            None => self.ui.toast(tr!("toast-no-presets")),
        }
    }

    /// Gives the playing video preset `i`, and its name: the adjustments, a
    /// changed chroma key saved at once as the Passthrough tab saves it,
    /// then the format, last since a format change can open the video again.
    fn apply_preset(&mut self, i: usize) -> Option<String> {
        let preset = self.settings.presets.get(i)?.clone();
        let p = self.playback.as_mut()?;
        let flat = preset.format.unwrap_or(p.format).projection == Projection::Flat;
        let key = |s: &fp_core::view::ViewSettings| (s.key(), s.key_own, s.mask_second);
        let before = key(&p.settings);
        p.settings = preset.view_for(&p.settings, flat);
        p.settings_dirty = true;
        if key(&p.settings) != before {
            p.key_changed();
            if p.settings.own_key() {
                p.colour_picked();
            }
        }
        if let Some(f) = preset.format
            && p.picked_format() != Some(f)
        {
            self.apply(AdjustAction::SetFormat(Some(f)));
        }
        Some(preset.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback::tests::Clip;
    use fp_library::Library;

    #[test]
    fn a_changed_key_is_saved_at_once_and_the_other_adjustments_with_save() {
        let settings = Settings {
            check_updates: false,
            ..Default::default()
        };
        let mut app = App::new(settings, Library::open_in_memory().expect("library"));
        let clip = Clip::new("camera_clip.mp4");
        app.playback = Some(clip.play());
        let mut look = app.playback.as_ref().unwrap().settings;
        look.brightness += 0.2;
        look.chroma_key = true;
        look.key_own = Some(true);
        // As the Passthrough tab asks for them.
        app.apply(AdjustAction::Set(Box::new(look)));
        app.apply(AdjustAction::SaveKey { picked: false });
        let pb = app.playback.as_mut().unwrap();
        assert_eq!(pb.settings, look);
        assert!(pb.settings_dirty);
        pb.save_key(&clip.library, true);
        let saved = clip.saved_view().expect("the key is saved");
        assert!(saved.chroma_key);
        assert_ne!(saved.brightness, look.brightness, "waits for Save");
    }
}
