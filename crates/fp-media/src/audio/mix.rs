//! From decoded sound to what is sent out: surround and ambisonics placed
//! around the head, or mixed down, then the viewer's sound settings, the
//! volume and the limiter.

use super::ambisonic::{self, Quat};
use super::limiter::Limiter;
use super::resample::Layout;
use super::surround::{self, CHANNELS, Listener, Virtualizer, blend};

/// Frames mixed in one go, about 5 ms, so sound that stays in place follows
/// the head closely.
pub const PIECE: usize = 256;

/// How the viewer wants to hear every video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// Surround plays through virtual speakers that stay in place as the
    /// head turns, rather than mixed down to stereo.
    pub surround: bool,
    pub dialogue: Dialogue,
    /// Loud scenes are brought down towards the level people talk at.
    pub even: bool,
    /// The level of a surround track's bass channel.
    pub bass: f32,
}

impl Default for Sound {
    fn default() -> Self {
        Sound {
            surround: true,
            dialogue: Dialogue::Off,
            even: false,
            bass: 1.0,
        }
    }
}

/// How much voices are brought out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialogue {
    #[default]
    Off,
    Low,
    High,
}

impl Dialogue {
    /// What voices go up by and everything else comes down by, dB: the
    /// centre and the other channels of a surround track.
    fn balance(self) -> (f32, f32) {
        match self {
            Dialogue::Off => (0.0, 0.0),
            Dialogue::Low => (3.0, -2.0),
            Dialogue::High => (5.0, -5.0),
        }
    }
}

/// The head, for the sound that stays in place.
#[derive(Clone, Copy, Debug)]
pub struct Head {
    /// For ambisonics: head to the sound's frame.
    pub rotation: Quat,
    /// For surround's speakers.
    pub listener: Listener,
}

/// Mixes one track's sound to interleaved stereo, or surround for speakers
/// that play it.
#[derive(Default)]
pub struct Mixer {
    speakers: Virtualizer,
    /// Whether the last surround sound went through the speakers, and its
    /// channels' levels.
    last: Option<(bool, [f32; CHANNELS])>,
    /// The bass level the last piece ended with.
    bass: Option<f32>,
    voices: Voices,
    evener: Evener,
    limiter: Limiter,
    /// For sound that isn't stereo.
    wide: Limiter<CHANNELS>,
}

impl Mixer {
    /// Forgets the sound so far, as after a skip.
    pub fn reset(&mut self) {
        *self = Mixer::default();
    }

