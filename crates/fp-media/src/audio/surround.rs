//! Surround sound (5.1, 6.1, 7.1) rendered to stereo as virtual speakers,
//! so the speakers stay in place as the viewer turns.
//!
//! This is the room: where each channel's speakers stand and how loud each
//! is where the listener's head is. Around a picture the speakers stand at
//! their usual angles; in a cinema they stand where a cinema has them,
//! behind the screen and along the walls, so a seat near the screen hears
//! the screen's speakers wider apart and louder than one at the back.
//! [`Ears`] then renders each speaker to the ears.

use super::ambisonic::{IDENTITY, Quat, rotate_inverse};
use super::ears::{Ears, Placement};

/// The channels the resampler gives, in FFmpeg's 7.1 order:
/// FL, FR, FC, LFE, BL, BR, SL, SR.
pub const CHANNELS: usize = 8;
/// The channel voices are on, and the bass effects' (LFE).
pub const CENTRE: usize = 2;
pub const BASS: usize = 3;
/// FFmpeg's channel mask for that layout (`AV_CH_LAYOUT_7POINT1`).
pub const LAYOUT_MASK: u64 = FL | FR | FC | LFE | BL | BR | SL | SR;

const FL: u64 = 1 << 0;
const FR: u64 = 1 << 1;
const FC: u64 = 1 << 2;
const LFE: u64 = 1 << 3;
const BL: u64 = 1 << 4;
const BR: u64 = 1 << 5;
const BC: u64 = 1 << 8;
const SL: u64 = 1 << 9;
const SR: u64 = 1 << 10;
/// Each output channel's bit in a source's mask, in output order.
const BITS: [u64; CHANNELS] = [FL, FR, FC, LFE, BL, BR, SL, SR];

/// Each channel's level in FFmpeg's down-mix to stereo. The bass channel is
/// left out: [`super::mix`] adds it.
const DOWNMIX: [f32; CHANNELS] = {
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    [1.0, 1.0, K, 0.0, K, K, K, K]
};
/// Each channel's level through the speakers. All but the centre are at
/// -3 dB against the down-mix, which gives them to one ear only while both
/// hear a speaker: so each is as loud as it was there, and voices stay
/// as clear of the rest.
const GAINS: [f32; CHANNELS] = {
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    [K, K, K, 0.0, 0.5, 0.5, 0.5, 0.5]
};

/// How far away the speakers around a picture are, metres. Only their
/// direction counts there.
const AROUND_DISTANCE: f32 = 2.0;
/// The screen's left and right speakers, as a share of its width from its
/// middle.
const SCREEN_SPREAD: f32 = 0.4;
/// Speakers on each side wall.
const SIDE_SPEAKERS: usize = 3;
/// How far above the eyes of the seats beside them the surround speakers
/// hang, and how far below the ceiling they stay at most, metres.
const SURROUND_ABOVE: f32 = 2.0;
const BELOW_CEILING: f32 = 0.3;
/// The seat where the levels are as in the down-mix, as a share of the way
/// from the front row to the back: where cinemas set their levels.
const REFERENCE_SEAT: f32 = 2.0 / 3.0;
/// How much louder, or quieter, a speaker may get for being nearer, or
/// further, than from the reference seat, before the levels are brought
/// down so that none is louder than in the down-mix.
const MAX_DISTANCE_GAIN: f32 = 2.0;

/// The listener's head and the stage, in one frame of reference: metres,
/// OpenXR axes (X right, Y up, Z back).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: [f32; 3],
    /// Head to the stage's frame.
    pub rotation: Quat,
    pub stage: Stage,
}

impl Default for Listener {
    fn default() -> Self {
        Listener {
            position: [0.0; 3],
            rotation: IDENTITY,
            stage: Stage::Around,
        }
    }
}

/// Where the speakers stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// At their usual angles around the listener, the front ones towards
    /// -Z: the picture.
    Around,
    /// In a cinema.
    Cinema(Cinema),
}

