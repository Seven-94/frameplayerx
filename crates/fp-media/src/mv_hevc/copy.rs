//! The picture that stands in for a base picture the second view predicts
//! from (see [`super::rewrite`]): every block a copy of the base picture,
//! coded as inter prediction from it with no motion vector difference, a
//! predictor that is zero whatever temporal candidate there is, and no
//! residual. HEVC has only CABAC, so the slice data is arithmetic coded.

use crate::mvc::bits::Writer;

/// rangeTabLps (H.265 Table 9-52), by pStateIdx and qRangeIdx.
#[rustfmt::skip]
const RANGE_TAB_LPS: [[u8; 4]; 64] = [
    [128, 176, 208, 240], [128, 167, 197, 227], [128, 158, 187, 216], [123, 150, 178, 205],
    [116, 142, 169, 195], [111, 135, 160, 185], [105, 128, 152, 175], [100, 122, 144, 166],
    [95, 116, 137, 158], [90, 110, 130, 150], [85, 104, 123, 142], [81, 99, 117, 135],
    [77, 94, 111, 128], [73, 89, 105, 122], [69, 85, 100, 116], [66, 80, 95, 110],
    [62, 76, 90, 104], [59, 72, 86, 99], [56, 69, 81, 94], [53, 65, 77, 89],
    [51, 62, 73, 85], [48, 59, 69, 80], [46, 56, 66, 76], [43, 53, 63, 72],
    [41, 50, 59, 69], [39, 48, 56, 65], [37, 45, 54, 62], [35, 43, 51, 59],
    [33, 41, 48, 56], [32, 39, 46, 53], [30, 37, 43, 50], [29, 35, 41, 48],
    [27, 33, 39, 45], [26, 31, 37, 43], [24, 30, 35, 41], [23, 28, 33, 39],
    [22, 27, 32, 37], [21, 26, 30, 35], [20, 24, 29, 33], [19, 23, 27, 31],
    [18, 22, 26, 30], [17, 21, 25, 28], [16, 20, 23, 27], [15, 19, 22, 25],
    [14, 18, 21, 24], [14, 17, 20, 23], [13, 16, 19, 22], [12, 15, 18, 21],
    [12, 14, 17, 20], [11, 14, 16, 19], [11, 13, 15, 18], [10, 12, 15, 17],
    [10, 12, 14, 16], [9, 11, 13, 15], [9, 11, 12, 14], [8, 10, 12, 14],
    [8, 9, 11, 13], [7, 9, 11, 12], [7, 9, 10, 12], [7, 8, 10, 11],
    [6, 8, 9, 11], [6, 7, 9, 10], [6, 7, 8, 9], [2, 2, 2, 2],
];

/// transIdxLps (H.265 Table 9-53).
#[rustfmt::skip]
const TRANS_IDX_LPS: [u8; 64] = [
    0, 0, 1, 2, 2, 4, 4, 5, 6, 7, 8, 9, 9, 11, 11, 12, 13, 13, 15, 15, 16, 16, 18, 18, 19, 19,
    21, 21, 22, 22, 23, 24, 24, 25, 26, 26, 27, 27, 28, 29, 29, 30, 30, 30, 31, 32, 32, 33, 33,
    33, 34, 34, 35, 35, 35, 36, 36, 36, 37, 37, 37, 38, 38, 63,
];

/// The initValues for P slices (initType 1) of the syntax elements coded.
const SPLIT_CU_FLAG: [u8; 3] = [107, 139, 126];
const CU_SKIP_FLAG: u8 = 197;
const PRED_MODE_FLAG: u8 = 149;
const PART_MODE: u8 = 154;
const MERGE_FLAG: u8 = 110;
const ABS_MVD_GREATER0_FLAG: u8 = 140;
const MVP_LX_FLAG: u8 = 168;
const RQT_ROOT_CBF: u8 = 79;

/// The copy slice's SliceQpY: 26 + init_qp_minus26 + slice_qp_delta, all
/// zero in its PPS and header.
const SLICE_QP: i32 = 26;

#[derive(Clone, Copy)]
struct Context {
    state: u8,
    mps: u8,
}

impl Context {
    /// H.265 9.3.2.2.
    fn new(init: u8) -> Context {
        let m = i32::from(init >> 4) * 5 - 45;
        let n = (i32::from(init & 15) << 3) - 16;
        let pre = (((m * SLICE_QP) >> 4) + n).clamp(1, 126) as u8;
        if pre <= 63 {
            Context {
                state: 63 - pre,
                mps: 0,
            }
        } else {
            Context {
                state: pre - 64,
                mps: 1,
            }
        }
    }
}

/// The arithmetic encoder of H.265 9.3.5.
struct Encoder {
    out: Writer,
    low: u32,
    range: u32,
    outstanding: u32,
    first: bool,
}

impl Encoder {
    fn new() -> Encoder {
        Encoder {
            out: Writer::new(),
            low: 0,
            range: 510,
            outstanding: 0,
            first: true,
        }
    }

    fn put(&mut self, bit: u32) {
        if self.first {
            self.first = false;
        } else {
            self.out.u(1, bit);
        }
        while self.outstanding > 0 {
            self.out.u(1, 1 - bit);
            self.outstanding -= 1;
        }
    }

    fn renorm(&mut self) {
        while self.range < 256 {
            if self.low < 256 {
                self.put(0);
            } else if self.low >= 512 {
                self.low -= 512;
                self.put(1);
            } else {
                self.low -= 256;
                self.outstanding += 1;
            }
            self.range <<= 1;
            self.low <<= 1;
        }
    }

