//! Inter CUs of two prediction units, `PART_2NxN` and `PART_Nx2N`
//! (`hevc.rect_partitions`; HEVC §7.4.9.5).
//!
//! The engine codes such a CU as a rectangular shape whose leaves are its
//! halves (`nc_encoder::ShapeResidual::Shared`): each half is decided and
//! handed over in turn. One transform tree covers the CU (§7.3.8.8), so the
//! first half only leaves its prediction and its motion, which the second
//! half's candidate lists read (§8.5.3.2); the second half's hand-over codes
//! the residual of both and records the CU.
//!
//! Only CUs of 16x16 and up are halved: their halves are whole cells of the
//! 8x8 grid, whose edges the deblocking filter treats (§8.7.2.3), and the
//! 8x4 and 4x8 units, which may not be bi-predicted (§8.5.3.2.2), never
//! arise.

use nc_common::{Picture, PlaneIndex, PlaneViewMut, Source};
use nc_encoder::{Block, PartitionShape};

use super::residual::{copy_square, plane_area};
use super::{CTU_SAMPLES, HevcBackend};
use crate::grid::Cell;
use crate::mvpred::Motion;
use crate::syntax::{CuKind, Item, TransformUnits, UnitMotion};

/// The CU of two units being coded, and its prediction.
#[derive(Debug)]
pub(super) struct Halves {
    open: Option<OpenCu>,
    /// The CU's prediction per plane, rows of the CU's width.
    prediction: [Vec<u8>; 3],
}

/// A CU between its split decision and its second half.
#[derive(Debug, Clone, Copy)]
struct OpenCu {
    cu: Block,
    shape: PartitionShape,
    first: Option<(Motion, UnitMotion)>,
}

impl Halves {
    pub(super) fn new() -> Self {
        Self {
            open: None,
            prediction: [CTU_SAMPLES, CTU_SAMPLES / 4, CTU_SAMPLES / 4].map(|n| vec![0; n]),
        }
    }

    /// Whether a CU waits for a half.
    pub(super) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Forget the open CU (its trial was undone).
    pub(super) fn abandon(&mut self) {
        self.open = None;
    }

    /// Copy the prediction of `part` of `cu`, `planes` (rows of the part's
    /// width), to its place in the CU's.
    fn place(&mut self, cu: &Block, part: &Block, planes: &[Vec<u8>; 3]) {
        for plane in PlaneIndex::ALL {
            let (cu_x, cu_y, side, _) = plane_area(plane, cu);
            let (x, y, width, height) = plane_area(plane, part);
            let out = &mut self.prediction[plane as usize][..side * side];
            let planes = &planes[plane as usize][..width * height];
            if width == side {
                let start = (y - cu_y) * side;
                out[start..start + width * height].copy_from_slice(planes);
                continue;
            }
            let mut out = PlaneViewMut::new(out, side, side, side).expect("a CU fits the buffer");
            // A half is two squares.
            let n = width.min(height);
            for (dx, dy) in [(0, 0), (width - n, height - n)] {
                let from = &planes[dy * width + dx..];
                copy_square(&mut out, (x - cu_x + dx, y - cu_y + dy), n, from, width);
            }
        }
    }
}

impl HevcBackend {
    /// `CodecBackend::write_shape`: CU `cu` is coded as the two units of
    /// `shape`, which follow.
    pub(super) fn open_halves(&mut self, cu: &Block, shape: PartitionShape) {
        self.halves.open = Some(OpenCu {
            cu: *cu,
            shape,
            first: None,
        });
    }

    /// The CUs of two units in the picture last coded.
    #[cfg(test)]
    pub(crate) fn halved_cus(&self) -> usize {
        let halved =
            |item: &&Item| matches!(item, Item::Cu(cu) if matches!(cu.kind, CuKind::Halves { .. }));
        self.items.iter().filter(halved).count()
    }

    /// Code `part`, a half of the open CU, with `motion`, whose prediction
    /// is in `inter_pred`.
    pub(super) fn code_half(
        &mut self,
        part: &Block,
        motion: Motion,
        source: &Source<'_>,
        recon: &mut Picture,
    ) {
        let predictors = self
            .current
            .get(part, motion.ref_idx)
            .unwrap_or_else(|| self.predictors_for(part, motion.ref_idx));
        let (motion, unit) = self.unit_motion(part, motion, &predictors);
        let open = self.halves.open.take().expect("write_shape opened the CU");
        self.halves.place(&open.cu, part, &self.inter_pred);
        let Some(first) = open.first else {
            self.grid.set_unit(part, motion, self.next_cu);
            self.l1_amvp = None;
            // The engine asks for the kept coding leaf by leaf, by position:
            // a half has none of its own (its residual is the CU's), and an
            // undone trial of the square left one at the first half's. What
            // `record_cu` notes for the CU stands there too, not at the
            // second half's.
            self.kept_leaf = None;
            self.halves.open = Some(OpenCu {
                first: Some((motion, unit)),
                ..open
            });
            return;
        };
        self.finish_halves(open, [first, (motion, unit)], source, recon);
    }

    /// Code the residual of the CU `open` from both halves' prediction and
    /// record it with their `units`.
    fn finish_halves(
        &mut self,
        open: OpenCu,
        units: [(Motion, UnitMotion); 2],
        source: &Source<'_>,
        recon: &mut Picture,
    ) {
        std::mem::swap(&mut self.inter_pred, &mut self.halves.prediction);
        let mut tus = TransformUnits::default();
        self.code_inter_residual(&open.cu, source, recon, &mut tus);
        let [(first, first_unit), (second, second_unit)] = units;
        let cell = Cell {
            mv: first.mv,
            ref_idx: first.ref_idx,
            l1: first.l1,
            ..Cell::default()
        };
        self.record_cu(&open.cu, cell, tus.as_slice());
        // An identity of its own: the edge between the halves is a prediction
        // edge to the deblocking filter (§8.7.2.4).
        let [_, second_part, _] = open.shape.parts(&open.cu);
        self.grid.set_unit(&second_part, second, self.next_cu);
        self.next_cu += 1;
        let kind = CuKind::Halves {
            stacked: open.shape.is_horizontal(),
        };
        self.push_cu(&open.cu, kind, tus.as_slice());
        self.items.extend([first_unit, second_unit].map(Item::Unit));
    }
}