/// A cinema's shape, in its own metres with the screen towards -Z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cinema {
    pub screen_centre: [f32; 3],
    pub screen_width: f32,
    /// The side walls at ±`side_wall_x`, the back wall's z and the
    /// ceiling's y.
    pub side_wall_x: f32,
    pub back_wall_z: f32,
    pub ceiling_y: f32,
    /// The eyes in the front row's and the back row's middle seats.
    pub front_seat: [f32; 3],
    pub back_seat: [f32; 3],
}

impl Cinema {
    /// Where the eyes are in the seats `z` deep, the rows between being in
    /// a straight line.
    fn eyes_at(&self, z: f32) -> [f32; 3] {
        let (f, b) = (self.front_seat, self.back_seat);
        if b[2] <= f[2] {
            // A single row.
            return f;
        }
        let t = ((z - f[2]) / (b[2] - f[2])).clamp(0.0, 1.0);
        lerp(f, b, t)
    }

    /// A surround speaker on a wall at `x`, `z`.
    fn surround(&self, x: f32, z: f32) -> [f32; 3] {
        let y = (self.eyes_at(z)[1] + SURROUND_ABOVE).min(self.ceiling_y - BELOW_CEILING);
        [x, y, z]
    }

    /// The speakers along the `side` (-1 left, 1 right) wall, from a third
    /// of the way back from the screen to a metre from the back wall.
    fn side_wall(&self, side: f32) -> impl Iterator<Item = [f32; 3]> + '_ {
        let start = self.screen_centre[2] + (self.back_wall_z - self.screen_centre[2]) / 3.0;
        let end = self.back_wall_z - 1.0;
        (0..SIDE_SPEAKERS).map(move |i| {
            let z = start + (end - start) * i as f32 / (SIDE_SPEAKERS - 1) as f32;
            self.surround(side * self.side_wall_x, z)
        })
    }

    /// A speaker on the back wall, `x` across.
    fn back_wall(&self, x: f32) -> [f32; 3] {
        self.surround(x, self.back_wall_z)
    }
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// One virtual speaker: the channel it plays, where it stands, and its
/// share of the channel when the channel has several.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Speaker {
    channel: usize,
    position: [f32; 3],
    share: f32,
}

/// Whether a source with channel mask `source` has anything on output
/// channel `ch`: FFmpeg puts a 6.1's back centre on the back pair, and a
/// source without a mask may have anything anywhere.
fn plays(source: u64, ch: usize) -> bool {
    let back_centre = source & BC != 0 && matches!(ch, 4 | 5);
    GAINS[ch] > 0.0 && (source == 0 || source & BITS[ch] != 0 || back_centre)
}

/// Whether the source has both side and back pairs (7.1), or one pair of
/// surrounds (5.1), whichever channels FFmpeg calls them.
fn sides_and_backs(source: u64) -> bool {
    source & (SL | SR) != 0 && source & (BL | BR | BC) != 0
}

