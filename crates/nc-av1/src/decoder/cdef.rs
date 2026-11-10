//! CDEF of decoded frames (AV1 §7.15) from the decoder's own state: the
//! strength set each 64x64 filter block reads (`cdef_idx`, §5.11.56, -1
//! where no block of it codes one) and which 8x8 units have a non-skipped
//! 4x4 (libaom `is_8x8_block_skip`). Any number of strength sets
//! (`cdef_bits` up to 3) is supported; the filter and direction search are
//! nc-dsp's, as the encoder's [`crate::cdef`] uses them.
use super::frame_header::CdefParams;
use crate::cdef::adjust_strength;
use nc_common::{Picture, PlaneIndex, PlaneViewMut};
use nc_dsp::{CDEF_PADDING, CdefBlock, CdefSource, Dsp};

/// 4x4 units per 8x8 CDEF unit and per 64x64 filter block, log2.
const UNIT_MI_LOG2: usize = 1;
const FILTER_BLOCK_MI_LOG2: usize = 4;
/// Luma samples per 8x8 unit and per filter block.
const UNIT_SIZE: usize = 8;
const FILTER_BLOCK_SIZE: usize = 64;
/// `cdef_idx` of a filter block without a coded index: not filtered.
const NO_INDEX: i8 = -1;

/// The per-frame CDEF state the block layer fills.
#[derive(Debug, Default)]
pub(super) struct CdefMap {
    /// Filter blocks per row.
    columns: usize,
    /// `cdef_idx` per filter block.
    index: Vec<i8>,
    /// 8x8 units per row.
    unit_columns: usize,
    /// Units with a non-skipped 4x4 block.
    coded: Vec<bool>,
}

impl CdefMap {
    /// Clear the map for a frame of `mi_cols` x `mi_rows` 4x4 units.
    pub(super) fn start_frame(&mut self, mi_cols: usize, mi_rows: usize) {
        let blocks = |mi: usize| mi.div_ceil(1 << FILTER_BLOCK_MI_LOG2);
        let units = |mi: usize| mi.div_ceil(1 << UNIT_MI_LOG2);
        self.columns = blocks(mi_cols);
        self.index.clear();
        self.index.resize(self.columns * blocks(mi_rows), NO_INDEX);
        self.unit_columns = units(mi_cols);
        self.coded.clear();
        self.coded.resize(self.unit_columns * units(mi_rows), false);
    }
    /// Whether the filter block holding 4x4 unit (`mi_col`, `mi_row`)
    /// still needs its `cdef_idx`.
    pub(super) fn needs_index(&self, mi_col: usize, mi_row: usize) -> bool {
        self.index[self.block(mi_col, mi_row)] == NO_INDEX
    }
    /// Set `cdef_idx` of every filter block a block of `w4` x `h4` units
    /// at (`mi_col`, `mi_row`) covers (a 128-wide block covers several).
    pub(super) fn set_index(
        &mut self,
        (mi_col, mi_row): (usize, usize),
        (w4, h4): (usize, usize),
        index: i8,
    ) {
        let step = 1 << FILTER_BLOCK_MI_LOG2;
        for row in (mi_row..mi_row + h4).step_by(step) {
            for col in (mi_col..mi_col + w4).step_by(step) {
                if let Some(i) = self.block_inside(col, row) {
                    self.index[i] = index;
                }
            }
        }
    }
    /// Record a non-skipped block of `w4` x `h4` units at (`mi_col`,
    /// `mi_row`).
    pub(super) fn coded_block(
        &mut self,
        (mi_col, mi_row): (usize, usize),
        (w4, h4): (usize, usize),
    ) {
        let first = mi_col >> UNIT_MI_LOG2;
        let last = ((mi_col + w4 - 1) >> UNIT_MI_LOG2).min(self.unit_columns - 1);
        let rows = self.coded.len() / self.unit_columns;
        for row in (mi_row >> UNIT_MI_LOG2)..=((mi_row + h4 - 1) >> UNIT_MI_LOG2).min(rows - 1) {
            let start = row * self.unit_columns;
            self.coded[start + first..=start + last].fill(true);
        }
    }
    fn block(&self, mi_col: usize, mi_row: usize) -> usize {
        (mi_row >> FILTER_BLOCK_MI_LOG2) * self.columns + (mi_col >> FILTER_BLOCK_MI_LOG2)
    }
    fn block_inside(&self, mi_col: usize, mi_row: usize) -> Option<usize> {
        let i = self.block(mi_col, mi_row);
        ((mi_col >> FILTER_BLOCK_MI_LOG2) < self.columns && i < self.index.len()).then_some(i)
    }
}

/// An 8x8 unit to filter: its luma position, strength set, direction and
/// directional contrast.
#[derive(Debug, Clone, Copy)]
struct Unit {
    x: usize,
    y: usize,
    set: usize,
    dir: u8,
    var: i32,
}

