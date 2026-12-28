//! What a picture would cost predicted from each of several references, and with no
//! reference at all, for a decision on its reference that comes before its analysis
//! (`nc_encoder`, `anchor_schedule.rs`).
//!
//! All of it is measured on the half and quarter levels of the two sources, as the
//! start-up profile is (`startup_profile.rs`): one vector per superblock from the level
//! search, then each 8x8 half-level block takes the cheapest of that vector, the zero
//! vector and its own mean (a stand-in for intra prediction). A block's cost is the rate
//! of a source of its residual energy at the quantizer's distortion,
//! `log2(1 + energy / distortion) / 2` bits a sample.

use nc_common::PlaneView;
use nc_common::detmath::DetMath;
use nc_dsp::{BlockSize, Moments};

use super::Analyzer;
use crate::link::ReferenceLink;
use crate::motion::{self, SB, SearchConfig};
use crate::mv::Mv;
use crate::pyramid::Pyramid;

/// Edge of a block, half-level samples, and its samples.
const BLOCK: usize = 8;
const BLOCK_SIZE: BlockSize = match BlockSize::new(BLOCK, BLOCK) {
    Some(size) => size,
    None => panic!("a block size the kernels take"),
};
const BLOCK_SAMPLES: f64 = (BLOCK * BLOCK) as f64;
/// Superblock edge on the half level.
const HALF_SB: usize = SB / 2;
/// A uniform quantizer's distortion is its step squared over this.
const STEP_SQUARED_PER_DISTORTION: f64 = 12.0;

/// The costs of one picture, in one unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReferenceCosts<const N: usize> {
    /// Predicted from each reference.
    pub inter: [f64; N],
    /// Without a reference.
    pub intra: f64,
}

impl Analyzer {
    /// The costs of the picture whose levels are `picture`, coded at a quantizer of
    /// sample step `step`, predicted from each of the pictures `links` name. `None` where a slot
    /// keeps no source levels or the sizes differ.
    pub fn reference_costs<const N: usize>(
        &mut self,
        picture: &mut Pyramid,
        links: [ReferenceLink; N],
        step: f64,
        config: &SearchConfig,
    ) -> Option<ReferenceCosts<N>> {
        let dsp = self.dsp;
        let size = |levels: &Pyramid| (levels.half().width(), levels.half().height());
        if !picture.holds_half() {
            return None;
        }
        picture.build_quarter(&dsp);
        picture.ensure_half_border();
        for link in links {
            self.levels.ensure_searchable(&dsp, link.slot, true);
        }
        let mut references = [picture as &Pyramid; N];
        for (reference, link) in references.iter_mut().zip(links) {
            *reference = self.levels.of(link.slot)?;
            if size(reference) != size(picture) {
                return None;
            }
        }
        let mut searched = references.iter().zip(links);
        let vectors = [(); N].map(|()| {
            let (reference, link) = searched.next().expect("one link a reference");
            let config = SearchConfig {
                distance: link.distance,
                ..*config
            };
            let levels = (&*picture, *reference);
            motion::search_levels(&dsp, (&config, true), self.size, levels, |_, _| false)
        });

        let source = picture.half().view();
        let (cols, rows) = (source.width() / BLOCK, source.height() / BLOCK);
        let per_energy = STEP_SQUARED_PER_DISTORTION / (step * step).max(f64::MIN_POSITIVE);
        let cost = |sum_of_squares: u32| {
            (1.0 + f64::from(sum_of_squares) / BLOCK_SAMPLES * per_energy).det_ln()
        };
        let mut costs = ReferenceCosts {
            inter: [0.0; N],
            intra: 0.0,
        };
        let mut moments = vec![Moments::default(); cols];
        for row in 0..rows {
            let y = row * BLOCK;
            let strip = source.sub_view(0, y, cols * BLOCK, BLOCK)?;
            dsp.moments_8x8_row(&strip, &mut moments);
            for (col, moments) in moments.iter().enumerate() {
                let x = col * BLOCK;
                let block = source.sub_view(x, y, BLOCK, BLOCK)?;
                let alone = moments.sum_sq_dev_8x8();
                costs.intra += cost(alone);
                for ((total, reference), vectors) in
                    costs.inter.iter_mut().zip(references).zip(&vectors)
                {
                    let reference = reference.half().view();
                    let error = |mv: Mv| {
                        let block_of = matched(&reference, (x, y), mv);
                        dsp.variance(BLOCK_SIZE, &block, &block_of).sse
                    };
                    let mv = *vectors.get(x / HALF_SB, y / HALF_SB);
                    let still = error(Mv::ZERO);
                    let moved = if mv == Mv::ZERO { still } else { error(mv) };
                    *total += cost(still.min(moved).min(alone));
                }
            }
        }
        Some(costs)
    }
}

/// The block at `at` of a half level moved by `mv` (luma samples), slid back inside it.
fn matched<'a>(level: &PlaneView<'a>, (x, y): (usize, usize), mv: Mv) -> PlaneView<'a> {
    let place = |at: usize, by: i16, length: usize| {
        at.saturating_add_signed(isize::from(by / 2))
            .min(length - BLOCK)
    };
    let (x, y) = (
        place(x, mv.x, level.width()),
        place(y, mv.y, level.height()),
    );
    level
        .sub_view(x, y, BLOCK, BLOCK)
        .expect("the block lies inside the level")
}