/// The speakers for a source with channel mask `source` on `stage`, for a
/// listener at `position`.
fn speakers(stage: &Stage, source: u64, position: [f32; 3]) -> Vec<Speaker> {
    let mut out = Vec::new();
    let mut add = |channel: usize, positions: &[[f32; 3]]| {
        if plays(source, channel) {
            let share = 1.0 / positions.len() as f32;
            out.extend(positions.iter().map(|&position| Speaker {
                channel,
                position,
                share,
            }));
        }
    };
    match stage {
        Stage::Around => {
            // 5.1 puts its pair of surrounds at ±110° whether FFmpeg calls
            // them side or back channels; 7.1 has sides at ±100° and backs
            // at ±145°.
            let (side, back) = if sides_and_backs(source) {
                (100.0, 145.0)
            } else {
                (110.0, 110.0)
            };
            let angles: [f32; CHANNELS] = [30.0, -30.0, 0.0, 0.0, back, -back, side, -side];
            for (ch, deg) in angles.into_iter().enumerate() {
                let (sin, cos) = deg.to_radians().sin_cos();
                let at = [
                    position[0] - sin * AROUND_DISTANCE,
                    position[1],
                    position[2] - cos * AROUND_DISTANCE,
                ];
                add(ch, &[at]);
            }
        }
        Stage::Cinema(c) => {
            let [x, y, z] = c.screen_centre;
            let spread = c.screen_width * SCREEN_SPREAD;
            add(0, &[[x - spread, y, z]]);
            add(1, &[[x + spread, y, z]]);
            add(2, &[[x, y, z]]);
            let half = c.side_wall_x / 2.0;
            for (side, (back_ch, side_ch)) in [(-1.0, (4, 6)), (1.0, (5, 7))] {
                let wall: Vec<[f32; 3]> = c.side_wall(side).collect();
                if sides_and_backs(source) {
                    // 7.1: the sides along the walls, the backs across the
                    // back wall's half.
                    add(side_ch, &wall);
                    add(
                        back_ch,
                        &[
                            c.back_wall(side * half * 0.5),
                            c.back_wall(side * half * 1.5),
                        ],
                    );
                } else {
                    // 5.1: one surround channel each side, along the wall
                    // and round the back wall's half.
                    let mut all = wall;
                    all.push(c.back_wall(side * half));
                    add(side_ch, &all);
                    add(back_ch, &all);
                }
            }
        }
    }
    out
}

/// How each speaker sits for the listener's head.
///
/// In a cinema a nearer speaker is louder than a further one (1 / distance),
/// against the reference seat; then all are scaled together so the sound as
/// a whole is as loud as at the reference seat. A seat changes the balance,
/// not how loud the sound is: the front row hears the screen louder than the
/// surrounds, the back row the other way round.
fn placements(speakers: &[Speaker], listener: &Listener) -> Vec<Placement> {
    let reference = match listener.stage {
        Stage::Cinema(c) => Some(lerp(c.front_seat, c.back_seat, REFERENCE_SEAT)),
        Stage::Around => None,
    };
    let ways: Vec<([f32; 3], f32)> = speakers
        .iter()
        .map(|s| {
            let to = sub(s.position, listener.position);
            let distance = length(to).max(0.1);
            let direction = rotate_inverse(listener.rotation, to.map(|c| c / distance));
            let near = reference.map_or(1.0, |r| {
                (length(sub(s.position, r)) / distance)
                    .clamp(1.0 / MAX_DISTANCE_GAIN, MAX_DISTANCE_GAIN)
            });
            (direction, near)
        })
        .collect();
    let scale = loudness_scale(speakers.iter().zip(&ways).map(|(s, &(_, near))| (s, near)));
    speakers
        .iter()
        .zip(ways)
        .map(|(s, (direction, near))| Placement {
            direction,
            gain: GAINS[s.channel] * s.share * near * scale,
        })
        .collect()
}

/// What to scale every speaker by so the channels together carry as much
/// power as at the reference seat, given each speaker's `near` gain. A
/// channel's speakers play the same sound, so their gains add; different
/// channels' powers add.
fn loudness_scale<'a>(speakers: impl Iterator<Item = (&'a Speaker, f32)>) -> f32 {
    let mut amplitude = [None::<f32>; CHANNELS];
    for (s, near) in speakers {
        *amplitude[s.channel].get_or_insert(0.0) += s.share * near;
    }
    let (mut here, mut reference) = (0.0, 0.0);
    for (ch, a) in amplitude.iter().enumerate() {
        if let Some(a) = a {
            here += (GAINS[ch] * a).powi(2);
            reference += GAINS[ch].powi(2);
        }
    }
    if here > 0.0 {
        (reference / here).sqrt()
    } else {
        1.0
    }
}

