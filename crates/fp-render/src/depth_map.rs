//! 3D from a flat 2D video (`depth3d.rs`), on the CPU: a depth model's raw
//! output made steady and moved along with the picture ([`Scene`]), then where
//! in the picture each eye reads every point from ([`shifts`]).

use std::sync::Arc;

/// The size of the pictures the model takes and of the depth it gives.
pub(crate) const WIDTH: usize = 512;
pub(crate) const HEIGHT: usize = 288;
/// The size of the shifts: finer along a row, as what is near covers what is
/// behind it with a sharp edge.
pub(crate) const SHIFTS_WIDTH: usize = 2 * WIDTH;
pub(crate) const SHIFTS_HEIGHT: usize = HEIGHT;

/// The most the farthest things may be apart, metres: a little less than a
/// viewer's eyes are, which must never turn outwards.
const FAR_APART: f32 = 0.06;
/// At a strength of 1, how far the nearest things stand out, as the angle the
/// eyes turn in to them from the screen, degrees.
const NEAR_DEGREES: f32 = 1.6;
/// The most they may, a share of the picture's width.
const NEAR_MOST: f32 = 0.035;

/// How far apart the eyes' pictures of the nearest and of the farthest things
/// are, as shares of the picture's width: crossed, in front of the screen,
/// and not, behind it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Apart {
    pub near: f32,
    pub far: f32,
}

impl Apart {
    /// For a picture `width` metres wide seen from `distance` metres. The
    /// farther the screen, the more its near things must be apart to look as
    /// deep, which the eyes' own distance says nothing of.
    pub fn new(strength: f32, width: f32, distance: f32) -> Apart {
        let width = width.max(0.1);
        let near = distance * (NEAR_DEGREES * strength).to_radians().tan();
        Apart {
            near: (near / width).min(NEAR_MOST),
            far: (0.1 * strength).min(FAR_APART) / width,
        }
    }

    /// Whether shifts made for `self` do for `other`.
    pub fn close_to(self, other: Apart) -> bool {
        let (a, b) = (self.near + self.far, other.near + other.far);
        (a - b).abs() <= 0.06 * b
    }
}

/// A frame's picture as cuts and movement are found in it: its brightness, 0
/// to 1, at [`WIDTH`], a half, a quarter and an eighth of it.
pub(crate) struct Look {
    levels: [Vec<f32>; 4],
}

/// The points a picture's movement is measured at, across and down.
const MOVES: (usize, usize) = (64, 36);
/// How far a frame's things may have moved, points of the smallest level.
const REACH: isize = 5;

