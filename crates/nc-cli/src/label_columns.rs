//! The label dump's columns (`--label-dump`, `label_dump.rs`): the one place
//! a column is declared. Each entry names the column, its numpy type and row
//! shape, and how a record writes its row; the writer emits every entry as
//! `<table>/<name>.npy` and lists them in `labels.json`, which is the schema
//! the reader (`eval/nceval/nndata`) checks each shard against. Adding a column
//! is one line here (and the value in `nc_encoder::labels`).

use nc_encoder::labels::cell_stats;
use nc_encoder::labels::{
    CANDIDATE_SLOTS, CellGrid, CellLabel, FrameContext, GATE_INPUTS, IntraTrialLabel, LeafLabel,
    MOTION_GRID, NO_SKIP_VECTOR, NodeLabel, PATCH_SIDE, PlanLabel, STOP_INPUTS, SkipVectorEvidence,
    StaticTrialLabel, SuperblockLabel, TRIAL_INPUTS,
};

/// A row shape entry standing for the shard's tool-slot count (`labels.json`
/// `tools`: the preset, then each `--label-tool`).
pub const TOOLS: usize = usize::MAX;

/// A value written little-endian into a column row.
pub trait Le {
    fn put(&self, out: &mut Vec<u8>);
}

macro_rules! le_number {
    ($($t:ty),*) => {$(
        impl Le for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
    )*};
}

le_number!(u8, i8, i16, u16, u32, i32, u64, f32);

impl Le for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
}

impl<T: Le, const N: usize> Le for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for v in self {
            v.put(out);
        }
    }
}

impl<T: Le> Le for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        for v in self {
            v.put(out);
        }
    }
}

impl<T: Le> Le for Box<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (**self).put(out);
    }
}

/// Where a record sits in the shard: its frame, and the shard rows the
/// frame's superblock and node indices start at.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place {
    pub frame: u32,
    pub sb_base: u32,
    pub node_base: i32,
}

/// The cell statistics of the source alone (`nc_analysis::cell_stats`): the
/// same for every rung and rate of a clip, so a released version stores them
/// once per clip (`nceval.nndata` patch store).
const SOURCE_FEATURES: [usize; 12] = [
    cell_stats::MEAN,
    cell_stats::VARIANCE,
    cell_stats::GRADIENT,
    cell_stats::HOG,
    cell_stats::HOG + 1,
    cell_stats::HOG + 2,
    cell_stats::HOG + 3,
    cell_stats::HOG + 4,
    cell_stats::HOG + 5,
    cell_stats::HOG + 6,
    cell_stats::HOG + 7,
    cell_stats::NOISE_FLOOR,
];
/// The cell statistics against the reference: they depend on the coding.
const MOTION_FEATURES: [usize; 3] = [
    cell_stats::ZERO_SAD,
    cell_stats::VECTOR_SAD,
    cell_stats::RESIDUAL_ENERGY,
];

/// The `features` of every cell of `grid`, in grid order.
fn cells(grid: &CellGrid, features: &[usize]) -> Vec<u16> {
    grid.iter()
        .flatten()
        .flat_map(|cell| features.iter().map(|&f| cell[f]))
        .collect()
}

/// One column of a table whose records are `R`.
pub struct Spec<R> {
    pub name: &'static str,
    /// numpy `descr`.
    pub dtype: &'static str,
    /// Per-row shape ([`TOOLS`] for the tool count).
    pub shape: &'static [usize],
    pub put: fn(&R, Place, &mut Vec<u8>),
}

/// `col!(name, dtype, [shape], |record, place| value)`.
macro_rules! col {
    ($name:literal, $dtype:literal, [$($d:expr),*], |$r:pat_param, $p:pat_param| $value:expr) => {
        Spec {
            name: $name,
            dtype: $dtype,
            shape: &[$($d),*],
            put: |$r, $p, out| Le::put(&$value, out),
        }
    };
}

