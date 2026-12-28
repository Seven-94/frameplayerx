//! How the headset's display is driven: refresh rate, render resolution,
//! foveated rendering and anti-shimmer (Settings › General › Display).

use serde::{Deserialize, Serialize};

/// The refresh rates offered, in Hz.
pub const REFRESH_RATES: [u32; 3] = [72, 90, 120];

/// The render resolutions offered: pixels across each eye's picture.
pub const EYE_RESOLUTIONS: [u32; 3] = [2160, 3072, 3744];

/// What Automatic draws for the Steam Frame, which shimmers least at it.
const FRAME_EYE_RESOLUTION: u32 = 3744;

/// How much detail the eye pictures give up away from where the eyes look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Foveation {
    /// Every pixel shaded.
    Off,
    /// Full detail within 30° of the gaze.
    #[default]
    Low,
    /// Full detail within 18° of the gaze.
    High,
}

impl Foveation {
    pub const ALL: [Foveation; 3] = [Foveation::Off, Foveation::Low, Foveation::High];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    /// One of [`REFRESH_RATES`].
    pub refresh_rate: u32,
    /// One of [`EYE_RESOLUTIONS`].
    pub eye_resolution: u32,
    /// On a PC: what suits the headset instead (see [`Display::across`]).
    pub auto_resolution: bool,
    pub foveation: Foveation,
    /// A flat screen's fine detail averaged, so it holds still as the head
    /// moves.
    pub anti_shimmer: bool,
}

/// 120 Hz gives 24, 30 and 60 fps video even frame timing; 3744 shimmers
/// least; low foveation keeps 8K 10-bit within a 120 Hz frame at 3744;
/// anti-shimmer softens the picture a little, for a gain not everyone sees.
impl Default for Display {
    fn default() -> Self {
        Display {
            refresh_rate: 120,
            eye_resolution: FRAME_EYE_RESOLUTION,
            auto_resolution: crate::on_a_pc(),
            foveation: Foveation::Low,
            anti_shimmer: false,
        }
    }
}

impl Display {
    /// With a value that isn't offered (a hand-edited file), its default.
    pub fn offered(self) -> Display {
        let d = Display::default();
        Display {
            refresh_rate: if REFRESH_RATES.contains(&self.refresh_rate) {
                self.refresh_rate
            } else {
                d.refresh_rate
            },
            eye_resolution: if EYE_RESOLUTIONS.contains(&self.eye_resolution) {
                self.eye_resolution
            } else {
                d.eye_resolution
            },
            auto_resolution: self.auto_resolution,
            foveation: self.foveation,
            anti_shimmer: self.anti_shimmer,
        }
    }

    /// Pixels across each eye's picture, on a Steam Frame or on a headset
    /// SteamVR recommends `recommended` for.
    pub fn across(&self, frame: bool, recommended: u32) -> u32 {
        match (self.auto_resolution && crate::on_a_pc(), frame) {
            (false, _) => self.eye_resolution,
            (true, true) => FRAME_EYE_RESOLUTION,
            (true, false) => recommended,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_not_offered_become_the_defaults() {
        let odd = Display {
            refresh_rate: 144,
            eye_resolution: 4096,
            auto_resolution: false,
            foveation: Foveation::High,
            anti_shimmer: true,
        };
        assert_eq!(
            odd.offered(),
            Display {
                auto_resolution: false,
                foveation: Foveation::High,
                anti_shimmer: true,
                ..Display::default()
            }
        );
        let fine = Display {
            refresh_rate: 72,
            eye_resolution: 2160,
            auto_resolution: false,
            foveation: Foveation::Off,
            anti_shimmer: false,
        };
        assert_eq!(fine.offered(), fine);
    }

    #[test]
    fn auto_suits_the_headset_and_a_choice_stays() {
        let auto = Display {
            auto_resolution: true,
            eye_resolution: 2160,
            ..Display::default()
        };
        let on_the_frame_itself = !crate::on_a_pc();
        let or_chosen = |px| if on_the_frame_itself { 2160 } else { px };
        assert_eq!(auto.across(true, 2016), or_chosen(3744));
        assert_eq!(auto.across(false, 2016), or_chosen(2016));
        let chosen = Display {
            auto_resolution: false,
            ..auto
        };
        assert_eq!(chosen.across(false, 2016), 2160);
        assert_eq!(chosen.across(true, 2016), 2160);
    }

    #[test]
    fn a_file_without_display_settings_gets_the_defaults() {
        let d: Display = serde_json::from_str("{}").unwrap();
        assert_eq!(d, Display::default());
        let d: Display = serde_json::from_str(r#"{"foveation":"high"}"#).unwrap();
        assert_eq!(d.foveation, Foveation::High);
    }
}