impl Look {
    pub fn new(rgba: &[u8]) -> Look {
        let luma: Vec<f32> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]))
                    / 255.0
            })
            .collect();
        let a = blur3(&luma);
        let b = halved(&a, WIDTH);
        let c = halved(&b, WIDTH / 2);
        let d = halved(&c, WIDTH / 4);
        Look {
            levels: [a, b, c, d],
        }
    }

    /// Whether `next` shows another scene. Both a mean change and how alike
    /// what is left are count: a flash changes much and stays alike, and a
    /// cut from one dark room to another changes little.
    pub fn cut_to(&self, next: &Look) -> bool {
        let (a, b) = (&self.levels[3], &next.levels[3]);
        let n = a.len() as f32;
        let mean = |v: &[f32]| v.iter().sum::<f32>() / n;
        let (ma, mb) = (mean(a), mean(b));
        let (mut change, mut ab, mut aa, mut bb) = (0.0, 0.0, 1e-6, 1e-6);
        for (x, y) in a.iter().zip(b) {
            change += (x - y).abs();
            let (x, y) = (x - ma, y - mb);
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        let (change, alike) = (change / n, ab / f32::sqrt(aa * bb));
        (change > 0.02 && alike < 0.5) || (change > 0.12 && alike < 0.75)
    }

    /// For [`MOVES`] points of this picture, where each was in `before`: how
    /// much further along and down, in points of the depth.
    fn moved_from(&self, before: &Look) -> Vec<[i32; 2]> {
        let coarse = self.matches::<5>(before, 3, REACH, (MOVES.0 / 2, MOVES.1 / 2), |_, _| [0, 0]);
        let near = |x: usize, y: usize| coarse[(y / 2) * (MOVES.0 / 2) + x / 2].map(|c| c * 2);
        let finer = self.matches::<5>(before, 2, 1, MOVES, near);
        let near = |x: usize, y: usize| finer[y * MOVES.0 + x].map(|c| c * 2);
        let fine = self.matches::<7>(before, 1, 1, MOVES, near);
        fine.iter().map(|v| v.map(|c| c as i32 * 2)).collect()
    }

    /// Where the squares of `SIDE` points round a `grid` of points of `level`
    /// were in `before`, looked for up to `reach` points from `start`.
    fn matches<const SIDE: usize>(
        &self,
        before: &Look,
        level: usize,
        reach: isize,
        grid: (usize, usize),
        start: impl Fn(usize, usize) -> [isize; 2],
    ) -> Vec<[isize; 2]> {
        let (now, was) = (&self.levels[level], &before.levels[level]);
        let (w, h) = (WIDTH >> level, HEIGHT >> level);
        let mut found = Vec::with_capacity(grid.0 * grid.1);
        for gy in 0..grid.1 {
            for gx in 0..grid.0 {
                let corner = |g: usize, of: usize, size: usize| {
                    ((g * 2 + 1) * size / (of * 2))
                        .saturating_sub(SIDE / 2)
                        .min(size - SIDE)
                };
                let at = (corner(gx, grid.0, w), corner(gy, grid.1, h));
                found.push(best_match::<SIDE>(
                    now,
                    was,
                    (w, h),
                    at,
                    reach,
                    start(gx, gy),
                ));
            }
        }
        middles(&found, grid)
    }
}

/// `v`, `w` points a row, at half the size.
fn halved(v: &[f32], w: usize) -> Vec<f32> {
    let (half, rows) = (w / 2, v.len() / w / 2);
    let mut out = vec![0.0; half * rows];
    for (y, row) in out.chunks_exact_mut(half).enumerate() {
        let (a, b) = v[2 * y * w..][..2 * w].split_at(w);
        for ((o, a), b) in row
            .iter_mut()
            .zip(a.as_chunks::<2>().0)
            .zip(b.as_chunks::<2>().0)
        {
            *o = 0.25 * (a[0] + a[1] + b[0] + b[1]);
        }
    }
    out
}

/// The move, from `start` and up to `reach` points off it, after which the
/// square of `SIDE` points at `x`, `y` in `now` looks most as it did in `was`.
fn best_match<const SIDE: usize>(
    now: &[f32],
    was: &[f32],
    (w, h): (usize, usize),
    (x, y): (usize, usize),
    reach: isize,
    start: [isize; 2],
) -> [isize; 2] {
    let mut square = [[0.0; SIDE]; SIDE];
    for (n, row) in square.iter_mut().enumerate() {
        row.copy_from_slice(&now[(y + n) * w + x..][..SIDE]);
    }
    let differs = |[dx, dy]: [isize; 2]| {
        let (Some(x), Some(y)) = (x.checked_add_signed(dx), y.checked_add_signed(dy)) else {
            return f32::INFINITY;
        };
        if x + SIDE > w || y + SIDE > h {
            return f32::INFINITY;
        }
        let mut by_column = [0.0; SIDE];
        for (n, row) in square.iter().enumerate() {
            let was = &was[(y + n) * w + x..][..SIDE];
            for ((sum, a), b) in by_column.iter_mut().zip(row).zip(was) {
                *sum += (a - b).abs();
            }
        }
        // What has nothing to tell it by stays put.
        let far = (dx.abs() + dy.abs()) as f32;
        by_column.iter().sum::<f32>() + far * 0.0015 * (SIDE * SIDE) as f32
    };
    let mut best = (differs([0, 0]), [0, 0]);
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let to = [start[0] + dx, start[1] + dy];
            let d = differs(to);
            if d < best.0 {
                best = (d, to);
            }
        }
    }
    best.1
}