pub const FRAME: &[Spec<FrameContext>] = &[
    col!("index", "<u4", [], |r, _| u32::try_from(r.index)
        .unwrap_or(u32::MAX)),
    col!("key", "|u1", [], |r, _| r.key),
    col!("temporal_layer", "|u1", [], |r, _| r.temporal_layer),
    col!("key_distance", "<u4", [], |r, _| r.key_distance),
    col!("reference_distance", "<u4", [], |r, _| r.reference_distance),
    col!("quantizer", "<u4", [], |r, _| r.quantizer),
    col!("step", "<f4", [], |r, _| r.step),
    col!("lambda", "<f4", [], |r, _| r.lambda),
    col!("noise_sigma", "<f4", [], |r, _| r.noise_sigma),
    col!("rate", "<f4", [4], |r, _| r.rate),
    col!("width", "<u4", [], |r, _| r.width),
    col!("height", "<u4", [], |r, _| r.height),
    col!("superblock_log2", "|u1", [], |r, _| r.superblock_log2),
    col!("min_block_log2", "|u1", [], |r, _| r.min_block_log2),
];

pub const SB: &[Spec<SuperblockLabel>] = &[
    col!("frame", "<u4", [], |_, p| p.frame),
    col!("x", "<u4", [], |r, _| r.x),
    col!("y", "<u4", [], |r, _| r.y),
    col!("inside", "|u1", [], |r, _| r.inside),
    col!("cost", "<f4", [], |r, _| r.cost),
    col!("ns", "<u8", [], |r, _| r.ns),
    col!("luma_mean", "<f4", [], |r, _| r.features.luma_mean),
    col!("luma_variance", "<f4", [], |r, _| r.features.luma_variance),
    col!("gradient", "<f4", [2], |r, _| r.features.gradient),
    col!("coherence", "<f4", [], |r, _| r.features.coherence),
    col!("block_variance", "<f4", [2], |r, _| r
        .features
        .block_variance),
    col!("static_share", "<f4", [], |r, _| r.features.static_share),
    col!("still", "<f4", [2], |r, _| r.features.still),
    col!("zero_sad", "<f4", [], |r, _| r.features.zero_sad),
    col!("best_sad", "<f4", [], |r, _| r.features.best_sad),
    col!("motion", "<f4", [4], |r, _| r.features.motion),
    col!("search_vector", "<i2", [2], |r, _| r.features.search_vector),
    col!("skip_vector", "<i2", [2], |r, _| r.features.skip_vector),
    col!("analysis_search", "<i2", [8], |r, _| r
        .features
        .analysis_search),
    col!("gated_per_sample", "<f4", [], |r, _| r
        .features
        .gated_per_sample),
    col!(
        "search_compare",
        "<i4",
        [nc_encoder::labels::SEARCH_COMPARE_COLUMNS],
        |r, _| r.features.search_compare
    ),
    col!("residual_energy", "<f4", [], |r, _| r
        .features
        .residual_energy),
    col!("second_residual", "<f4", [2], |r, _| r
        .features
        .second_residual),
    col!("block_sad", "<f4", [MOTION_GRID, MOTION_GRID], |r, _| r
        .features
        .block_sad),
    col!("block_mv", "<f4", [MOTION_GRID, MOTION_GRID, 2], |r, _| r
        .features
        .block_mv),
    col!(
        "cell_source",
        "<u2",
        [MOTION_GRID, MOTION_GRID, SOURCE_FEATURES.len()],
        |r, _| { cells(&r.cell_stats, &SOURCE_FEATURES) }
    ),
    col!(
        "cell_motion",
        "<u2",
        [MOTION_GRID, MOTION_GRID, MOTION_FEATURES.len()],
        |r, _| { cells(&r.cell_stats, &MOTION_FEATURES) }
    ),
    col!("has_gate_inputs", "|u1", [], |r, _| r.gate_inputs.is_some()),
    col!("gate_inputs", "|u1", [GATE_INPUTS], |r, _| r
        .gate_inputs
        .unwrap_or([0; GATE_INPUTS])),
    col!("gate_sads", "<u4", [5], |r, _| r.gate_sads),
    col!("patch", "|u1", [PATCH_SIDE, PATCH_SIDE], |r, _| r.patch),
    col!("residual", "<i2", [PATCH_SIDE, PATCH_SIDE], |r, _| r
        .residual),
    col!("tool_cost", "<f4", [TOOLS], |r, _| r.tool_cost),
    col!("tool_ns", "<u8", [TOOLS], |r, _| r.tool_ns),
    col!("tool_work", "<u8", [TOOLS], |r, _| r.tool_work),
    col!("tool_positions", "<u4", [TOOLS], |r, _| r.tool_positions),
];

