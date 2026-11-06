//! The block-matching search shared by every motion-search level: evaluate
//! candidate vectors in groups of four (one `sad_x4` call), keep the best and
//! second-best, and refine the best with a small diamond.
//!
//! Cost = SAD + `mv_cost_per_pel` x (city-block distance from the predicted
//! vector). A 16x16 search can also track, per 8x8 quarter, which of the
//! vectors it tried fits that quarter best, at no extra SAD cost (the
//! quarter-SAD kernel returns all four quarters of each candidate). The rate term keeps fields smooth on flat areas, where many
//! vectors match equally well; it is a stand-in for real MV bits, which
//! codecs add later.

use nc_common::PlaneView;

use nc_dsp::{BlockSize, Dsp};
pub(crate) use window::Window;

use crate::mv::Mv;

/// Vectors remembered as already evaluated. Searches visit at most a few
/// dozen positions; beyond this, re-evaluation is merely wasted work.
const MAX_VISITED: usize = 64;

/// The diamond's four neighbours of the current best vector.
const DIAMOND: [(i16, i16); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// Most candidates any level proposes for one block.
const MAX_CANDIDATES: usize = 12;

/// A fixed-capacity candidate list (no allocation per block).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Candidates {
    mvs: [Mv; MAX_CANDIDATES],
    len: usize,
}

impl Candidates {
    pub fn new() -> Self {
        Self {
            mvs: [Mv::ZERO; MAX_CANDIDATES],
            len: 0,
        }
    }

    /// Append `mv` if present.
    ///
    /// # Panics
    ///
    /// If the list is full (a level proposing more than `MAX_CANDIDATES`).
    pub fn push(&mut self, mv: impl Into<Option<Mv>>) {
        if let Some(mv) = mv.into() {
            assert!(self.len < MAX_CANDIDATES, "too many motion candidates");
            self.mvs[self.len] = mv;
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[Mv] {
        &self.mvs[..self.len]
    }
}

/// One evaluated position.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Match {
    pub mv: Mv,
    pub sad: u32,
    pub cost: u32,
}

/// Where and what to search.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchArea<'a> {
    /// The source block (exactly `size`).
    pub src: PlaneView<'a>,
    /// The reference plane, with borders of at least `limit + size` samples.
    pub reference: Window<'a>,
    /// Top-left of the source block in visible-picture coordinates.
    pub x: isize,
    pub y: isize,
    pub size: BlockSize,
    /// Largest allowed |component| of a vector.
    pub limit: i16,
    /// Predicted vector, for the rate term.
    pub pred: Mv,
    /// Rate weight, in SAD units per sample of vector difference.
    pub mv_cost_per_pel: u32,
}

/// A search in progress.
#[derive(Debug)]
pub(crate) struct Search<'a> {
    area: SearchArea<'a>,
    dsp: &'a Dsp,
    best: Option<Match>,
    second_best_sad: u32,
    visited: [Mv; MAX_VISITED],
    visited_len: usize,
    /// Best match per 8x8 quarter, when tracking quarters (16x16 only).
    quarters: Option<[Option<Match>; 4]>,
}

impl<'a> Search<'a> {
    pub fn new(dsp: &'a Dsp, area: SearchArea<'a>) -> Self {
        Self {
            area,
            dsp,
            best: None,
            second_best_sad: u32::MAX,
            visited: [Mv::ZERO; MAX_VISITED],
            visited_len: 0,
            quarters: None,
        }
    }

    /// A 16x16 search that also tracks the best vector per 8x8 quarter.
    ///
    /// # Panics
    ///
    /// If the area is not 16x16.
    pub fn with_quarters(dsp: &'a Dsp, area: SearchArea<'a>) -> Self {
        assert_eq!(
            (area.size.width(), area.size.height()),
            (16, 16),
            "quarter tracking is for 16x16 searches"
        );
        Self {
            quarters: Some([None; 4]),
            ..Self::new(dsp, area)
        }
    }

    /// Evaluate `candidates` (clamped to the search limit; repeats skipped).
    pub fn evaluate(&mut self, candidates: &[Mv]) {
        let mut pending = [Mv::ZERO; 4];
        let mut count = 0;
        for &mv in candidates {
            let mv = mv.clamped(self.area.limit);
            if self.visited[..self.visited_len].contains(&mv) || pending[..count].contains(&mv) {
                continue;
            }
            pending[count] = mv;
            count += 1;
            if count == pending.len() {
                self.evaluate_group(&pending, count);
                count = 0;
            }
        }
        if count > 0 {
            self.evaluate_group(&pending, count);
        }
    }