/// Apply CDEF to `recon` in place with the frame's strength sets.
/// `storage` keeps the unfiltered samples of the plane being filtered.
pub(super) fn apply(
    dsp: &Dsp,
    recon: &mut Picture,
    map: &CdefMap,
    params: &CdefParams,
    storage: &mut CdefSource,
) {
    let sets = 1 << params.bits;
    let filters =
        |s: usize| params.y_pri[s] | params.y_sec[s] | params.uv_pri[s] | params.uv_sec[s] != 0;
    if !(0..sets).any(filters) {
        return;
    }
    // Directions come from the unfiltered luma, so every unit's is found
    // before any plane changes, and only where a primary strength uses it.
    let luma = recon.plane(PlaneIndex::Y).view();
    // Sized up front: grown push by push, the reallocations copied ~30M
    // bytes per crowd 720p stream (and their cost moved with heap layout).
    let mut units = Vec::with_capacity(map.coded.len());
    for (i, &coded) in map.coded.iter().enumerate() {
        if !coded {
            continue;
        }
        let (x, y) = (
            (i % map.unit_columns) * UNIT_SIZE,
            (i / map.unit_columns) * UNIT_SIZE,
        );
        let index = map.index[(y / FILTER_BLOCK_SIZE) * map.columns + x / FILTER_BLOCK_SIZE];
        if index == NO_INDEX || !filters(index as usize) {
            continue;
        }
        let set = index as usize;
        let (dir, var) = if params.y_pri[set] != 0 || params.uv_pri[set] != 0 {
            dsp.cdef_find_dir(&luma, (x, y))
        } else {
            (0, 0)
        };
        units.push(Unit {
            x,
            y,
            set,
            dir,
            var,
        });
    }
    for plane in PlaneIndex::ALL {
        let blocks = plane_blocks(&units, params, plane);
        if blocks.is_empty() {
            continue;
        }
        let chroma = plane != PlaneIndex::Y;
        let filter = PlaneFilter {
            size: UNIT_SIZE >> usize::from(chroma),
            damping: params.damping - u8::from(chroma),
        };
        filter.apply(
            dsp,
            storage,
            &mut recon.plane_mut(plane).view_mut(),
            &blocks,
        );
    }
}

/// The blocks of one plane that their strength set changes, in raster
/// order, each with its secondary strength.
fn plane_blocks(units: &[Unit], params: &CdefParams, plane: PlaneIndex) -> Vec<(u8, CdefBlock)> {
    let chroma = plane != PlaneIndex::Y;
    let shift = usize::from(chroma);
    let mut blocks = Vec::with_capacity(units.len());
    blocks.extend(units.iter().filter_map(|unit| {
        let s = unit.set;
        let (pri, sec) = if chroma {
            (params.uv_pri[s], params.uv_sec[s])
        } else {
            (params.y_pri[s], params.y_sec[s])
        };
        let adjusted = if chroma {
            i32::from(pri)
        } else {
            adjust_strength(i32::from(pri), unit.var)
        };
        (adjusted != 0 || sec != 0).then(|| {
            let block = CdefBlock {
                x: unit.x >> shift,
                y: unit.y >> shift,
                pri: adjusted as u8,
                dir: if pri == 0 { 0 } else { unit.dir },
            };
            (sec, block)
        })
    }));
    blocks
}

/// Block size and damping shared by a plane's blocks.
struct PlaneFilter {
    size: usize,
    damping: u8,
}

impl PlaneFilter {
    /// Filter `blocks` of `plane` in place, one 64x64 filter-block row at
    /// a time: each band's unfiltered rows are copied into `storage` just
    /// before it is filtered (the encoder's banding), and the band's
    /// blocks are filtered in one call per secondary strength.
    fn apply(
        &self,
        dsp: &Dsp,
        storage: &mut CdefSource,
        plane: &mut PlaneViewMut<'_>,
        blocks: &[(u8, CdefBlock)],
    ) {
        let band = FILTER_BLOCK_SIZE * self.size / UNIT_SIZE;
        storage.start(plane.width(), plane.height());
        let mut group = Vec::with_capacity(blocks.len());
        let mut rest = blocks;
        while let Some((_, first)) = rest.first() {
            let band_end = (first.y / band + 1) * band;
            let (now, later) = rest.split_at(rest.partition_point(|(_, b)| b.y < band_end));
            storage.fill_rows_to(&plane.as_view(), band_end + CDEF_PADDING);
            // The secondary strengths in the band (0..=4), as bits.
            let secondaries = now.iter().fold(0u8, |bits, &(sec, _)| bits | 1 << sec);
            for sec in (0..u8::BITS as u8).filter(|&sec| secondaries & (1 << sec) != 0) {
                group.clear();
                group.extend(now.iter().filter(|&&(s, _)| s == sec).map(|&(_, b)| b));
                dsp.cdef_filter_blocks(self.size, storage, &group, sec, self.damping, plane);
            }
            rest = later;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_cover_large_blocks_and_skips_are_per_8x8() {
        let mut map = CdefMap::default();
        // 160x72 luma: 3x2 filter blocks, 20x9 units.
        map.start_frame(40, 18);
        assert!(map.needs_index(17, 3));
        map.set_index((0, 0), (32, 32), 2);
        assert_eq!(map.index, vec![2, 2, -1, 2, 2, -1]);
        map.coded_block((3, 5), (1, 1));
        assert!(map.coded[2 * 20 + 1]);
        assert_eq!(map.coded.iter().filter(|&&c| c).count(), 1);
        map.coded_block((36, 16), (8, 4));
        assert_eq!(map.coded.iter().filter(|&&c| c).count(), 3);
    }
}