/// Each move of the grid the middle one of it and its neighbours, along and
/// down.
fn middles(moves: &[[isize; 2]], (w, h): (usize, usize)) -> Vec<[isize; 2]> {
    let mut out = moves.to_vec();
    for y in 0..h {
        for x in 0..w {
            let mut near = [[0isize; 9]; 2];
            for i in 0..9 {
                let (nx, ny) = ((x + i % 3).clamp(1, w) - 1, (y + i / 3).clamp(1, h) - 1);
                let v = moves[ny * w + nx];
                (near[0][i], near[1][i]) = (v[0], v[1]);
            }
            out[y * w + x] = near.map(|mut c| *c.select_nth_unstable(4).1);
        }
    }
    out
}

/// `v` of the picture before as it lies in this one, which moved by `moves`.
fn moved(v: &[f32], moves: &[[i32; 2]]) -> Vec<f32> {
    let (across, down) = MOVES;
    let (step_x, step_y) = (WIDTH / across, HEIGHT / down);
    let mut out = vec![0.0; v.len()];
    for (y, row) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        let p = ((y as f32 + 0.5) / step_y as f32 - 0.5).clamp(0.0, (down - 1) as f32);
        let gy = (p as usize).min(down - 2);
        let fy = p - gy as f32;
        let at = |gx: usize| {
            let gx = gx.min(across - 1);
            let (a, b) = (moves[gy * across + gx], moves[(gy + 1) * across + gx]);
            [0, 1].map(|c| a[c] as f32 + (b[c] - a[c]) as f32 * fy)
        };
        // From the middle of one of the grid's squares to that of the next.
        let mut left = at(0);
        for part in 0..=across {
            let (from, to) = (
                (part * step_x).saturating_sub(step_x / 2),
                (part * step_x + step_x / 2).min(WIDTH),
            );
            let right = at(part);
            let (whole, y0) = (left[0] as isize, y as isize + left[1] as isize);
            let x0 = from as isize + whole;
            if left == right
                && left.iter().all(|m| m.fract() == 0.0)
                && x0 >= 0
                && x0 as usize + (to - from) <= WIDTH
                && (0..HEIGHT as isize).contains(&y0)
            {
                let at = y0 as usize * WIDTH + x0 as usize;
                row[from..to].copy_from_slice(&v[at..][..to - from]);
                left = right;
                continue;
            }
            for (n, o) in row[from..to].iter_mut().enumerate() {
                let fx = (n as f32 + 0.5) / step_x as f32;
                let px = (from + n) as f32 + left[0] + (right[0] - left[0]) * fx;
                let py = y as f32 + left[1] + (right[1] - left[1]) * fx;
                let px = px.clamp(0.0, WIDTH as f32 - 1.001);
                let py = py.clamp(0.0, HEIGHT as f32 - 1.001);
                let (ix, iy) = (px as usize, py as usize);
                let (tx, ty) = (px - ix as f32, py - iy as f32);
                let [a, b] = [iy, iy + 1].map(|r| &v[r * WIDTH + ix..][..2]);
                let top = a[0] + (a[1] - a[0]) * tx;
                let low = b[0] + (b[1] - b[0]) * tx;
                *o = top + (low - top) * ty;
            }
            left = right;
        }
    }
    out
}

/// A scene's depth, steadied from one of the model's answers to the next and
/// moved along with the picture in between.
#[derive(Default)]
pub(crate) struct Scene {
    /// The farthest and nearest raw values, followed slowly.
    range: Option<(f32, f32)>,
    held: Option<Held>,
}

/// The depth of the last picture the model answered for.
struct Held {
    look: Arc<Look>,
    depth: Vec<f32>,
    pts: f64,
}

/// How fast the range follows, and how fast the depth of a thing does whose
/// look stays, seconds.
const RANGE_SECS: f32 = 0.6;
const STILL_SECS: f32 = 0.15;
/// A point whose brightness changed this much, though it was moved along,
/// shows something else.
const MOVED: f32 = 0.08;