pub const NODE: &[Spec<NodeLabel>] = &[
    col!("frame", "<u4", [], |_, p| p.frame),
    col!("trial", "|u1", [], |r, _| r.trial),
    col!("sb", "<u4", [], |r, p| p.sb_base + r.superblock),
    col!("parent", "<i4", [], |r, p| if r.parent < 0 {
        -1
    } else {
        p.node_base + r.parent
    }),
    col!("x", "<u4", [], |r, _| r.x),
    col!("y", "<u4", [], |r, _| r.y),
    col!("log2", "|u1", [], |r, _| r.log2),
    col!("planned", "|u1", [], |r, _| r.planned),
    col!("chosen", "|u1", [], |r, _| r.chosen),
    col!("eligible", "|u1", [], |r, _| r.eligible),
    col!("admitted", "|u1", [], |r, _| r.admitted),
    col!("abandoned", "|u1", [], |r, _| r.abandoned),
    col!("plan_margin", "<f4", [], |r, _| r.plan_margin),
    col!("plan_costs", "<f4", [2], |r, _| r.plan_costs),
    col!("gates", "|u1", [], |r, _| r.gates),
    col!("context", "|i1", [2], |r, _| r.context),
    col!("final_context", "|i1", [2], |r, _| r.final_context),
    col!("has_inputs", "|u1", [], |r, _| r.inputs.is_some()),
    col!("inputs", "|u1", [TRIAL_INPUTS], |r, _| r
        .inputs
        .unwrap_or_default()),
    col!("has_stop_inputs", "|u1", [], |r, _| r.stop_inputs.is_some()),
    col!("stop_inputs", "|u1", [STOP_INPUTS], |r, _| r
        .stop_inputs
        .unwrap_or([0; STOP_INPUTS])),
    col!("search", "<f4", [4], |r, _| r.search),
    col!("pre", "<f4", [5], |r, _| r.pre),
    col!("first", "<f4", [3], |r, _| r.first),
    col!("cost", "<f4", [CANDIDATE_SLOTS], |r, _| r.cost),
    col!("ns", "<u8", [CANDIDATE_SLOTS], |r, _| r.ns),
    col!("distortion", "<f4", [CANDIDATE_SLOTS], |r, _| r.distortion),
    col!("bits", "<f4", [CANDIDATE_SLOTS], |r, _| r.bits),
    col!("cand_work", "<u8", [CANDIDATE_SLOTS], |r, _| r.work),
    col!("cand_positions", "<u4", [CANDIDATE_SLOTS], |r, _| r
        .positions),
    col!("nonzero", "<u2", [CANDIDATE_SLOTS], |r, _| r.nonzero),
    col!("tx_blocks", "<u2", [CANDIDATE_SLOTS], |r, _| r.tx_blocks),
    col!("max_tx", "|u1", [CANDIDATE_SLOTS], |r, _| r.max_tx),
];