    fn decision(&mut self, ctx: &mut Context, bin: u8) {
        let q = (self.range >> 6 & 3) as usize;
        let lps = u32::from(RANGE_TAB_LPS[usize::from(ctx.state)][q]);
        self.range -= lps;
        if bin == ctx.mps {
            ctx.state = (ctx.state + 1).min(62);
        } else {
            self.low += self.range;
            self.range = lps;
            if ctx.state == 0 {
                ctx.mps = 1 - ctx.mps;
            }
            ctx.state = TRANS_IDX_LPS[usize::from(ctx.state)];
        }
        self.renorm();
    }

    /// end_of_slice_segment_flag. The last one ends the arithmetic code,
    /// whose final bit is the rbsp_stop_one_bit.
    fn terminate(&mut self, last: bool) {
        self.range -= 2;
        if last {
            self.low += self.range;
            self.range = 2;
            self.renorm();
            self.put(self.low >> 9 & 1);
            self.out.u(2, (self.low >> 7 & 3) | 1);
        } else {
            self.renorm();
        }
    }
}

struct Contexts {
    split_cu_flag: [Context; 3],
    cu_skip_flag: Context,
    pred_mode_flag: Context,
    part_mode: Context,
    merge_flag: Context,
    abs_mvd_greater0_flag: Context,
    mvp_lx_flag: Context,
    rqt_root_cbf: Context,
}

/// The coding quadtree's depth at each minimum coding block, for
/// split_cu_flag's context.
struct Tree {
    width: u32,
    height: u32,
    log2_min_cb: u32,
    columns: u32,
    depth: Vec<u8>,
}

impl Tree {
    fn depth_at(&self, x: u32, y: u32) -> u8 {
        self.depth[((y >> self.log2_min_cb) * self.columns + (x >> self.log2_min_cb)) as usize]
    }

    fn quadtree(
        &mut self,
        e: &mut Encoder,
        c: &mut Contexts,
        (x0, y0): (u32, u32),
        log2: u32,
        depth: u8,
    ) {
        let size = 1 << log2;
        let inside = x0 + size <= self.width && y0 + size <= self.height;
        if log2 > self.log2_min_cb {
            if !inside {
                // A block crossing the picture's edge splits without saying.
                let half = size / 2;
                for (dx, dy) in [(0, 0), (half, 0), (0, half), (half, half)] {
                    if x0 + dx < self.width && y0 + dy < self.height {
                        self.quadtree(e, c, (x0 + dx, y0 + dy), log2 - 1, depth + 1);
                    }
                }
                return;
            }
            let left = x0 > 0 && self.depth_at(x0 - 1, y0) > depth;
            let above = y0 > 0 && self.depth_at(x0, y0 - 1) > depth;
            e.decision(
                &mut c.split_cu_flag[usize::from(left) + usize::from(above)],
                0,
            );
        }
        let min = 1 << self.log2_min_cb;
        for y in (y0..y0 + size).step_by(min) {
            for x in (x0..x0 + size).step_by(min) {
                let i = ((y >> self.log2_min_cb) * self.columns + (x >> self.log2_min_cb)) as usize;
                self.depth[i] = depth;
            }
        }
        // Not skipped (no neighbour is either, so context 0), inter, 2Nx2N,
        // not merged, reference 0 (the only one), no motion vector
        // difference, and no residual.
        e.decision(&mut c.cu_skip_flag, 0);
        e.decision(&mut c.pred_mode_flag, 0);
        e.decision(&mut c.part_mode, 1);
        e.decision(&mut c.merge_flag, 0);
        e.decision(&mut c.abs_mvd_greater0_flag, 0);
        e.decision(&mut c.abs_mvd_greater0_flag, 0);
        // Wherever a neighbour is, the predictor list starts with its zero
        // vector; the first block has none, and its list is the temporal
        // candidate (if any) and then zero.
        e.decision(&mut c.mvp_lx_flag, u8::from(x0 == 0 && y0 == 0));
        e.decision(&mut c.rqt_root_cbf, 0);
    }
}

/// The slice data of a copy picture `width` by `height` with coding tree
/// blocks of 2^`log2_ctb` and coding blocks of at least 2^`log2_min_cb`:
/// one slice, no tiles or wavefronts, its trailing bits included.
pub(crate) fn slice_data(width: u32, height: u32, log2_ctb: u32, log2_min_cb: u32) -> Vec<u8> {
    let mut e = Encoder::new();
    let mut c = Contexts {
        split_cu_flag: SPLIT_CU_FLAG.map(Context::new),
        cu_skip_flag: Context::new(CU_SKIP_FLAG),
        pred_mode_flag: Context::new(PRED_MODE_FLAG),
        part_mode: Context::new(PART_MODE),
        merge_flag: Context::new(MERGE_FLAG),
        abs_mvd_greater0_flag: Context::new(ABS_MVD_GREATER0_FLAG),
        mvp_lx_flag: Context::new(MVP_LX_FLAG),
        rqt_root_cbf: Context::new(RQT_ROOT_CBF),
    };
    let columns = width >> log2_min_cb;
    let mut tree = Tree {
        width,
        height,
        log2_min_cb,
        columns,
        depth: vec![0; (columns * (height >> log2_min_cb)) as usize],
    };
    let ctb = 1 << log2_ctb;
    let (across, down) = (width.div_ceil(ctb), height.div_ceil(ctb));
    for y in 0..down {
        for x in 0..across {
            tree.quadtree(&mut e, &mut c, (x * ctb, y * ctb), log2_ctb, 0);
            e.terminate(x + 1 == across && y + 1 == down);
        }
    }
    let mut out = e.out;
    while !out.len().is_multiple_of(8) {
        out.u(1, 0);
    }
    out.into_bytes()
}
