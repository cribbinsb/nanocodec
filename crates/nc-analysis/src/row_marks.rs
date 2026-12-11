//! A frame's row marks: a 64-bit hash of the luma of each marked block row,
//! which frame hold's exact-repeat test compares between an input and the
//! last coded frame (`nc-encoder` `hold.rs`, "Decision").
//!
//! Equal block statistics (sum and spread) do not make two pictures equal:
//! any permutation within a block keeps them (an alternating pattern
//! swapped every frame was held as a still picture: AV1 Medium, review
//! 2026-12-02). A mark reads every sample of its row in order, and it is
//! all that is kept of the row: no input pixels are kept to compare with,
//! on either analysis path. Pre-analysis marks the rows as it reads them
//! ([`PreAnalysis::row_marks`](crate::preanalysis::PreAnalysis::row_marks)),
//! so the last coded frame's marks stay with its analysis.
//!
//! **What passes.** Rows of equal samples have equal marks, always. Rows
//! that differ have equal marks only by a collision of the 64-bit mix in
//! [`step`], whose input changes avalanche over the whole state: no small
//! set of sample changes, however placed, collides more often than any
//! other (about 2^-64 a comparison; the tests try every single-sample
//! change and thousands of structured and random 2- to 4-sample ones).
//! Only every [`PERIOD`]-th block row is marked, a quarter of
//! the luma, as the kept rows this replaced read: a change confined to the
//! block rows between two marked ones that also keeps every 8x8 block's sum
//! and spread is not seen (the statistics see any other change). Such
//! content is taken as pathological (owner, 2026-12-02).
//!
//! **Chroma.** The luma test sees nothing of chroma, so a frame whose luma
//! repeats and whose chroma changed (a light changing colour, a white
//! balance step) was held and the change frozen (review 2026-12-04). A
//! [`chroma_mark`] covers all of an input's chroma samples, both planes,
//! read in place as the input stores them (NV12's interleaved plane is not
//! split for it). Chroma has no block statistics to rule out a change
//! between marked rows, so every row is marked. Frame hold marks only the
//! inputs it can compare (`nc-encoder` `hold.rs`, "Decision"): about 0.15 M
//! instructions a 720p frame.
//!
//! **Whole luma.** Frame hold's exact test reads the marked rows for free
//! from pre-analysis; for an input that passes it, and for the frame it is
//! compared with, [`luma_mark`] marks every luma row, so that a permutation
//! confined to unmarked rows (one-sample stripes inverting phase inside a
//! block row) is no repeat either (review 2026-12-05, round 2).
//!
//! **Cost.** One widening multiplication and two exclusive-ors a word
//! ([`step`]). On a 1080p `Noise_Ocean` encode (H.264 medium, the
//! benchmark's argv, 51 repeat frames) it costs 0.2 % more whole-encode
//! instructions than the weaker rotation step it replaced (release build;
//! 0.5 % in the gate profile), and nothing measurable on a clip that holds
//! nothing (2026-12-05).
use core::ops::Range;

use nc_common::{PlaneView, SourcePart, StoredChroma};

/// Every this many block rows one is marked (module docs).
pub const PERIOD: usize = 4;

/// Samples a step of [`mark`] reads.
const WORD: usize = 8;

/// The constant [`step`] multiplies by: wyhash's first secret, odd and of
/// mixed bits, so that every bit of the product depends on many of the
/// factor's.
const MULTIPLIER: u64 = 0xA076_1D64_78BD_642F;

/// The marks of a frame's marked block rows (rows 0, [`PERIOD`], ...), in
/// order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowMarks {
    marks: Vec<u64>,
}

impl RowMarks {
    /// These marks, one per marked block row from row 0.
    #[must_use]
    pub fn new(marks: Vec<u64>) -> Self {
        Self { marks }
    }

    /// Whether block row `row` is a marked one.
    #[must_use]
    pub fn marks_row(row: usize) -> bool {
        row.is_multiple_of(PERIOD)
    }

