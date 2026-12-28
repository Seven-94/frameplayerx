//! A look-ahead peak limiter for interleaved sound, so loud passages are
//! turned down smoothly before they reach full scale instead of clipping.
//!
//! The sound is delayed by [`LOOKAHEAD`] samples. Each sample asks for the
//! gain that keeps it under [`CEILING`]; the gain applied is the least asked
//! for over the look-ahead, eased in over the same span (a running average
//! of that minimum can never exceed it at the sample it was asked for) and
//! let back up slowly afterwards.

/// The highest level let through: just under full scale, so sound that was
/// never too loud passes as it is.
pub const CEILING: f32 = 0.98;
/// Samples of look-ahead: 2 ms at 48 kHz.
pub const LOOKAHEAD: usize = 96;
/// How fast the gain comes back up once a peak has passed, per sample:
/// from -6 dB to 0 dB in about 100 ms.
const RELEASE: f32 = 0.5 / 4800.0;

pub struct Limiter<const CHANNELS: usize = 2> {
    /// The last `LOOKAHEAD` frames, a ring written at `pos`.
    delay: [[f32; CHANNELS]; LOOKAHEAD],
    /// The gain each of those frames asked for.
    wanted: [f32; LOOKAHEAD],
    /// The minimum of `wanted` after release, for each of the frames, to be
    /// averaged.
    held: [f32; LOOKAHEAD],
    /// Their sum, precise enough that rounding does not add up over a film.
    held_sum: f64,
    last_held: f32,
    pos: usize,
}

impl<const CHANNELS: usize> Default for Limiter<CHANNELS> {
    fn default() -> Self {
        Limiter {
            delay: [[0.0; CHANNELS]; LOOKAHEAD],
            wanted: [1.0; LOOKAHEAD],
            held: [1.0; LOOKAHEAD],
            held_sum: LOOKAHEAD as f64,
            last_held: 1.0,
            pos: 0,
        }
    }
}

impl<const CHANNELS: usize> Limiter<CHANNELS> {
    /// Forgets the sound so far, as after a skip.
    pub fn reset(&mut self) {
        *self = Limiter::default();
    }

    /// Limits interleaved `samples` in place, every channel alike. They come out
    /// [`LOOKAHEAD`] frames late: the first call starts with silence.
    pub fn process(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<CHANNELS>().0 {
            let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            let want = if peak > CEILING { CEILING / peak } else { 1.0 };
            // The least gain asked for by the frame about to go out, the one
            // coming in and every one between, let up slowly. The ring still
            // holds the outgoing frame's ask here, before it is overwritten.
            let least = self.wanted.iter().fold(want, |m, &w| m.min(w));
            let oldest = std::mem::replace(&mut self.delay[self.pos], *frame);
            self.wanted[self.pos] = want;
            let held = least.min(self.last_held + RELEASE);
            self.last_held = held;
            self.held_sum += f64::from(held) - f64::from(self.held[self.pos]);
            self.held[self.pos] = held;
            let gain = (self.held_sum / LOOKAHEAD as f64).min(1.0) as f32;
            self.pos = (self.pos + 1) % LOOKAHEAD;
            *frame = oldest.map(|s| s * gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = amplitude * (i as f32 * 0.05).sin();
                [s, -s]
            })
            .collect()
    }

    #[test]
    fn quiet_sound_passes_unchanged_but_late() {
        let input = tone(0.5, 2000);
        let mut out = input.clone();
        Limiter::<2>::default().process(&mut out);
        for (o, i) in out[LOOKAHEAD * 2..].iter().zip(&input) {
            assert!((o - i).abs() < 1e-6);
        }
    }

    #[test]
    fn loud_sound_never_goes_over_the_ceiling() {
        let mut out = tone(4.0, 4800);
        Limiter::<2>::default().process(&mut out);
        let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak <= CEILING + 1e-5, "{peak}");
    }

    #[test]
    fn a_sudden_peak_is_caught_too() {
        // Silence, then one sample at +12 dB.
        let mut out = vec![0.1; 2000];
        out[1000] = 4.0;
        Limiter::<2>::default().process(&mut out);
        let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak <= CEILING + 1e-5, "{peak}");
    }

    #[test]
    fn the_gain_comes_back_after_a_peak() {
        let mut l = Limiter::<2>::default();
        let mut loud = tone(2.0, 4800);
        l.process(&mut loud);
        let mut quiet = tone(0.5, 9600);
        l.process(&mut quiet);
        let tail = &quiet[quiet.len() - 400..];
        let peak = tail.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.49, "{peak}");
    }

    #[test]
    fn processing_in_parts_is_seamless() {
        let input = tone(3.0, 3000);
        let mut whole = input.clone();
        Limiter::<2>::default().process(&mut whole);
        let mut l = Limiter::<2>::default();
        let mut parts = input.clone();
        let (a, b) = parts.split_at_mut(1234 * 2);
        l.process(a);
        l.process(b);
        assert_eq!(whole, parts);
    }
}
