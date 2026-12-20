//! Compute each active AV2 vertical segment's steps from its ramp rows.
//! The endpoint gather and width cascade stay in the shared narrow lanes.
//! The byte-row layout follows dav2d 237229e's `deblock_avx2.asm`
//! (BSD-2-Clause). The step and ramp use the shared AV2 equations.

use super::{
    AV2_DECIDE_SEGMENTS, AV2_MAX_RAMP, Av2Segments, Chunk, Columns, Ends, Q15_RAMP_FACTORS,
    Q15_RAMP_FACTORS_REVERSED, Widths, checked_columns, filter,
};
use crate::deblock::bytes::{LANES, MaskWords, avx2::W, avx512::B, gfni::Narrow};

struct PackedColumns(Columns<B>);

impl Chunk<Narrow> for PackedColumns {
    type Ends = Ends<W>;
    type Steps = W;

    #[inline(always)]
    fn ends(&self, first: [isize; 2]) -> Self::Ends {
        <Columns<B> as Chunk<Narrow>>::ends(&self.0, first)
    }

    #[inline(always)]
    fn steps(&self, _inner: &Self::Ends, clamp: W) -> W {
        clamp
    }

    #[inline(always)]
    fn ramp(&mut self, widths: Widths<W>, clamp: W) {
        let mut negative = [0; LANES];
        let mut positive = [0; LANES];
        let mut clamps = [0; LANES];
        widths.neg.store(&mut negative);
        widths.pos.store(&mut positive);
        clamp.store(&mut clamps);
        for segment in 0..AV2_DECIDE_SEGMENTS {
            let pos = positive[segment] as usize;
            if pos == 0 {
                continue;
            }
            let neg = negative[segment] as usize;
            // SAFETY: the checked chunk holds four 16-byte rows per segment.
            // The caller enables the Ice Lake ramp instructions.
            unsafe {
                B::ramp_av2_segment(
                    (
                        self.0.at(segment, 0, -(AV2_MAX_RAMP as isize)),
                        self.0.along,
                    ),
                    clamps[segment],
                    (&Q15_RAMP_FACTORS_REVERSED[neg], &Q15_RAMP_FACTORS[pos]),
                );
            }
        }
    }
}

/// Caller enables the Ice Lake byte dot instructions.
#[inline(always)]
pub(crate) unsafe fn vertical_avx512(plane: &mut [u8], segments: &Av2Segments) {
    filter::<Narrow, _>(
        &mut PackedColumns(checked_columns(plane, segments)),
        segments,
    );
}