    /// Mark the next marked block row, whose luma is `parts` side by side,
    /// left to right (each a whole number of 8-sample blocks wide, all of
    /// one height).
    pub(crate) fn push(&mut self, parts: &[SourcePart<'_>]) {
        self.marks.push(mark(parts));
    }

    /// Whether every marked row among block rows `rows` has the same mark
    /// here and in `other`; false where either has not marked one of them.
    #[must_use]
    pub fn equal_over(&self, other: &Self, rows: Range<usize>) -> bool {
        let marked = rows.start.div_ceil(PERIOD)..rows.end.div_ceil(PERIOD);
        match (self.marks.get(marked.clone()), other.marks.get(marked)) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => false,
        }
    }
}

/// One step of every mark: `word` folded into `state` by an exclusive-or,
/// then the full 128-bit product with [`MULTIPLIER`], its high and low
/// halves folded together by an exclusive-or (the "mum" mix of wyhash).
///
/// Why this mix and not a cheaper one: the high half of the product
/// depends on every bit of the input, so a change of one word leaves a
/// difference in the state spread over all 64 bits, which depends on the
/// samples themselves. A later change cancels it only if it flips exactly
/// those bits, as against a random 64-bit value. The steps this replaced (a
/// low multiplication, then a rotation) kept a top-bit change as one bit,
/// which a second flip of a fixed bit cancelled; in three review rounds
/// (2026-12-04 and 12-05: stripes inverting phase, a dotted line moved a
/// row, a U line moved four samples across a word boundary) a picture
/// change was held as an exact repeat. Cost: one widening multiplication
/// a word, as the low one was (module docs, "Cost").
fn step(state: u64, word: u64) -> u64 {
    let product = u128::from(state ^ word) * u128::from(MULTIPLIER);
    (product as u64) ^ (product >> u64::BITS) as u64
}