impl Scene {
    /// Takes in the model's `raw` answer for `look`, the frame at `pts`.
    pub fn learn(&mut self, raw: &[f32], look: &Arc<Look>, pts: f64) {
        let last = self.held.take();
        let dt = last
            .as_ref()
            .map_or(0.0, |h| ((pts - h.pts).abs() as f32).max(0.01));
        let (mut lo, mut hi) = ends(raw);
        if last.is_some()
            && let Some((was_lo, was_hi)) = self.range
        {
            let k = 1.0 - (-dt / RANGE_SECS).exp();
            lo = was_lo + (lo - was_lo) * k;
            hi = was_hi + (hi - was_hi) * k;
        }
        self.range = Some((lo, hi));
        // A scene all about as far away isn't stretched to the full depth.
        let span = (hi - lo).max(0.4 * hi).max(1e-6);
        let mut depth: Vec<f32> = raw
            .iter()
            .map(|v| ((v - lo) / span).clamp(0.0, 1.0))
            .collect();
        if let Some(h) = &last {
            let moves = look.moved_from(&h.look);
            let was = moved(&h.depth, &moves);
            let looked = moved(&h.look.levels[0], &moves);
            let still = 1.0 - (-dt / STILL_SECS).exp();
            for (((d, was), now), before) in
                depth.iter_mut().zip(&was).zip(&look.levels[0]).zip(&looked)
            {
                let other = ((now - before).abs() / MOVED).min(1.0);
                let k = still + (1.0 - still) * other * other;
                *d = was + (*d - was) * k;
            }
        }
        self.held = Some(Held {
            look: look.clone(),
            depth,
            pts,
        });
    }

    /// The depth, 0 (far) to 1 (near), of the scene's frame `look`, once
    /// there is any.
    pub fn depth(&self, look: &Arc<Look>) -> Option<Vec<f32>> {
        let h = self.held.as_ref()?;
        if Arc::ptr_eq(look, &h.look) {
            return Some(h.depth.clone());
        }
        Some(moved(&h.depth, &look.moved_from(&h.look)))
    }
}

/// The values 2% from either end of `raw`.
fn ends(raw: &[f32]) -> (f32, f32) {
    let mut some: Vec<f32> = raw
        .iter()
        .copied()
        .step_by(7)
        .filter(|v| v.is_finite())
        .collect();
    if some.is_empty() {
        return (0.0, 1.0);
    }
    let n = some.len();
    let (a, b) = (n * 2 / 100, n - 1 - n * 2 / 100);
    let lo = *some.select_nth_unstable_by(a, f32::total_cmp).1;
    let hi = *some.select_nth_unstable_by(b, f32::total_cmp).1;
    (lo, hi)
}

/// `v`, [`WIDTH`] points a row, with `of` its rows and then its columns
/// worked out from each point and its two neighbours.
fn threes(v: &[f32], of: impl Fn(f32, f32, f32) -> f32) -> Vec<f32> {
    let mut across = vec![0.0; v.len()];
    let (outs, ins) = (across.as_chunks_mut::<WIDTH>().0, v.as_chunks::<WIDTH>().0);
    for (out, row) in outs.iter_mut().zip(ins) {
        for (x, o) in out.iter_mut().enumerate() {
            *o = of(
                row[x.saturating_sub(1)],
                row[x],
                row[(x + 1).min(WIDTH - 1)],
            );
        }
    }
    let rows = v.len() / WIDTH;
    let mut out = vec![0.0; v.len()];
    for (y, row) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
        let row_at = |y: usize| &across[y * WIDTH..][..WIDTH];
        let (a, b, c) = (
            row_at(y.saturating_sub(1)),
            row_at(y),
            row_at((y + 1).min(rows - 1)),
        );
        for (((o, a), b), c) in row.iter_mut().zip(a).zip(b).zip(c) {
            *o = of(*a, *b, *c);
        }
    }
    out
}

fn blur3(v: &[f32]) -> Vec<f32> {
    threes(v, |a, b, c| (a + b + c) / 3.0)
}

/// `depth` with what is near a little larger, its edges as soft as before.
///
/// The model draws an edge as a slope across the outline, and what lies on
/// the slope is stretched in one eye. Moved outwards, that is the background
/// beside a person and not their hair.
pub(crate) fn grow(depth: &[f32]) -> Vec<f32> {
    let max = |a: f32, b: f32, c: f32| a.max(b).max(c);
    blur3(&threes(&threes(depth, max), max))
}

