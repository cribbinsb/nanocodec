//! H.266 §9.3.2 context initialization and dual-window adaptation.
//!
//! I/P-slice initialization/window tables from `VVenC` Contexts.cpp
//! (BSD-3-Clause-Clear, see `THIRD_PARTY.md`). Only used contexts are retained.
const MASK_FAST: u32 = 0x7fe0;
const MASK_SLOW: u32 = 0x7ffe;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Context {
    state: [u32; 2],
    rate: [u32; 2],
}
impl Context {
    pub(crate) fn new(init: u8, window: u8, qp: u32) -> Self {
        let slope = i32::from(init >> 3) - 4;
        let offset = i32::from(init & 7) * 18 + 1;
        let p = ((((slope * (qp as i32 - 16)) >> 1) + offset).clamp(1, 127) as u32) << 8;
        let fast = 2 + u32::from((window >> 2) & 3);
        Self {
            state: [p & MASK_FAST, p & MASK_SLOW],
            rate: [fast, 3 + fast + u32::from(window & 3)],
        }
    }
    fn probability(self) -> u32 {
        (self.state[0] + self.state[1]) >> 8
    }
    /// Estimated signalling cost from the current dual-window probability.
    pub(crate) fn bits(self, bin: bool) -> f32 {
        let p = (self.probability() as f32 + 0.5) / 256.;
        -(if bin { p } else { 1. - p }).log2()
    }
    pub(crate) fn mps(self) -> bool {
        self.probability() >= 128
    }
    pub(crate) fn lps(self, range: u32) -> u32 {
        let p = self.probability();
        let q = if p >= 128 { p ^ 255 } else { p };
        (((q >> 2) * (range >> 5)) >> 1) + 4
    }
    pub(crate) fn update(&mut self, bin: bool) {
        for ((state, rate), mask) in self
            .state
            .iter_mut()
            .zip(self.rate)
            .zip([MASK_FAST, MASK_SLOW])
        {
            *state -= (*state >> rate) & mask;
            if bin {
                *state += (0x7fff >> rate) & mask;
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Contexts {
    pub skip: [Context; 3],
    pub intra: [Context; 2],
    pub merge: Context,
    pub mvd: [Context; 2],
    pub mvp: Context,
    pub root_cbf: Context,
    pub mpm: Context,
    pub planar: Context,
    pub chroma_mode: Context,
    pub cbf_y: Context,
    pub cbf_cb: Context,
    pub cbf_cr: [Context; 2],
    pub last_x: [Context; 2],
    pub last_y: [Context; 2],
    pub greater1: [Context; 2],
    pub parity: [Context; 2],
    pub greater2: [Context; 2],
}
impl Contexts {
    pub(crate) fn new(qp: u32, inter: bool) -> Self {
        let c = |init, window| Context::new(init, window, qp);
        let select = |intra, predicted, window| c(if inter { predicted } else { intra }, window);
        Self {
            skip: [c(57, 5), c(59, 4), c(45, 8)],
            intra: [c(40, 5), c(35, 1)],
            merge: c(21, 4),
            mvd: [c(44, 9), c(43, 5)],
            mvp: c(34, 12),
            root_cbf: c(5, 4),
            mpm: select(45, 36, 6),
            planar: select(28, 20, 5),
            chroma_mode: select(34, 25, 5),
            cbf_y: select(15, 23, 5),
            cbf_cb: select(12, 25, 5),
            cbf_cr: [select(33, 25, 2), select(28, 29, 1)],
            // 32x32 luma uses prefix_ctx[5]=10; chroma starts at zero.
            last_x: [select(14, 29, 4), select(12, 12, 5)],
            last_y: [select(14, 14, 5), select(12, 11, 6)],
            greater1: [select(25, 0, 9), select(40, 0, 8)],
            parity: [select(33, 18, 8), select(33, 25, 8)],
            greater2: [select(25, 17, 1), select(40, 17, 1)],
        }
    }
}