/// The mark of a block row held as `parts` side by side: its samples
/// folded in raster order, a word of [`WORD`] at a time ([`step`]).
fn mark(parts: &[SourcePart<'_>]) -> u64 {
    let height = parts.first().map_or(0, |part| part.view.height());
    let mut state = 0u64;
    for y in 0..height {
        for SourcePart { view, .. } in parts {
            // A part is whole blocks wide: no samples are left over.
            let (words, _) = view.row(y)[..view.width()].as_chunks::<WORD>();
            for word in words {
                state = step(state, u64::from_le_bytes(*word));
            }
        }
    }
    state
}

/// The mark of all of an input's chroma (module docs, "Chroma"): U then V,
/// or NV12's interleaved plane, every row in order. A row's last partial
/// word is folded zero-padded (every frame of a stream has the same row
/// width, so the padding never makes two rows equal).
#[must_use]
pub fn chroma_mark(chroma: StoredChroma<'_>) -> u64 {
    let state = 0u64;
    match chroma {
        StoredChroma::Planar { u, v } => fold_plane(fold_plane(state, &u), &v),
        StoredChroma::Interleaved(uv) => fold_plane(state, &uv),
    }
}

/// The mark of all of an input's luma, every row in order (module docs,
/// "Whole luma"): frame hold's exact test where the reconstruction shown is
/// not at hand to compare with.
#[must_use]
pub fn luma_mark(luma: &PlaneView<'_>) -> u64 {
    fold_plane(0, luma)
}

/// `state` with every sample of `view` folded in, row by row ([`step`]).
fn fold_plane(mut state: u64, view: &PlaneView<'_>) -> u64 {
    for y in 0..view.height() {
        let (words, tail) = view.row(y)[..view.width()].as_chunks::<WORD>();
        for word in words {
            state = step(state, u64::from_le_bytes(*word));
        }
        if !tail.is_empty() {
            let mut last = [0u8; WORD];
            last[..tail.len()].copy_from_slice(tail);
            state = step(state, u64::from_le_bytes(last));
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::{PERIOD, RowMarks, WORD, chroma_mark, luma_mark};
    use nc_common::{PlaneView, SourcePart, StoredChroma};

    /// A 16x8 block row of `samples` repeated.
    fn marks_of(rows: &[[u8; 16]]) -> RowMarks {
        let mut marks = RowMarks::default();
        for samples in rows {
            let data: Vec<u8> = samples.iter().copied().cycle().take(16 * 8).collect();
            let view = PlaneView::new(&data, 16, 16, 8).unwrap();
            marks.push(&[SourcePart { x: 0, y: 0, view }]);
        }
        marks
    }

    #[test]
    fn equal_rows_have_equal_marks_and_a_permutation_within_a_block_has_not() {
        let stripes = [220, 220, 220, 220, 32, 32, 32, 32].repeat(2);
        let swapped = [32, 32, 32, 32, 220, 220, 220, 220].repeat(2);
        let (stripes, swapped): ([u8; 16], [u8; 16]) =
            (stripes.try_into().unwrap(), swapped.try_into().unwrap());
        let ours = marks_of(&[stripes, stripes]);
        assert!(ours.equal_over(&marks_of(&[stripes, stripes]), 0..2 * PERIOD));
        // The same sum and spread in every block, other samples.
        let theirs = marks_of(&[stripes, swapped]);
        assert!(ours.equal_over(&theirs, 0..PERIOD));
        assert!(!ours.equal_over(&theirs, 0..2 * PERIOD));
        // Rows between marked ones hold no mark to differ.
        assert!(ours.equal_over(&theirs, 1..PERIOD));
        assert!(!ours.equal_over(&theirs, PERIOD..PERIOD + 1));
    }

    /// A 5x3 plane of `samples`: a partial word at each row's end.
    fn view(samples: &[u8]) -> PlaneView<'_> {
        PlaneView::new(samples, 5, 5, 3).unwrap()
    }

    #[test]
    fn a_change_in_either_chroma_plane_changes_the_chroma_mark() {
        let flat = [128u8; 5 * 3];
        let mut changed = flat;
        changed[14] = 129;
        let planar = |u, v| chroma_mark(StoredChroma::Planar { u, v });
        let same = planar(view(&flat), view(&flat));
        assert_eq!(same, planar(view(&flat), view(&flat)));
        assert_ne!(same, planar(view(&changed), view(&flat)), "U changed");
        assert_ne!(same, planar(view(&flat), view(&changed)), "V changed");
        let interleaved = |uv| chroma_mark(StoredChroma::Interleaved(uv));
        assert_ne!(interleaved(view(&flat)), interleaved(view(&changed)));
    }

    #[test]
    fn top_bit_flips_never_cancel() {
        // A dotted line one sample wide (every other row black) on grey,
        // and the same line one row lower: each row's change is the top
        // bit of a word's eighth sample, in an even number of rows.
        const W: usize = 48;
        const H: usize = 32;
        let dotted = |first: usize| {
            let mut plane = vec![128u8; W * H];
            for y in (first..H).step_by(2) {
                plane[y * W + 39] = 0;
            }
            plane
        };
        let view = |samples: &[u8]| luma_mark(&PlaneView::new(samples, W, W, H).unwrap());
        let (line, lower) = (dotted(0), dotted(1));
        assert_ne!(view(&line), view(&lower));
        // Two changes of one word's top bit in different rows.
        let mut two = vec![128u8; W * H];
        two[7] ^= 0x80;
        two[2 * W + 7] ^= 0x80;
        assert_ne!(view(&two), view(&vec![128u8; W * H]));
    }

    #[test]
    fn a_row_not_marked_yet_is_not_equal() {
        let row = [7u8; 16];
        let (one, two) = (marks_of(&[row]), marks_of(&[row, row]));
        assert!(one.equal_over(&two, 0..PERIOD));
        assert!(!one.equal_over(&two, 0..2 * PERIOD));
        assert!(!two.equal_over(&one, PERIOD..2 * PERIOD));
    }

    /// A deterministic test generator (`SplitMix64`).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        /// A sample value other than `old`.
        fn other(&mut self, old: u8) -> u8 {
            old.wrapping_add(1 + self.below(255) as u8)
        }
    }

    const PW: usize = 64;
    const PH: usize = 16;

    fn plane_mark(samples: &[u8]) -> u64 {
        luma_mark(&PlaneView::new(samples, PW, PW, PH).unwrap())
    }

    /// `samples` with the samples at `at` replaced by `change`.
    fn changed(samples: &[u8], at: &[usize], mut change: impl FnMut(u8) -> u8) -> Vec<u8> {
        let mut out = samples.to_vec();
        for &i in at {
            out[i] = change(out[i]);
        }
        out
    }

    /// Positions of 2 to 4 changed samples: random anywhere, the same
    /// column in different rows, inside adjacent words, and top-bit flips
    /// of a word's last sample with one in the next word (the reviewer's
    /// cancelling cases).
    fn change_sets(rng: &mut Rng) -> Vec<Vec<usize>> {
        let mut sets = Vec::new();
        for count in 2..=4 {
            for _ in 0..1500 {
                let mut at: Vec<usize> = (0..count).map(|_| rng.below(PW * PH)).collect();
                at.sort_unstable();
                at.dedup();
                sets.push(at);
                let x = rng.below(PW);
                let mut rows: Vec<usize> = (0..count).map(|_| rng.below(PH)).collect();
                rows.sort_unstable();
                rows.dedup();
                sets.push(rows.iter().map(|y| y * PW + x).collect());
                let word = rng.below(PW * PH / WORD - 1) * WORD;
                let mut near: Vec<usize> = (0..count).map(|_| word + rng.below(2 * WORD)).collect();
                near.sort_unstable();
                near.dedup();
                sets.push(near);
            }
        }
        sets
    }

    #[test]
    fn every_small_change_changes_the_mark() {
        let mut rng = Rng(0x6E61_6E6F);
        let flat = vec![128u8; PW * PH];
        let noise: Vec<u8> = (0..PW * PH).map(|_| rng.next() as u8).collect();
        for plane in [&flat, &noise] {
            let mark = plane_mark(plane);
            assert_eq!(mark, plane_mark(&plane.clone()));
            for i in 0..PW * PH {
                for flip in [0x80u8, 0x01, 0xFF] {
                    let one = changed(plane, &[i], |v| v ^ flip);
                    assert_ne!(mark, plane_mark(&one), "sample {i} xor {flip:#x}");
                }
            }
            for at in change_sets(&mut rng) {
                let any = changed(plane, &at, |v| rng.other(v));
                assert_ne!(mark, plane_mark(&any), "random change at {at:?}");
                let top = changed(plane, &at, |v| v ^ 0x80);
                assert_ne!(mark, plane_mark(&top), "top bits at {at:?}");
            }
            // A word's last sample's top bit with each sample's top bit of
            // the next word, in 1 to 4 rows (the moving U line).
            for x in (WORD - 1..PW - WORD).step_by(WORD) {
                for next in x + 1..=x + WORD {
                    for rows in 1..=4 {
                        let at: Vec<usize> = (0..rows)
                            .flat_map(|y| [y * PW + x, y * PW + next])
                            .collect();
                        let top = changed(plane, &at, |v| v ^ 0x80);
                        assert_ne!(mark, plane_mark(&top), "top bits at {at:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_review_fixtures_change_the_marks() {
        let grey = vec![128u8; PW * PH];
        // One-sample stripes inverting phase in a 16-sample-wide patch.
        let stripes = |phase: usize| {
            let mut p = grey.clone();
            for y in 0..PH {
                for x in 16..32 {
                    p[y * PW + x] = if (x + phase).is_multiple_of(2) {
                        40
                    } else {
                        200
                    };
                }
            }
            p
        };
        assert_ne!(plane_mark(&stripes(0)), plane_mark(&stripes(1)));
        let dotted = |first: usize| {
            changed(
                &grey,
                &(0..PH)
                    .filter(|y| y % 2 == first)
                    .map(|y| y * PW + 39)
                    .collect::<Vec<_>>(),
                |_| 0,
            )
        };
        assert_ne!(plane_mark(&dotted(0)), plane_mark(&dotted(1)));
        // A U line at column 7, then column 11 (review 2026-12-05, round 4).
        let line = |x: usize| {
            changed(
                &grey,
                &(0..PH).map(|y| y * PW + x).collect::<Vec<_>>(),
                |_| 0,
            )
        };
        let planar = |u: &[u8]| {
            chroma_mark(StoredChroma::Planar {
                u: PlaneView::new(u, PW, PW, PH).unwrap(),
                v: PlaneView::new(&grey, PW, PW, PH).unwrap(),
            })
        };
        assert_ne!(planar(&line(7)), planar(&line(11)));
        // The same as block-row marks of a luma plane.
        let rows = |p: &[u8]| {
            let mut marks = RowMarks::default();
            for band in p.chunks(PW * 8) {
                let view = PlaneView::new(band, PW, PW, 8).unwrap();
                marks.push(&[SourcePart { x: 0, y: 0, view }]);
            }
            marks
        };
        assert!(!rows(&line(7)).equal_over(&rows(&line(11)), 0..1));
    }
}