/// Threads the shifts are worked out on.
const THREADS: usize = 2;

/// For each point of each eye's picture, how far along the row to read the
/// flat picture, as a share of its width: left eye then right, packed as two
/// 16-bit floats.
pub(crate) fn shifts(depth: &[f32], apart: Apart) -> Vec<u32> {
    let all = apart.near + apart.far;
    let on_screen = apart.far / all.max(1e-9);
    let scale = all * SHIFTS_WIDTH as f32 * 0.5;
    let mut out = vec![0u32; SHIFTS_WIDTH * SHIFTS_HEIGHT];
    let rows = SHIFTS_HEIGHT.div_ceil(THREADS);
    let band = |first: usize, band: &mut [u32]| {
        let mut line = vec![0.0; SHIFTS_WIDTH];
        let mut eyes = [vec![0.0; SHIFTS_WIDTH], vec![0.0; SHIFTS_WIDTH]];
        let mut nearest = vec![0.0; SHIFTS_WIDTH];
        let rows = band.as_chunks_mut::<SHIFTS_WIDTH>().0;
        for (n, row) in rows.iter_mut().enumerate() {
            enlarged(&depth[(first + n) * WIDTH..][..WIDTH], &mut line);
            for (eye, sign) in eyes.iter_mut().zip([1.0, -1.0]) {
                seen_row(&line, on_screen, sign * scale, eye, &mut nearest);
            }
            for ((o, l), r) in row.iter_mut().zip(&eyes[0]).zip(&eyes[1]) {
                let share = |v: f32| u32::from(half(v / SHIFTS_WIDTH as f32));
                *o = share(*l) | share(*r) << 16;
            }
        }
    };
    std::thread::scope(|s| {
        let mut bands = out.chunks_mut(rows * SHIFTS_WIDTH).enumerate();
        let first = bands.next();
        for (part, rest) in bands {
            let band = &band;
            s.spawn(move || band(part * rows, rest));
        }
        if let Some((_, rest)) = first {
            band(0, rest);
        }
    });
    out
}

/// A row of the depth at twice the points.
fn enlarged(row: &[f32], out: &mut [f32]) {
    let ends = [row[0], row[WIDTH - 1]];
    for (n, two) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let before = if n > 0 { row[n - 1] } else { ends[0] };
        let after = row.get(n + 1).copied().unwrap_or(ends[1]);
        *two = [before, after].map(|beside| 0.75 * row[n] + 0.25 * beside);
    }
}

/// The share of the picture's width at either side over which its depth
/// fades, so that neither eye looks past the picture, for each point the
/// farthest things of the sides are moved by. Fading faster shows as the sides
/// being squeezed.
const SIDES: f32 = 12.0;

/// Where one eye reads each point of a row whose depths are `depth`, which
/// it sees `scale` points along per unit of depth off the screen's: the
/// nearest of what lands there. What comes into view beside something near
/// is the edge between them, stretched: nothing is cut out.
fn seen_row(depth: &[f32], on_screen: f32, scale: f32, reads: &mut [f32], nearest: &mut [f32]) {
    let n = depth.len();
    let fades = (SIDES * scale.abs() * on_screen.max(1.0 - on_screen)).max(1.0);
    let place = |i: usize| {
        let side = i.min(n - 1 - i) as f32 / fades;
        let side = if side < 1.0 {
            side * side * (3.0 - 2.0 * side)
        } else {
            1.0
        };
        i as f32 + scale * (depth[i] - on_screen) * side
    };
    nearest.fill(-1.0);
    let mut b = place(0);
    for i in 0..n - 1 {
        let a = b;
        b = place(i + 1);
        // Turned round, it is hidden behind what is nearer.
        if b <= a {
            continue;
        }
        let first = a.ceil().max(0.0) as usize;
        let past = (b.floor() + 1.0).clamp(0.0, n as f32) as usize;
        for u in first..past {
            let t = (u as f32 - a) / (b - a);
            let d = depth[i] + (depth[i + 1] - depth[i]) * t;
            if d > nearest[u] {
                nearest[u] = d;
                reads[u] = i as f32 + t - u as f32;
            }
        }
    }
    let mut last = 0.0;
    for (r, d) in reads.iter_mut().zip(nearest.iter()) {
        if *d < 0.0 {
            *r = last;
        }
        last = *r;
    }
}