/// Mixes interleaved [`CHANNELS`]-channel frames, each channel times its one
/// of `gains`, down to interleaved stereo as FFmpeg's resampler does by
/// default: the centre and the surrounds at -3 dB, the LFE left out.
pub fn downmix(frames: &[f32], gains: &[f32; CHANNELS]) -> Vec<f32> {
    let k: [f32; CHANNELS] = std::array::from_fn(|ch| DOWNMIX[ch] * gains[ch]);
    frames
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .flat_map(|&[fl, fr, fc, _lfe, bl, br, sl, sr]| {
            let centre = k[2] * fc;
            [
                k[0] * fl + centre + k[4] * bl + k[6] * sl,
                k[1] * fr + centre + k[5] * br + k[7] * sr,
            ]
        })
        .collect()
}

/// Gives real speakers interleaved [`CHANNELS`]-channel frames, from a source
/// with the channels in `source`, for `speakers` of them. In 7.1, a source
/// with one pair of surrounds has it at the sides, where 5.1's belong. In
/// 5.1, the only pair is in the place of the back ones and 7.1's two share
/// it, and the last two channels stay silent.
pub fn place(frames: &mut [f32], source: u64, speakers: usize) {
    let (sides, backs) = (source & (SL | SR) != 0, source & (BL | BR | BC) != 0);
    // As loud as either was.
    let share = if sides && backs {
        std::f32::consts::FRAC_1_SQRT_2
    } else {
        1.0
    };
    for f in frames.as_chunks_mut::<CHANNELS>().0 {
        let [.., bl, br, sl, sr] = f;
        if speakers < CHANNELS {
            (*bl, *br) = ((*bl + *sl) * share, (*br + *sr) * share);
            (*sl, *sr) = (0.0, 0.0);
        } else if backs && !sides {
            (*sl, *sr) = (*bl, *br);
            (*bl, *br) = (0.0, 0.0);
        }
    }
}

/// Goes from one way of playing some interleaved stereo to another over its
/// length, as a jump would click.
pub fn blend(from: &[f32], mut to: Vec<f32>) -> Vec<f32> {
    let frames = to.len() / 2;
    for (i, (t, f)) in to.iter_mut().zip(from).enumerate() {
        *t = f + (*t - f) * (i / 2 + 1) as f32 / frames as f32;
    }
    to
}

/// Renders interleaved [`CHANNELS`]-channel frames to interleaved stereo.
#[derive(Default)]
pub struct Virtualizer {
    ears: Ears,
    /// The speakers' channels and placements as last rendered, `None` until
    /// the first render.
    last: Option<(Vec<usize>, Vec<Placement>)>,
    channel: Vec<f32>,
}

impl Virtualizer {
    /// Forgets the sound so far, as after a skip.
    pub fn reset(&mut self) {
        self.ears.reset();
        self.last = None;
    }

    /// Renders `frames`, interleaved in the order of [`CHANNELS`], from a
    /// source with FFmpeg channel mask `source` (0 if it has none), for
    /// `listener`, each channel times its one of `gains`. The speakers move
    /// smoothly from where the last call left them; when the stage changed
    /// what speakers there are, the new ones blend in over the old.
    pub fn render(
        &mut self,
        frames: &[f32],
        source: u64,
        listener: &Listener,
        gains: &[f32; CHANNELS],
    ) -> Vec<f32> {
        let speakers = speakers(&listener.stage, source, listener.position);
        let channels: Vec<usize> = speakers.iter().map(|s| s.channel).collect();
        let mut to = placements(&speakers, listener);
        for (p, s) in to.iter_mut().zip(&speakers) {
            p.gain *= gains[s.channel];
        }
        let frames = frames.as_chunks::<CHANNELS>().0;
        let out = match self.last.take() {
            Some((last, from)) if last == channels => self.play(frames, &channels, &from, &to),
            last => {
                let before = last.map(|(last, from)| self.play(frames, &last, &from, &from));
                self.ears.reset();
                let now = self.play(frames, &channels, &to, &to);
                match before {
                    Some(before) => blend(&before, now),
                    None => now,
                }
            }
        };
        self.last = Some((channels, to));
        out
    }