pub const PLAN: &[Spec<PlanLabel>] = &[
    col!("frame", "<u4", [], |_, p| p.frame),
    col!("x", "<u4", [], |r, _| r.x),
    col!("y", "<u4", [], |r, _| r.y),
    col!("log2", "|u1", [], |r, _| r.log2),
    col!("flags", "|u1", [], |r, _| r.flags),
    col!("area", "<f4", [], |r, _| r.area),
    col!("search_mv", "<i2", [2], |r, _| r.search_mv),
    col!("search", "<f4", [2], |r, _| r.search),
    col!("zero", "<f4", [2], |r, _| r.zero),
    col!("lambda", "<f4", [], |r, _| r.lambda),
    col!("leaf_bits", "<f4", [], |r, _| r.leaf_bits),
    col!("split_bits", "<f4", [], |r, _| r.split_bits),
    col!("bias", "<f4", [], |r, _| r.bias),
    col!("selector", "<f4", [], |r, _| r.selector),
    col!("superblock_terms", "<f4", [5], |r, _| r.superblock_terms),
    col!("leaf_cost", "<f4", [], |r, _| r.leaf_cost),
];

pub const LEAF: &[Spec<LeafLabel>] = &[
    col!("frame", "<u4", [], |_, p| p.frame),
    col!("sb", "<u4", [], |r, p| p.sb_base + r.superblock),
    col!("x", "<u4", [], |r, _| r.x),
    col!("y", "<u4", [], |r, _| r.y),
    col!("log2", "|u1", [2], |r, _| r.log2),
    col!("mode", "|u1", [], |r, _| r.mode),
    col!("skip", "|u1", [], |r, _| r.skip),
    col!("mv", "<i2", [2], |r, _| r.mv),
    col!("qp_offset", "<i2", [], |r, _| r.qp_offset),
    col!("positions", "<u2", [], |r, _| r.positions),
    col!("static_block", "|u1", [], |r, _| r.static_block),
    col!("search", "|u1", [], |r, _| r.search),
    col!("copied", "|u1", [], |r, _| r.copied),
    col!("reuse_offset", "<f4", [], |r, _| r.reuse_offset),
    // `--label-intra-trials` (`IntraTrialLabel`): zero or NaN where absent.
    col!("has_intra_trial", "|u1", [], |r, _| r.intra_trial.is_some()),
    col!("trial_source_energy", "<f4", [], |r, _| trial(r, |t| t
        .source_energy)),
    col!("trial_source_mae", "<u4", [], |r, _| r
        .intra_trial
        .map_or(0, |t| t.source_mae)),
    col!("trial_inter_sad", "<u4", [], |r, _| r
        .intra_trial
        .map_or(0, |t| t.inter_sad)),
    col!("trial_residual", "<f4", [], |r, _| trial(r, |t| t.residual)),
    col!("trial_lambda", "<f4", [], |r, _| trial(r, |t| t.lambda)),
    col!("trial_dc_cost", "<f4", [], |r, _| trial(r, |t| t.dc_cost)),
    col!("trial_directional_cost", "<f4", [], |r, _| trial(r, |t| t
        .directional_cost)),
    col!("trial_inter_cost", "<f4", [], |r, _| trial(r, |t| t
        .inter_cost)),
    col!("trial_gate_open", "|u1", [], |r, _| r
        .intra_trial
        .is_some_and(|t| t.gate_open)),
    col!("trial_loss", "<f4", [], |r, _| trial(r, |t| t.loss)),
    // `--label-static-trials` (`StaticTrialLabel`): zero or NaN where absent.
    col!("has_static_trial", "|u1", [], |r, _| r
        .static_trial
        .is_some()),
    col!("static_sads", "<u4", [6], |r, _| r.static_trial.map_or(
        [0; 6],
        |t| [
            t.sads.luma,
            t.sads.luma_cell,
            t.sads.luma_block,
            t.sads.chroma,
            t.sads.chroma_cell,
            t.sads.chroma_block
        ]
    )),
    col!("static_limits", "<u4", [3], |r, _| r
        .static_trial
        .map_or([0; 3], |t| t.limits)),
    col!("static_low", "<u4", [6], |r, _| r.static_trial.map_or(
        [0; 6],
        |t| [
            t.low.luma_dc,
            t.low.luma_low,
            t.low.luma_ac,
            t.low.chroma_dc,
            t.low.chroma_low,
            t.low.chroma_ac
        ]
    )),
    col!("static_dead_zones", "<f4", [2], |r, _| r
        .static_trial
        .map_or([f32::NAN; 2], |t| t.dead_zones)),
    col!("static_step", "<f4", [], |r, _| static_trial(r, |t| t.step)),
    col!("static_lambda", "<f4", [], |r, _| static_trial(r, |t| t
        .lambda)),
    col!("static_copy_error", "<f4", [], |r, _| static_trial(
        r,
        |t| t.copy_error
    )),
    col!("static_coded_error", "<f4", [], |r, _| static_trial(
        r,
        |t| t.coded_error
    )),
    col!("static_coded_bits", "<f4", [], |r, _| static_trial(
        r,
        |t| t.coded_bits
    )),
    col!("static_analysis_sad", "<u4", [], |r, _| r
        .static_trial
        .map_or(u32::MAX, |t| t.analysis_sad)),
    // The codec's skip vector and the evidence against the reference
    // displaced by it (`StaticTrialLabel::at_skip`; NaN error where absent).
    col!("static_skip_mv", "<i2", [2], |r, _| r
        .static_trial
        .map_or(NO_SKIP_VECTOR, |t| t.skip_mv)),
    col!("static_analysis_mv", "<i2", [2], |r, _| r
        .static_trial
        .map_or([0; 2], |t| t.analysis_mv)),
    col!("static_analysis_best_sad", "<u4", [], |r, _| r
        .static_trial
        .map_or(u32::MAX, |t| t.analysis_best_sad)),
    col!("static_skip_sads", "<u4", [6], |r, _| at_skip(r).map_or(
        [0; 6],
        |t| [
            t.sads.luma,
            t.sads.luma_cell,
            t.sads.luma_block,
            t.sads.chroma,
            t.sads.chroma_cell,
            t.sads.chroma_block
        ]
    )),
    col!("static_skip_low", "<u4", [6], |r, _| at_skip(r).map_or(
        [0; 6],
        |t| [
            t.low.luma_dc,
            t.low.luma_low,
            t.low.luma_ac,
            t.low.chroma_dc,
            t.low.chroma_low,
            t.low.chroma_ac
        ]
    )),
    col!("static_skip_copy_error", "<f4", [], |r, _| at_skip(r)
        .map_or(f32::NAN, |t| t.copy_error)),
    col!("static_skip_predicted", "|u1", [], |r, _| at_skip(r)
        .is_some_and(|t| t.predicted)),
];

/// A leaf's static evidence at its codec's skip vector, where recorded.
fn at_skip(leaf: &LeafLabel) -> Option<SkipVectorEvidence> {
    leaf.static_trial.and_then(|t| t.at_skip)
}

/// A float field of a leaf's intra trial, NaN without one.
fn trial(leaf: &LeafLabel, field: impl Fn(&IntraTrialLabel) -> f32) -> f32 {
    leaf.intra_trial.as_ref().map_or(f32::NAN, field)
}

/// A float field of a leaf's static trial, NaN without one.
fn static_trial(leaf: &LeafLabel, field: impl Fn(&StaticTrialLabel) -> f32) -> f32 {
    leaf.static_trial.as_ref().map_or(f32::NAN, field)
}

pub const CELL: &[Spec<CellLabel>] = &[
    col!("frame", "<u4", [], |_, p| p.frame),
    col!("x", "<u4", [], |r, _| r.x),
    col!("y", "<u4", [], |r, _| r.y),
    col!("reuse", "<f4", [8], |r, _| r.reuse),
    col!("propagation", "<f4", [3], |r, _| r.propagation),
    col!("still", "<f4", [2], |r, _| r.still),
];