/// `v` as a 16-bit float; what is too small for one is 0.
fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = (bits >> 16 & 0x8000) as u16;
    let exponent = (bits >> 23 & 0xff) as i32 - 127 + 15;
    if exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7bff;
    }
    let rounded = ((exponent as u32) << 10 | (bits >> 13 & 0x3ff)) + (bits >> 12 & 1);
    sign | rounded.min(0x7bff) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhalf(v: u16) -> f32 {
        let sign = if v & 0x8000 != 0 { -1.0 } else { 1.0 };
        let e = i32::from(v >> 10 & 31);
        if e == 0 {
            return 0.0;
        }
        sign * (1.0 + f32::from(v & 0x3ff) / 1024.0) * 2f32.powi(e - 15)
    }

    fn seen(depth: &[f32], scale: f32) -> Vec<f32> {
        let (mut reads, mut nearest) = (vec![0.0; depth.len()], vec![0.0; depth.len()]);
        seen_row(depth, 0.5, scale, &mut reads, &mut nearest);
        reads
    }

    #[test]
    fn halves_keep_a_shift_to_a_small_part_of_a_pixel() {
        for v in [0.0, 0.01, -0.01, 0.0211, -0.0003, 0.5] {
            assert!((unhalf(half(v)) - v).abs() < 1.0 / 60_000.0, "{v}");
        }
    }

    #[test]
    fn a_far_screen_gets_as_much_depth_as_a_near_one_and_eyes_never_turn_out() {
        let near = Apart::new(0.6, 6.0, 4.0);
        let cinema = Apart::new(0.6, 15.0, 10.0);
        assert!(
            (near.near - cinema.near).abs() < 1e-4,
            "{near:?} {cinema:?}"
        );
        for (width, distance) in [(6.0, 4.0), (15.0, 12.0), (2.0, 1.0)] {
            let all = Apart::new(2.0, width, distance);
            assert!(all.far * width <= 0.0601 && all.near <= NEAR_MOST);
        }
    }

    #[test]
    fn a_picture_all_on_the_screen_stays_as_it_is() {
        let shifts = shifts(
            &vec![0.25; WIDTH * HEIGHT],
            Apart {
                near: 0.03,
                far: 0.01,
            },
        );
        assert!(shifts.iter().all(|&s| s & 0x7fff_7fff == 0));
    }

    #[test]
    fn what_is_near_moves_towards_the_other_eye() {
        // The left eye sees a near thing further right, so each point of its
        // picture reads from further left.
        assert!(
            seen(&[1.0; 1000], 6.0)[100..900]
                .iter()
                .all(|r| (r + 3.0).abs() < 1e-3)
        );
        assert!(
            seen(&[0.0; 1000], 6.0)[100..900]
                .iter()
                .all(|r| (r - 3.0).abs() < 1e-3)
        );
    }

    #[test]
    fn no_eye_looks_past_the_sides() {
        for depth in [0.0, 1.0] {
            for scale in [20.0, -20.0] {
                for (u, r) in seen(&[depth; 1000], scale).iter().enumerate() {
                    assert!((0.0..=999.0).contains(&(u as f32 + r)), "{u}: {r}");
                }
            }
        }
    }

    #[test]
    fn a_soft_edge_is_stretched_and_never_cut() {
        // Something near on a slope of eight points either side.
        let depth: Vec<f32> = (0..1000i32)
            .map(|i| ((108 - (i - 500).abs()) as f32 / 8.0).clamp(0.0, 1.0))
            .collect();
        for scale in [10.0, -10.0] {
            let reads = seen(&depth, scale);
            assert!(
                reads[450..550]
                    .iter()
                    .all(|r| (r + scale / 2.0).abs() < 1e-3)
            );
            // Where it uncovers what is behind, the eye reads on smoothly.
            let opens = if scale > 0.0 { 380..450 } else { 550..620 };
            for u in opens {
                let on = 1.0 + reads[u + 1] - reads[u];
                assert!((0.3..1.01).contains(&on), "{u}: {on}");
            }
        }
    }

    #[test]
    fn what_is_near_grows_past_its_edge() {
        let mut depth = vec![0.0; WIDTH * HEIGHT];
        for row in depth.as_chunks_mut::<WIDTH>().0 {
            row[200..300].fill(1.0);
        }
        let grown = grow(&depth);
        let row = &grown[100 * WIDTH..][..WIDTH];
        assert!(row[199..301].iter().all(|d| *d > 0.99));
        assert!(row[..196].iter().chain(&row[304..]).all(|d| *d < 0.01));
    }

    #[test]
    fn the_sides_are_hardly_squeezed_however_deep() {
        for depth in [0.0, 1.0] {
            for scale in [4.0, 12.0, -36.0] {
                for (u, two) in seen(&[depth; 1000], scale).windows(2).enumerate() {
                    let on = 1.0 + two[1] - two[0];
                    assert!((0.8..1.2).contains(&on), "{scale}, {u}: {on}");
                }
            }
        }
    }

    /// A picture of soft blobs, `seed`'s own, moved `along` points; as bright
    /// as `light`.
    fn blobs(seed: f32, along: f32, light: f32) -> Vec<u8> {
        (0..HEIGHT)
            .flat_map(|y| (0..WIDTH).map(move |x| (x as f32 - along, y as f32)))
            .flat_map(|(x, y)| {
                let v = (x * 0.05 + seed).sin() * (y * 0.07 + 2.0 * seed).cos()
                    + (x * 0.021 - y * 0.03 + seed * seed).sin();
                [((0.5 + 0.22 * v) * light * 255.0) as u8; 4]
            })
            .collect()
    }

    #[test]
    fn a_cut_is_told_from_movement_and_flashes() {
        let look = |seed, along, light| Look::new(&blobs(seed, along, light));
        let before = look(1.0, 0.0, 0.5);
        assert!(!before.cut_to(&look(1.0, 12.0, 0.5)), "moved");
        assert!(!before.cut_to(&look(1.0, 0.0, 1.0)), "a flash");
        assert!(!before.cut_to(&look(1.0, 0.0, 0.3)), "darker");
        assert!(before.cut_to(&look(4.0, 0.0, 0.5)), "a cut");
        let dark = look(1.0, 0.0, 0.2);
        assert!(dark.cut_to(&look(4.0, 0.0, 0.2)), "from dark to dark");
        let black = Look::new(&vec![0; WIDTH * HEIGHT * 4]);
        assert!(!black.cut_to(&black));
    }

    #[test]
    fn depth_moves_along_with_the_picture() {
        let edge = |at: usize| -> Vec<f32> {
            (0..WIDTH * HEIGHT)
                .map(|i| if i % WIDTH < at { 0.0 } else { 1.0 })
                .collect()
        };
        let looks = [0.0, 24.0].map(|along| Arc::new(Look::new(&blobs(1.0, along, 0.8))));
        let mut scene = Scene::default();
        assert!(scene.depth(&looks[0]).is_none());
        scene.learn(&edge(200), &looks[0], 0.0);
        let depth = scene.depth(&looks[1]).unwrap();
        for y in [40, 150, 250] {
            let row = &depth[y * WIDTH..][..WIDTH];
            let found = row.iter().position(|d| *d > 0.5).unwrap();
            assert!(found.abs_diff(224) <= 3, "row {y}: {found}");
        }
    }

    #[test]
    fn a_still_picture_eases_to_another_answer() {
        let ramp: Vec<f32> = (0..WIDTH * HEIGHT)
            .map(|i| (i % WIDTH) as f32 / (WIDTH - 1) as f32)
            .collect();
        let back: Vec<f32> = ramp.iter().map(|v| 1.0 - v).collect();
        let look = Arc::new(Look::new(&blobs(1.0, 0.0, 0.8)));
        let mut scene = Scene::default();
        scene.learn(&ramp, &look, 0.0);
        assert!(scene.depth(&look).unwrap()[0] < 0.05);
        scene.learn(&back, &look, 0.04);
        let eased = scene.depth(&look).unwrap()[0];
        assert!((0.1..0.5).contains(&eased), "{eased}");
    }
}