    /// Plays each of `channels` from its speaker, moving `from` there `to`
    /// here.
    fn play(
        &mut self,
        frames: &[[f32; CHANNELS]],
        channels: &[usize],
        from: &[Placement],
        to: &[Placement],
    ) -> Vec<f32> {
        let mut out = vec![0.0; frames.len() * 2];
        for (i, &ch) in channels.iter().enumerate() {
            self.channel.clear();
            self.channel.extend(frames.iter().map(|f| f[ch]));
            self.ears.add(i, &self.channel, from[i], to[i], &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::ambisonic::yaw;

    const RATE: u32 = 48_000;
    const FIVE_ONE: u64 = FL | FR | FC | LFE | SL | SR;
    const EVEN: [f32; CHANNELS] = [1.0; CHANNELS];

    #[test]
    fn real_speakers_get_every_channel_where_it_belongs() {
        let placed = |mut f: [f32; CHANNELS], source, speakers| {
            place(&mut f, source, speakers);
            f
        };
        const FRONT: u64 = FL | FR | FC | LFE;
        let all = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        assert_eq!(placed(all, LAYOUT_MASK, 8), all);
        // 5.1 with its surrounds named as at the back, or at the sides.
        let back = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 0.0, 0.0];
        let side = [1.0, 2.0, 3.0, 4.0, 0.0, 0.0, 5.0, 6.0];
        for (f, source) in [(back, FRONT | BL | BR), (side, FRONT | SL | SR)] {
            assert_eq!(placed(f, source, 8), side);
            assert_eq!(placed(f, source, 6), back);
        }
        let shared = placed(all, LAYOUT_MASK, 6);
        assert_eq!(shared[..4], all[..4]);
        assert!((shared[4] - 12.0 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
        assert_eq!(shared[6..], [0.0, 0.0]);
    }

    /// The classic room's shape.
    const CLASSIC: Cinema = Cinema {
        screen_centre: [0.0, 0.15, -11.3],
        screen_width: 12.6,
        side_wall_x: 6.57,
        back_wall_z: 10.1,
        ceiling_y: 5.33,
        front_seat: [0.0, -1.55, -4.6],
        back_seat: [0.0, 3.05, 8.05],
    };

    fn around(rotation: Quat) -> Listener {
        Listener {
            rotation,
            ..Listener::default()
        }
    }

    fn in_cinema(seat: [f32; 3]) -> Listener {
        Listener {
            position: seat,
            rotation: IDENTITY,
            stage: Stage::Cinema(CLASSIC),
        }
    }

    /// `seconds` of a 1 kHz tone on channel `ch` alone.
    fn tone(ch: usize, seconds: f32) -> Vec<f32> {
        let n = (RATE as f32 * seconds) as usize;
        let mut v = vec![0.0; n * CHANNELS];
        for i in 0..n {
            v[i * CHANNELS + ch] = (i as f32 * 1000.0 * std::f32::consts::TAU / RATE as f32).sin();
        }
        v
    }

    /// Root-mean-square level of each ear, after the first 10 ms.
    fn levels(stereo: &[f32]) -> (f32, f32) {
        let frames = &stereo.as_chunks::<2>().0[480..];
        let rms = |e: usize| {
            (frames.iter().map(|f| f[e] * f[e]).sum::<f32>() / frames.len() as f32).sqrt()
        };
        (rms(0), rms(1))
    }

    fn render(ch: usize, listener: Listener) -> (f32, f32) {
        let mut v = Virtualizer::default();
        levels(&v.render(&tone(ch, 0.1), FIVE_ONE, &listener, &EVEN))
    }

    /// The front-left speaker's angle left of straight ahead, degrees, and
    /// its gain, for `listener`.
    fn front_left(listener: &Listener) -> (f32, f32) {
        let s = speakers(&listener.stage, FIVE_ONE, listener.position);
        let p = placements(&s, listener)[0];
        let [x, _, z] = p.direction;
        ((-x).atan2(-z).to_degrees(), p.gain)
    }

    #[test]
    fn centre_is_centred() {
        let (l, r) = render(2, around(IDENTITY));
        assert!((l - r).abs() < 1e-4, "{l} {r}");
    }

    #[test]
    fn front_left_is_louder_left() {
        let (l, r) = render(0, around(IDENTITY));
        assert!(l > r * 1.1, "{l} {r}");
    }

    #[test]
    fn turning_left_brings_front_left_to_the_middle() {
        let (l, r) = render(0, around(yaw(30f32.to_radians())));
        assert!((l - r).abs() < 1e-3, "{l} {r}");
    }

    #[test]
    fn turning_moves_front_and_back_apart() {
        // Head turned 90° left: the centre is now on the right, and the
        // left surround (110° left) just left of straight ahead.
        let turned = around(yaw(90f32.to_radians()));
        let (l, r) = render(2, turned);
        assert!(r > l * 1.5, "centre {l} {r}");
        let (l, r) = render(6, turned);
        assert!(l > r, "left surround {l} {r}");
    }

    #[test]
    fn the_bass_channel_has_no_speaker() {
        assert_eq!(render(3, around(IDENTITY)), (0.0, 0.0));
    }

    #[test]
    fn each_channel_is_as_loud_as_in_the_downmix() {
        // Both ears' power together, within 2 dB.
        let power = |(l, r): (f32, f32)| 10.0 * (l * l + r * r).log10();
        for ch in [0, 2, 6] {
            let down = power(levels(&downmix(&tone(ch, 0.1), &EVEN)));
            let placed = power(render(ch, around(IDENTITY)));
            assert!((placed - down).abs() < 2.0, "{ch}: {placed} {down}");
        }
    }

    #[test]
    fn around_places_sides_and_backs_apart_for_seven_one() {
        let angle = |source: u64, ch: usize| {
            let s = speakers(&Stage::Around, source, [0.0; 3]);
            let p = s.iter().find(|s| s.channel == ch).unwrap().position;
            (-p[0]).atan2(-p[2]).to_degrees().abs().round()
        };
        assert_eq!(
            (angle(LAYOUT_MASK, 6), angle(LAYOUT_MASK, 4)),
            (100.0, 145.0)
        );
        assert_eq!(angle(FIVE_ONE, 6), 110.0);
        assert_eq!(angle(FL | FR | FC | LFE | BL | BR, 4), 110.0);
    }

    #[test]
    fn only_the_source_channels_get_speakers() {
        let s = speakers(&Stage::Cinema(CLASSIC), FIVE_ONE, CLASSIC.front_seat);
        assert!(
            s.iter()
                .all(|s| s.channel != 3 && s.channel != 4 && s.channel != 5)
        );
        // Each 5.1 surround: three along the wall and one on the back wall.
        assert_eq!(s.iter().filter(|s| s.channel == 6).count(), 4);
    }

    #[test]
    fn the_front_row_hears_the_screen_wider_than_the_back() {
        let (front, _) = front_left(&in_cinema(CLASSIC.front_seat));
        let (back, _) = front_left(&in_cinema(CLASSIC.back_seat));
        assert!(front > 30.0 && back < 20.0, "{front} {back}");
    }

    #[test]
    fn the_front_row_hears_the_screen_louder_against_the_surrounds() {
        // The front left speaker's gain over the left surround's speakers'
        // gains together.
        let balance = |seat| {
            let l = in_cinema(seat);
            let s = speakers(&l.stage, FIVE_ONE, seat);
            let p = placements(&s, &l);
            let surround: f32 = s
                .iter()
                .zip(&p)
                .filter(|(s, _)| s.channel == 6)
                .map(|(_, p)| p.gain)
                .sum();
            p[0].gain / surround
        };
        let (front, back) = (balance(CLASSIC.front_seat), balance(CLASSIC.back_seat));
        // At least 6 dB more screen, against the surrounds, in the front row.
        assert!(front > back * 2.0, "{front} {back}");
    }

    #[test]
    fn the_reference_seat_hears_the_levels_as_they_are() {
        let seat = lerp(CLASSIC.front_seat, CLASSIC.back_seat, REFERENCE_SEAT);
        let (_, gain) = front_left(&in_cinema(seat));
        assert!((gain - GAINS[0]).abs() < 1e-4, "{gain}");
    }

    #[test]
    fn every_seat_is_as_loud_as_the_reference_seat() {
        // The channels' powers, each channel's speakers' gains added: the
        // same everywhere, and the same as in the down-mix.
        let next_to_the_screen = [0.0, 0.15, -11.0];
        let next_to_a_wall = [6.0, 2.0, 5.0];
        let downmix: f32 = [0, 1, 2, 4, 5, 6, 7].map(|c| GAINS[c].powi(2)).iter().sum();
        for seat in [
            CLASSIC.front_seat,
            CLASSIC.back_seat,
            next_to_the_screen,
            next_to_a_wall,
        ] {
            let l = in_cinema(seat);
            let s = speakers(&l.stage, LAYOUT_MASK, seat);
            let mut amplitude = [0.0f32; CHANNELS];
            for (s, p) in s.iter().zip(placements(&s, &l)) {
                amplitude[s.channel] += p.gain;
            }
            let power: f32 = amplitude.iter().map(|a| a * a).sum();
            assert!((power - downmix).abs() < 1e-3, "{seat:?} {power} {downmix}");
        }
    }

    #[test]
    fn a_room_with_one_row_places_every_speaker() {
        // The Den's shape.
        let den = Cinema {
            screen_centre: [0.0, 0.22, -3.73],
            screen_width: 3.0,
            side_wall_x: 3.3,
            back_wall_z: 2.2,
            ceiling_y: 1.68,
            front_seat: [0.0; 3],
            back_seat: [0.0; 3],
        };
        let listener = Listener {
            stage: Stage::Cinema(den),
            ..Listener::default()
        };
        let speakers = speakers(&listener.stage, LAYOUT_MASK, [0.0; 3]);
        for (s, p) in speakers.iter().zip(placements(&speakers, &listener)) {
            assert!((length(p.direction) - 1.0).abs() < 1e-3, "{s:?} {p:?}");
            assert!((p.gain - GAINS[s.channel] * s.share).abs() < 1e-4, "{p:?}");
        }
    }

    #[test]
    fn the_surrounds_hang_above_the_seats_and_below_the_ceiling() {
        for seat in [CLASSIC.front_seat, CLASSIC.back_seat] {
            for s in speakers(&Stage::Cinema(CLASSIC), LAYOUT_MASK, seat) {
                if s.channel >= 4 {
                    let eyes = CLASSIC.eyes_at(s.position[2])[1];
                    assert!(s.position[1] > eyes + 1.0, "{s:?}");
                    assert!(s.position[1] < CLASSIC.ceiling_y, "{s:?}");
                }
            }
        }
    }

    #[test]
    fn moving_seat_glides_without_starting_again() {
        // From the front row to the back in one chunk: the sound carries
        // on, no step much bigger than the tone's own.
        let mut v = Virtualizer::default();
        let input = tone(2, 0.04);
        let half = input.len() / 2;
        let (front, back) = (in_cinema(CLASSIC.front_seat), in_cinema(CLASSIC.back_seat));
        let mut out = v.render(&input[..half], FIVE_ONE, &front, &EVEN);
        out.extend(v.render(&input[half..], FIVE_ONE, &back, &EVEN));
        let steepest = out
            .as_chunks::<2>()
            .0
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).abs().max((w[1][1] - w[0][1]).abs()))
            .fold(0.0, f32::max);
        assert!(steepest < 0.3, "{steepest}");
    }
}