    /// [`Mixer::mix`] for `speakers` of them: 2, or 6 or 8 for 5.1 and 7.1,
    /// which play a surround track's channels as they are.
    #[allow(clippy::too_many_arguments)]
    pub fn mix_for(
        &mut self,
        speakers: usize,
        samples: &[f32],
        layout: Layout,
        source: u64,
        sound: &Sound,
        volume: f32,
        head: &Head,
    ) -> Vec<f32> {
        if speakers <= 2 {
            return self.mix(samples, layout, source, sound, volume, head);
        }
        let mut out = if layout == Layout::Surround {
            let (centre, others) = sound.dialogue.balance();
            let mut gains = [ratio(others); CHANNELS];
            gains[surround::CENTRE] = ratio(centre);
            gains[surround::BASS] = sound.bass * ratio(others);
            let from = self.last.replace((false, gains)).map_or(gains, |(_, g)| g);
            let mut out = samples.to_vec();
            surround::place(&mut out, source, speakers);
            let frames = out.as_chunks_mut::<CHANNELS>().0;
            let n = frames.len().max(1) as f32;
            for (i, f) in frames.iter_mut().enumerate() {
                let along = (i + 1) as f32 / n;
                for (ch, s) in f.iter_mut().enumerate() {
                    *s *= from[ch] + (gains[ch] - from[ch]) * along;
                }
            }
            self.evener.process::<CHANNELS>(&mut out, sound.even);
            if (volume - 1.0).abs() > 1e-3 {
                out.iter_mut().for_each(|s| *s *= volume);
            }
            out
        } else {
            // Through the front speakers.
            let stereo = self.stereo(samples, layout, source, sound, volume, head);
            (stereo.as_chunks::<2>().0.iter())
                .flat_map(|&[l, r]| [l, r, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
                .collect()
        };
        self.wide.process(&mut out);
        if speakers < CHANNELS {
            let frames = out.as_chunks::<CHANNELS>().0.iter();
            return frames.flat_map(|f| &f[..speakers]).copied().collect();
        }
        out
    }

    /// Mixes `samples`, interleaved as `layout` has them, to stereo.
    /// `source` is the channel mask of a surround source.
    pub fn mix(
        &mut self,
        samples: &[f32],
        layout: Layout,
        source: u64,
        sound: &Sound,
        volume: f32,
        head: &Head,
    ) -> Vec<f32> {
        let mut out = self.stereo(samples, layout, source, sound, volume, head);
        self.limiter.process(&mut out);
        out
    }

    /// All but the limiter.
    fn stereo(
        &mut self,
        samples: &[f32],
        layout: Layout,
        source: u64,
        sound: &Sound,
        volume: f32,
        head: &Head,
    ) -> Vec<f32> {
        let mut out = match layout {
            Layout::Surround => self.surround(samples, source, sound, &head.listener),
            Layout::Ambisonic => {
                let mut out = ambisonic::render_stereo(samples, head.rotation);
                self.voices.process(&mut out, sound.dialogue, true);
                out
            }
            Layout::Stereo => {
                let mut out = samples.to_vec();
                self.voices.process(&mut out, sound.dialogue, false);
                out
            }
        };
        self.evener.process::<2>(&mut out, sound.even);
        if (volume - 1.0).abs() > 1e-3 {
            out.iter_mut().for_each(|s| *s *= volume);
        }
        out
    }

    fn surround(
        &mut self,
        samples: &[f32],
        source: u64,
        sound: &Sound,
        listener: &Listener,
    ) -> Vec<f32> {
        let (centre, others) = sound.dialogue.balance();
        let mut gains = [ratio(others); CHANNELS];
        gains[surround::CENTRE] = ratio(centre);
        let (placed, levels) = self.last.unwrap_or((sound.surround, gains));
        self.last = Some((sound.surround, gains));
        let mut speakers = || self.speakers.render(samples, source, listener, &gains);
        let down = |levels| surround::downmix(samples, levels);
        let mut out = match (placed, sound.surround) {
            (true, true) => speakers(),
            (true, false) => {
                let out = blend(&speakers(), down(&gains));
                self.speakers.reset();
                out
            }
            (false, true) => blend(&down(&levels), speakers()),
            (false, false) if levels == gains => down(&gains),
            (false, false) => blend(&down(&levels), down(&gains)),
        };
        // Bass this deep has no direction to hear, so both ears get it as
        // it is.
        let to = sound.bass * ratio(others);
        let from = self.bass.replace(to).unwrap_or(to);
        let frames = samples.as_chunks::<CHANNELS>().0;
        let step = (to - from) / frames.len().max(1) as f32;
        for (i, (o, f)) in (out.as_chunks_mut::<2>().0.iter_mut().zip(frames)).enumerate() {
            let bass = f[surround::BASS] * (from + step * (i + 1) as f32);
            *o = [o[0] + bass, o[1] + bass];
        }
        out
    }
}

/// A level in dB as a ratio.
fn ratio(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Brings voices out of sound with no centre channel: they are in the middle
/// of a stereo mix nearly always, and what makes words clear lies around
/// 2.5 kHz.
#[derive(Default)]
struct Voices {
    /// The filter for the current setting.
    filter: Option<(Dialogue, Peak)>,
    /// What it remembers of the middle and the sides.
    memory: [[f32; 2]; 2],
}

impl Voices {
    /// Processes interleaved stereo in place. Sound from `anywhere` has its
    /// voices in no particular place, so the sides are treated alike.
    fn process(&mut self, out: &mut [f32], dialogue: Dialogue, anywhere: bool) {
        let (lift, sides) = match dialogue {
            Dialogue::Off => {
                *self = Voices::default();
                return;
            }
            Dialogue::Low => (3.0, -2.0),
            Dialogue::High => (6.0, -5.0),
        };
        let peak = match self.filter {
            Some((last, peak)) if last == dialogue => peak,
            _ => {
                let peak = Peak::new(2500.0, 0.7, lift);
                self.filter = Some((dialogue, peak));
                peak
            }
        };
        let sides = ratio(sides);
        let [mid_memory, side_memory] = &mut self.memory;
        for [l, r] in out.as_chunks_mut::<2>().0 {
            let mid = peak.next((*l + *r) / 2.0, mid_memory);
            let side = (*l - *r) / 2.0;
            let side = if anywhere {
                peak.next(side, side_memory)
            } else {
                side * sides
            };
            (*l, *r) = (mid + side, mid - side);
        }
    }
}

/// A filter that lifts the sound around one pitch (a peaking biquad, from
/// Robert Bristow-Johnson's Audio EQ Cookbook).
#[derive(Clone, Copy)]
struct Peak {
    b: [f32; 3],
    a: [f32; 2],
}

impl Peak {
    fn new(hz: f32, q: f32, db: f32) -> Peak {
        let gain = ratio(db / 2.0);
        let (sin, cos) = (std::f32::consts::TAU * hz / super::RATE as f32).sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha / gain;
        Peak {
            b: [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain].map(|b| b / a0),
            a: [-2.0 * cos, 1.0 - alpha / gain].map(|a| a / a0),
        }
    }

    fn next(&self, x: f32, memory: &mut [f32; 2]) -> f32 {
        let y = self.b[0] * x + memory[0];
        memory[0] = self.b[1] * x - self.a[0] * y + memory[1];
        memory[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Turns loud passages down, so voices and explosions are closer together.
#[derive(Default)]
struct Evener {
    /// How loud the last moments were: mean square.
    power: f32,
    /// The gain now, dB.
    gain: f32,
}

impl Evener {
    /// Frames between looks at the level.
    const STEP: usize = 32;
    /// How long the level is measured over, seconds.
    const WINDOW: f32 = 0.01;
    /// How fast the sound is turned down and let back up, seconds.
    const DOWN: f32 = 0.02;
    const UP: f32 = 0.6;
    /// Where turning down begins, dB below full scale, how gradually, and
    /// what is left of each dB above it.
    const FROM: f32 = -28.0;
    const KNEE: f32 = 12.0;
    const LEFT: f32 = 1.0 / 3.0;
    /// What everything goes up by, so voices stay as loud as they were.
    const LIFT: f32 = 2.0;

    /// The gain for sound at `level`, dB.
    fn wanted(level: f32) -> f32 {
        let over = level - Self::FROM;
        let over = if over >= Self::KNEE / 2.0 {
            over
        } else {
            (over + Self::KNEE / 2.0).max(0.0).powi(2) / (2.0 * Self::KNEE)
        };
        Self::LIFT - over * (1.0 - Self::LEFT)
    }

    /// Processes interleaved sound in place, every channel alike. Turned
    /// off, it lets go of the sound gently.
    fn process<const N: usize>(&mut self, out: &mut [f32], on: bool) {
        if !on && self.gain.abs() < 0.01 {
            *self = Evener::default();
            return;
        }
        let share = |secs: f32, n: usize| 1.0 - (-(n as f32) / (secs * super::RATE as f32)).exp();
        for frames in out.as_chunks_mut::<N>().0.chunks_mut(Self::STEP) {
            let n = frames.len();
            // Surround's channels add up in the room as they do in stereo's
            // two.
            let sum = frames.iter().flatten().map(|s| s * s).sum::<f32>();
            let power = sum / (2 * n) as f32;
            self.power += (power - self.power) * share(Self::WINDOW, n);
            let wanted = if on {
                Self::wanted(10.0 * self.power.max(1e-10).log10())
            } else {
                0.0
            };
            let secs = if wanted < self.gain {
                Self::DOWN
            } else {
                Self::UP
            };
            let from = ratio(self.gain);
            self.gain += (wanted - self.gain) * share(secs, n);
            let step = (ratio(self.gain) - from) / n as f32;
            for (i, frame) in frames.iter_mut().enumerate() {
                let gain = from + step * (i + 1) as f32;
                *frame = frame.map(|s| s * gain);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ambisonic::IDENTITY;
    use super::super::limiter::CEILING;
    use super::*;

    const HEAD: Head = Head {
        rotation: IDENTITY,
        listener: Listener {
            position: [0.0; 3],
            rotation: IDENTITY,
            stage: surround::Stage::Around,
        },
    };

    /// Half a second of a tone at `level` on each of `channels`, 1 for the
    /// channels as they are and -1 for upside down.
    fn tone(hz: f32, level: f32, channels: &[f32]) -> Vec<f32> {
        (0..24_000)
            .flat_map(|i| {
                let s = level * (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin();
                channels.iter().map(move |c| s * c)
            })
            .collect()
    }

    /// Mixes `samples` piece by piece and gives the left ear's level over
    /// the second half, in dB against a full scale sine.
    fn level(samples: &[f32], layout: Layout, sound: &Sound) -> f32 {
        let channels = match layout {
            Layout::Stereo => 2,
            Layout::Ambisonic => 4,
            Layout::Surround => CHANNELS,
        };
        let mut mixer = Mixer::default();
        let out: Vec<f32> = samples
            .chunks(PIECE * channels)
            .flat_map(|s| mixer.mix(s, layout, surround::LAYOUT_MASK, sound, 1.0, &HEAD))
            .collect();
        let half = &out.as_chunks::<2>().0[out.len() / 4..];
        let power = half.iter().map(|f| f[0] * f[0]).sum::<f32>() / half.len() as f32;
        10.0 * (2.0 * power).max(1e-12).log10()
    }

    fn channel(ch: usize) -> [f32; CHANNELS] {
        std::array::from_fn(|i| f32::from(i == ch))
    }

    fn sound(surround: bool, dialogue: Dialogue) -> Sound {
        Sound {
            surround,
            dialogue,
            ..Sound::default()
        }
    }

    #[test]
    fn speakers_for_surround_get_its_channels_unmixed() {
        // A 5.1 track, each channel at a level of its own.
        let source = surround::LAYOUT_MASK & !0x30;
        let levels = [0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.5, 0.6];
        let input = tone(100.0, 1.0, &levels);
        let peaks = |out: &[f32], n: usize| -> Vec<f32> {
            let mut peaks = vec![0.0f32; n];
            // Past the start, where the limiter's delay is.
            for f in out.chunks(n).skip(4800) {
                peaks
                    .iter_mut()
                    .zip(f)
                    .for_each(|(p, s)| *p = p.max(s.abs()));
            }
            peaks.iter().map(|p| (p * 100.0).round() / 100.0).collect()
        };
        let mix = |speakers, layout, input: &[f32], sound: &Sound| {
            let out = Mixer::default().mix_for(speakers, input, layout, source, sound, 1.0, &HEAD);
            peaks(&out, speakers)
        };
        let plain = Sound::default();
        assert_eq!(mix(8, Layout::Surround, &input, &plain), levels);
        assert_eq!(
            mix(6, Layout::Surround, &input, &plain),
            [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]
        );
        let no_bass = Sound { bass: 0.0, ..plain };
        assert_eq!(mix(6, Layout::Surround, &input, &no_bass)[3], 0.0);
        let voices = Sound {
            dialogue: Dialogue::Low,
            ..plain
        };
        let heard = mix(6, Layout::Surround, &input, &voices);
        assert!(heard[2] > 0.4 && heard[0] < 0.1, "{heard:?}");
        // Stereo stays in front.
        let stereo = tone(100.0, 1.0, &[0.5, 0.25]);
        assert_eq!(
            mix(6, Layout::Stereo, &stereo, &plain),
            [0.5, 0.25, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn changing_how_surround_plays_does_not_click() {
        let around = HEAD.listener.stage;
        let cinema = surround::Stage::Cinema(surround::Cinema {
            screen_centre: [0.0, 0.15, -11.3],
            screen_width: 12.6,
            side_wall_x: 6.57,
            back_wall_z: 10.1,
            ceiling_y: 5.33,
            front_seat: [0.0, -1.55, -4.6],
            back_seat: [0.0, 3.05, 8.05],
        });
        let input = tone(400.0, 0.2, &[1.0, 0.8, 0.9, 0.0, 0.6, 0.7, 0.8, 0.6]);
        // The largest step from one sample to the next, playing each of
        // `ways` for four pieces.
        let largest = |ways: &[(surround::Stage, bool, Dialogue)]| {
            let mut mixer = Mixer::default();
            let pieces = input.chunks(PIECE * CHANNELS);
            let out: Vec<f32> = (pieces.enumerate())
                .flat_map(|(i, s)| {
                    let (stage, surround, dialogue) = ways[i / 4 % ways.len()];
                    let mut head = HEAD;
                    head.listener.stage = stage;
                    let sound = sound(surround, dialogue);
                    mixer.mix(
                        s,
                        Layout::Surround,
                        surround::LAYOUT_MASK,
                        &sound,
                        1.0,
                        &head,
                    )
                })
                .collect();
            let frames = &out.as_chunks::<2>().0[PIECE..];
            (frames.windows(2))
                .map(|w| (w[1][0] - w[0][0]).abs().max((w[1][1] - w[0][1]).abs()))
                .fold(0.0, f32::max)
        };
        let ways = [
            (around, true, Dialogue::Off),
            (cinema, true, Dialogue::Off),
            (around, false, Dialogue::Off),
            (around, false, Dialogue::High),
        ];
        let steady = ways
            .map(|way| largest(&[way]))
            .into_iter()
            .fold(0.0, f32::max);
        for pair in ways.windows(2) {
            let step = largest(pair);
            assert!(step < steady * 1.2, "{pair:?}: {step} {steady}");
        }
    }

    #[test]
    fn stereo_passes_as_it_is() {
        let input = tone(1000.0, 0.9, &[1.0, -0.5]);
        let out = Mixer::default().mix(&input, Layout::Stereo, 0, &Sound::default(), 1.0, &HEAD);
        let late = super::super::limiter::LOOKAHEAD * 2;
        for (a, b) in input.iter().zip(&out[late..]) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn too_loud_a_volume_does_not_clip() {
        for (layout, channels) in [
            (Layout::Stereo, &[1.0; 2][..]),
            (Layout::Surround, &[1.0; CHANNELS]),
        ] {
            let input = tone(300.0, 1.0, channels);
            let out = Mixer::default().mix(&input, layout, 0, &Sound::default(), 1.5, &HEAD);
            let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!((CEILING * 0.95..=CEILING + 1e-4).contains(&peak), "{peak}");
        }
    }

    #[test]
    fn bass_plays_at_its_level_with_and_without_the_speakers() {
        let input = tone(50.0, 0.2, &channel(surround::BASS));
        for surround in [true, false] {
            let mut sound = sound(surround, Dialogue::Off);
            let whole = level(&input, Layout::Surround, &sound);
            assert!((whole - 20.0 * 0.2f32.log10()).abs() < 0.1, "{whole}");
            sound.bass = 0.5;
            let half = level(&input, Layout::Surround, &sound);
            assert!((whole - half - 6.0).abs() < 0.1, "{whole} {half}");
            sound.bass = 0.0;
            assert!(level(&input, Layout::Surround, &sound) < -100.0);
        }
    }

    #[test]
    fn clearer_dialogue_brings_the_centre_out_of_the_other_channels() {
        let (voice, music) = (
            tone(1000.0, 0.1, &channel(surround::CENTRE)),
            tone(1000.0, 0.1, &channel(0)),
        );
        for surround in [true, false] {
            let apart = |d| {
                let s = sound(surround, d);
                level(&voice, Layout::Surround, &s) - level(&music, Layout::Surround, &s)
            };
            let off = apart(Dialogue::Off);
            assert!((apart(Dialogue::Low) - off - 5.0).abs() < 0.1);
            assert!((apart(Dialogue::High) - off - 10.0).abs() < 0.1);
        }
    }

    #[test]
    fn clearer_dialogue_brings_the_middle_out_of_stereo() {
        let (voice, music) = (
            tone(2500.0, 0.1, &[1.0, 1.0]),
            tone(2500.0, 0.1, &[1.0, -1.0]),
        );
        let change = |input: &[f32], layout, d| {
            level(input, layout, &sound(true, d)) - level(input, layout, &Sound::default())
        };
        assert!((change(&voice, Layout::Stereo, Dialogue::Low) - 3.0).abs() < 0.1);
        assert!((change(&voice, Layout::Stereo, Dialogue::High) - 6.0).abs() < 0.1);
        assert!((change(&music, Layout::Stereo, Dialogue::High) + 5.0).abs() < 0.1);
        // Rumble is no voice.
        let rumble = tone(80.0, 0.1, &[1.0, 1.0]);
        assert!(change(&rumble, Layout::Stereo, Dialogue::High).abs() < 0.2);
        // Ambisonics: a voice to the side is lifted as much as one in front.
        let side = tone(2500.0, 0.1, &[1.0, 1.0, 0.0, 0.0]);
        assert!((change(&side, Layout::Ambisonic, Dialogue::High) - 6.0).abs() < 0.1);
    }

    #[test]
    fn evening_out_turns_down_what_is_loud() {
        let on = Sound {
            even: true,
            ..Sound::default()
        };
        // The change to a tone this many dB below a full scale one.
        let change = |db: f32| {
            let input = tone(500.0, ratio(db), &[1.0, 1.0]);
            level(&input, Layout::Stereo, &on) - level(&input, Layout::Stereo, &Sound::default())
        };
        let (quiet, talk, loud) = (change(-45.0), change(-24.0), change(-6.0));
        assert!(quiet > 0.5 && talk.abs() < 1.5, "{quiet} {talk}");
        assert!(loud < -8.0, "{loud}");
    }

    #[test]
    fn evening_out_lets_go_gently_when_turned_off() {
        let mut evener = Evener::default();
        let mut loud = tone(500.0, 0.7, &[1.0, 1.0]);
        evener.process::<2>(&mut loud, true);
        let before = evener.gain;
        assert!(before < -8.0, "{before}");
        let mut next = vec![0.5; 2 * 480];
        evener.process::<2>(&mut next, false);
        // Under half a dB in 10 ms, and gone in the end.
        assert!(evener.gain - before < 0.5, "{before} {}", evener.gain);
        evener.process::<2>(&mut vec![0.5; 2 * 48_000 * 6], false);
        assert!(evener.gain.abs() < 0.02);
    }
}
