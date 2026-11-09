//! H.266 §9.3.2 context initialization and dual-window adaptation.
//!
//! I-slice initialization/window tables from `VVenC` Contexts.cpp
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
    pub(crate) fn new(qp: u32) -> Self {
        let c = |init, window| Context::new(init, window, qp);
        Self {
            mpm: c(45, 6),
            planar: c(28, 5),
            chroma_mode: c(34, 5),
            cbf_y: c(15, 5),
            cbf_cb: c(12, 5),
            cbf_cr: [c(33, 2), c(28, 1)],
            // 32x32 luma uses prefix_ctx[5]=10; chroma always starts at zero.
            last_x: [c(14, 4), c(12, 5)],
            last_y: [c(14, 5), c(12, 6)],
            greater1: [c(25, 9), c(40, 8)],
            parity: [c(33, 8), c(33, 8)],
            greater2: [c(25, 1), c(40, 1)],
        }
    }
}