    /// Walk a one-sample diamond from the best vector until no neighbour is
    /// better, for at most `max_steps` moves.
    pub fn refine_diamond(&mut self, max_steps: usize) {
        for _ in 0..max_steps {
            let Some(centre) = self.best.map(|b| b.mv) else {
                return;
            };
            let neighbours = DIAMOND
                .map(|(dx, dy)| Mv::new(centre.x.saturating_add(dx), centre.y.saturating_add(dy)));
            self.evaluate(&neighbours);
            if self.best.map(|b| b.mv) == Some(centre) {
                return;
            }
        }
    }

    /// The best match so far.
    ///
    /// # Panics
    ///
    /// If nothing has been evaluated.
    pub fn best(&self) -> Match {
        self.best.expect("search evaluated at least one candidate")
    }

    /// Best match per 8x8 quarter (top-left, top-right, bottom-left,
    /// bottom-right), if this search tracks quarters. Each quarter's cost
    /// uses a quarter of the block's vector-rate term.
    pub fn quarter_matches(&self) -> Option<[Match; 4]> {
        let quarters = self.quarters?;
        Some(quarters.map(|q| q.expect("search evaluated at least one candidate")))
    }

    /// SAD of the best *other* evaluated vector (`u32::MAX` if none): a
    /// confidence measure, since a close second means an ambiguous match.
    pub fn second_best_sad(&self) -> u32 {
        self.second_best_sad
    }

    fn evaluate_group(&mut self, mvs: &[Mv; 4], count: usize) {
        // Pad a short group with its first vector; duplicates are ignored.
        let padded = [0, 1, 2, 3].map(|i| mvs[if i < count { i } else { 0 }]);
        let a = &self.area;
        let positions = padded.map(|mv| a.reference.position(a.x, a.y, mv));
        let quarter_sads = self.quarters.is_some().then(|| {
            self.dsp
                .sad_x4_quarters_16x16_at(&a.src, &a.reference.view, positions)
        });
        let sads = match quarter_sads {
            Some(q) => q.map(|quarters| quarters.iter().sum()),
            None => self
                .dsp
                .sad_x4_at(a.size, &a.src, &a.reference.view, positions),
        };
        for i in 0..count {
            let mv = padded[i];
            let sad = sads[i];
            let rate = a.mv_cost_per_pel * mv.l1_distance(a.pred);
            let candidate = Match {
                mv,
                sad,
                cost: sad + rate,
            };
            if let (Some(best), Some(q)) = (self.quarters.as_mut(), quarter_sads) {
                for (slot, &quarter_sad) in best.iter_mut().zip(&q[i]) {
                    let m = Match {
                        mv,
                        sad: quarter_sad,
                        cost: quarter_sad + rate / 4,
                    };
                    if slot.is_none_or(|b| m.cost < b.cost) {
                        *slot = Some(m);
                    }
                }
            }
            if self.visited_len < MAX_VISITED {
                self.visited[self.visited_len] = mv;
                self.visited_len += 1;
            }
            match self.best {
                Some(best) if candidate.cost >= best.cost => {
                    self.second_best_sad = self.second_best_sad.min(sad);
                }
                Some(best) => {
                    self.second_best_sad = self.second_best_sad.min(best.sad);
                    self.best = Some(candidate);
                }
                None => self.best = Some(candidate),
            }
        }
    }
}

mod window {
    use nc_common::{Plane, PlaneView};

    use crate::mv::Mv;

    /// A reference plane's whole padded area, addressed by block position
    /// plus motion vector (see `Dsp::sad_x4_at`).
    #[derive(Debug, Clone, Copy)]
    pub(crate) struct Window<'a> {
        pub view: PlaneView<'a>,
        border_x: isize,
        border_y: isize,
    }

    impl<'a> Window<'a> {
        pub fn new(plane: &'a Plane) -> Self {
            Self {
                view: plane.padded_view(),
                border_x: plane.border_x() as isize,
                border_y: plane.border_y() as isize,
            }
        }

        /// Position in `view` of the block at visible (`x`, `y`) displaced
        /// by `mv`.
        ///
        /// # Panics
        ///
        /// If the displaced block starts outside the padded area (search
        /// limits are chosen so it never does).
        pub fn position(&self, x: isize, y: isize, mv: Mv) -> (usize, usize) {
            let px = x + isize::from(mv.x) + self.border_x;
            let py = y + isize::from(mv.y) + self.border_y;
            (
                usize::try_from(px)
                    .expect("search limit keeps candidates inside the padded reference"),
                usize::try_from(py)
                    .expect("search limit keeps candidates inside the padded reference"),
            )
        }
    }
}
