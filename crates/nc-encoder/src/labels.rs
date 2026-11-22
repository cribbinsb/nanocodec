//! Decision labels for learned encoder models (the nn dataset), off by
//! default ([`Encoder::enable_labels`](crate::Encoder::enable_labels)).
//!
//! While on, the engine records per superblock what a model could read
//! before coding it (the context, cheap source and pre-analysis
//! statistics, a downscaled luma patch and the motion-compensated residual
//! patch at the search vector) and what coding it cost (its coded J and wall
//! time); and per node of the RD partition search (`rd_split.rs`), the coded
//! cost and time of every candidate, each coded in full: no bound and no
//! early exit. The search still chooses exactly as the preset would, among
//! the candidates the preset would have coded, so the stream is the
//! preset's own (`docs/analysis/nn-dataset-schema.md`; the dump tooling
//! checks it byte for byte).
//!
//! Records of a coding that rate control re-codes are dropped with it: only
//! the coding that is kept is reported. The front end drains the records
//! after every frame ([`Encoder::take_labels`](crate::Encoder::take_labels))
//! and writes them (`nc-cli` `--label-dump`).

use nc_analysis::MotionAnalysis;
use nc_analysis::preanalysis::PreAnalysis;
use nc_analysis::still::StillMap;
use nc_common::{Picture, PlaneIndex};

use crate::mv::Mv;
use crate::params::ParamOverrides;
use crate::partition::Block;
use crate::shape::PartitionShape;

/// Side of the luma patches, in patch cells: the superblock is averaged
/// down (or sampled up) to this many cells per side.
pub const PATCH_SIDE: usize = 32;
/// Cells of one patch.
pub const PATCH_CELLS: usize = PATCH_SIDE * PATCH_SIDE;
/// Candidate slots of a node: leaf, quad split, then each shape of
/// [`PartitionShape::ALL`] in its order.
pub const CANDIDATE_SLOTS: usize = 2 + PartitionShape::ALL.len();
/// The leaf's slot.
pub const SLOT_LEAF: u8 = 0;
/// The quad split's slot.
pub const SLOT_SPLIT: u8 = 1;
/// No candidate (a node without a planned choice).
pub const SLOT_NONE: u8 = u8::MAX;
/// Inputs of the trial value network per node (`trial_inputs.rs`).
pub const TRIAL_INPUTS: usize = crate::trial_inputs::TRIAL_INPUT_COUNT;
/// [`NodeLabel::gates`]: the margin gate lets a planned leaf try the split.
pub const GATE_MARGIN_DEEPEN: u8 = 1;
/// The margin gate lets a planned split try the leaf.
pub const GATE_MARGIN_MERGE: u8 = 2;
/// The context (and residual) gates let a planned leaf try the split.
pub const GATE_CONTEXT_DEEPEN: u8 = 4;
/// The context gate lets a planned split try the leaf.
pub const GATE_CONTEXT_MERGE: u8 = 8;
/// Pre-analysis and motion statistics are on an 8x8 grid.
const GRID_LOG2: u8 = 3;
/// Quarter samples per luma sample (encoder vectors).
const QUARTER: isize = 4;

/// What enables the dump.
#[derive(Debug, Clone)]
pub struct LabelConfig {
    /// A monotonic clock in nanoseconds, supplied by the front end so the
    /// engine itself never reads time.
    pub clock: fn() -> u64,
    /// The tools labelled per superblock. Each superblock is also coded once
    /// more as the preset codes it (tool slot 0), so every tool's J and time
    /// compare with the preset's own on the same state.
    pub tools: Vec<LabelTool>,
}

/// One tool labelled per superblock: the superblock is coded with these
/// parameters on top of the preset's (the tool flipped from the preset's
/// setting), the rest of the frame as the preset codes it.
#[derive(Debug, Clone)]
pub struct LabelTool {
    /// Its name in the shard.
    pub name: String,
    /// The overrides. Engine groups (`decision.`, `planner.`) apply to the
    /// superblock directly; anything else must be one of the backend's
    /// [`CodecBackend::SUPERBLOCK_PARAMS`](crate::CodecBackend::SUPERBLOCK_PARAMS).
    pub overrides: ParamOverrides,
}

/// Parameter groups the engine reads per superblock.
pub(crate) const ENGINE_PREFIXES: [&str; 2] = ["decision.", "planner."];

impl LabelTool {
    /// Its engine and backend overrides.
    pub(crate) fn split(&self) -> (ParamOverrides, ParamOverrides) {
        let mut engine = ParamOverrides::default();
        let mut backend = ParamOverrides::default();
        for name in self.overrides.names() {
            let value = self.overrides.get(name).expect("a listed name has a value");
            if ENGINE_PREFIXES.iter().any(|p| name.starts_with(p)) {
                engine.set(name, value);
            } else {
                backend.set(name, value);
            }
        }
        (engine, backend)
    }
}

/// The context of one coded frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameContext {
    /// Input frame index.
    pub index: u64,
    /// Whether it is a key frame.
    pub key: bool,
    /// Its temporal layer.
    pub temporal_layer: u8,
    /// The frame quantizer, in the codec's own units.
    pub quantizer: u32,
    /// The mode-decision λ of the frame quantizer (engine cost units).
    pub lambda: f32,
    /// Pre-analysis' noise estimate (σ, luma samples; 0 without analysis).
    pub noise_sigma: f32,
    /// Coded picture size.
    pub width: u32,
    /// Coded picture size.
    pub height: u32,
    /// The codec's superblock size and smallest block (log2).
    pub superblock_log2: u8,
    /// The codec's smallest block (log2).
    pub min_block_log2: u8,
}

/// Cheap statistics of a superblock, known before it is coded.
#[derive(Debug, Clone, Copy, Default)]
pub struct SuperblockFeatures {
    /// Source luma mean.
    pub luma_mean: f32,
    /// Source luma variance (per sample).
    pub luma_variance: f32,
    /// Mean absolute horizontal and vertical luma gradient.
    pub gradient: [f32; 2],
    /// Gradient structure-tensor coherence (0 isotropic, 1 one direction).
    pub coherence: f32,
    /// Mean of the 8x8 luma variances and their spread (std).
    pub block_variance: [f32; 2],
    /// Share of 8x8 cells pre-analysis marks static.
    pub static_share: f32,
    /// Share of 8x8 cells the still map marks still, and their mean run.
    pub still: [f32; 2],
    /// Zero-vector SAD per sample against the last source frame.
    pub zero_sad: f32,
    /// The motion search's best 8x8 SAD per sample.
    pub best_sad: f32,
    /// Mean 8x8 motion vector (luma samples) and its spread (std of x, y).
    pub motion: [f32; 4],
    /// The search vector of the superblock (quarter samples).
    pub search_vector: [i16; 2],
    /// Residual at the search vector: mean square per sample.
    pub residual_energy: f32,
}

/// One superblock's record.
#[derive(Debug, Clone)]
pub struct SuperblockLabel {
    /// Position (luma samples) and size (log2).
    pub x: u32,
    /// Position (luma samples).
    pub y: u32,
    /// Whether it lies wholly inside the coded picture.
    pub inside: bool,
    /// Its features.
    pub features: SuperblockFeatures,
    /// Source luma, [`PATCH_SIDE`] square, row-major.
    pub patch: Box<[u8; PATCH_CELLS]>,
    /// Luma residual at the search vector, as `patch` (0 on key frames).
    pub residual: Box<[i16; PATCH_CELLS]>,
    /// Coded J over the superblock (NaN where it is not priced: picture
    /// edges, codecs without node trials).
    pub cost: f32,
    /// Wall time of coding it, nanoseconds (with the dump's full search).
    pub ns: u64,
    /// Per tool slot (0: the preset; then [`LabelConfig::tools`]): the
    /// superblock's coded J and wall time coded so, the rest of the frame as
    /// the preset codes it (NaN and 0 where not priced).
    pub tool_cost: Vec<f32>,
    /// As `tool_cost`, nanoseconds.
    pub tool_ns: Vec<u64>,
}

/// One searched node's record.
#[derive(Debug, Clone, Copy)]
pub struct NodeLabel {
    /// Index of its superblock in the frame's records.
    pub superblock: u32,
    /// Index of its parent node in the frame's records (-1: none).
    pub parent: i32,
    /// Position (luma samples) and size (log2).
    pub x: u32,
    /// Position.
    pub y: u32,
    /// Size (log2).
    pub log2: u8,
    /// The candidate the preset tries first (its plan), or [`SLOT_NONE`].
    pub planned: u8,
    /// The candidate chosen.
    pub chosen: u8,
    /// Coded J of each candidate slot (NaN: not coded).
    pub cost: [f32; CANDIDATE_SLOTS],
    /// Wall time of coding each slot (its whole subtree), nanoseconds.
    pub ns: [u64; CANDIDATE_SLOTS],
    /// Bit `slot` set: the preset would have coded that candidate (the
    /// choice is the cheapest of these).
    pub eligible: u8,
    /// The planner's margin at the node: its rejected cost over its chosen
    /// one, at least 1 (1 where unknown; NaN below a planned leaf).
    pub plan_margin: f32,
    /// The preset's gates' verdicts (`GATE_*` bits; a gate that is off
    /// allows).
    pub gates: u8,
    /// The depth context (`depth_context.rs`): the left/above neighbours'
    /// and the co-located leaf log2 relative to the node's.
    pub context: [i8; 2],
    /// The trial value network's integer inputs at the node, exactly as the
    /// planner computes them (`trial_inputs.rs`), where the planner weighed
    /// it both ways (`None`: key frames, static nodes, nodes below a
    /// planned leaf).
    pub inputs: Option<[u8; TRIAL_INPUTS]>,
}

/// One frame's records.
#[derive(Debug, Clone, Default)]
pub struct FrameLabels {
    /// Its context.
    pub context: FrameContext,
    /// Its superblocks, in coding order.
    pub superblocks: Vec<SuperblockLabel>,
    /// Its searched nodes, parents before children.
    pub nodes: Vec<NodeLabel>,
}

/// The dump's state in the encoder.
#[derive(Debug)]
pub(crate) struct Labeller {
    pub config: LabelConfig,
    /// The coding in progress.
    pub current: FrameLabels,
    /// Frames finished and not yet drained.
    pub done: Vec<FrameLabels>,
    /// The nodes being searched, innermost last.
    pub open: Vec<u32>,
    /// The next frame's noise estimate (set before its coding).
    pub noise_sigma: f32,
    /// While a tool trial codes a superblock: the search codes as the preset
    /// does and records no nodes.
    pub in_tool_trial: bool,
    /// The backend overrides of the frame's regular and light superblocks,
    /// under a tool's backend overrides.
    pub backend_regular: ParamOverrides,
    /// As `backend_regular`, for light superblocks (`None`: none this frame).
    pub backend_light: Option<ParamOverrides>,
}

impl Labeller {
    pub fn new(config: LabelConfig) -> Self {
        Self {
            config,
            current: FrameLabels::default(),
            done: Vec::new(),
            open: Vec::new(),
            noise_sigma: 0.0,
            in_tool_trial: false,
            backend_regular: ParamOverrides::default(),
            backend_light: None,
        }
    }

    /// Start a coding of a frame: whatever an earlier coding of it
    /// recorded is dropped.
    pub fn begin_coding(&mut self, context: FrameContext) {
        self.current = FrameLabels {
            context,
            ..FrameLabels::default()
        };
        self.open.clear();
    }

    /// The frame's kept coding is final.
    pub fn finish_frame(&mut self) {
        self.done.push(std::mem::take(&mut self.current));
    }

    /// Whether the search records its nodes (and codes every candidate):
    /// not inside a tool trial.
    pub fn records_nodes(&self) -> bool {
        !self.in_tool_trial
    }

    pub fn now(&self) -> u64 {
        (self.config.clock)()
    }

    /// Open a node record; returns its index.
    pub fn open_node(&mut self, node: &Block, planned: u8) -> u32 {
        let index = self.current.nodes.len() as u32;
        let superblock = self.current.superblocks.len().saturating_sub(1) as u32;
        self.current.nodes.push(NodeLabel {
            superblock,
            parent: self.open.last().map_or(-1, |&p| p as i32),
            x: node.x as u32,
            y: node.y as u32,
            log2: node.log2_size(),
            planned,
            chosen: SLOT_NONE,
            cost: [f32::NAN; CANDIDATE_SLOTS],
            ns: [0; CANDIDATE_SLOTS],
            eligible: 0,
            plan_margin: f32::NAN,
            gates: 0,
            context: [0; 2],
            inputs: None,
        });
        self.open.push(index);
        index
    }

    pub fn node_mut(&mut self, index: u32) -> &mut NodeLabel {
        &mut self.current.nodes[index as usize]
    }

    pub fn close_node(&mut self) {
        self.open.pop();
    }
}

/// The slot of a candidate shape.
pub(crate) fn shape_slot(shape: PartitionShape) -> u8 {
    let index = PartitionShape::ALL
        .iter()
        .position(|&s| s == shape)
        .expect("every shape is in ALL");
    SLOT_SPLIT + 1 + index as u8
}

/// The inputs a superblock's features read.
pub(crate) struct FeatureInputs<'a> {
    pub source: &'a Picture,
    /// The primary reference and the superblock's search vector (inter).
    pub reference: Option<(&'a Picture, Mv)>,
    pub pre: Option<&'a PreAnalysis>,
    pub still: Option<&'a StillMap>,
    pub motion: Option<&'a MotionAnalysis>,
}

/// The record of superblock `sb` before it is coded (cost and time unset).
pub(crate) fn superblock_record(
    inputs: &FeatureInputs<'_>,
    sb: &Block,
    inside: bool,
    tools: usize,
) -> SuperblockLabel {
    let mut features = SuperblockFeatures::default();
    let mut patch = Box::new([0u8; PATCH_CELLS]);
    let mut residual = Box::new([0i16; PATCH_CELLS]);
    let side = sb.width();
    let luma = inputs.source.plane(PlaneIndex::Y);
    if let Some(view) = luma.region(sb.x as isize, sb.y as isize, side, side) {
        let rows: Vec<&[u8]> = (0..side).map(|y| &view.row(y)[..side]).collect();
        source_statistics(&rows, &mut features);
        downscale(
            side,
            |x, y| i32::from(rows[y][x]),
            |i, v| patch[i] = v as u8,
        );
        if let Some((reference, mv)) = inputs.reference {
            let rx = sb.x as isize + isize::from(mv.x).div_euclid(QUARTER);
            let ry = sb.y as isize + isize::from(mv.y).div_euclid(QUARTER);
            features.search_vector = [mv.x, mv.y];
            if let Some(r) = reference.plane(PlaneIndex::Y).region(rx, ry, side, side) {
                let diff = |x: usize, y: usize| i32::from(rows[y][x]) - i32::from(r.row(y)[x]);
                let mut energy = 0f64;
                for y in 0..side {
                    for x in 0..side {
                        energy += f64::from(diff(x, y).pow(2));
                    }
                }
                features.residual_energy = (energy / (side * side) as f64) as f32;
                downscale(side, diff, |i, v| residual[i] = v as i16);
            }
        }
    }
    grid_statistics(inputs, sb, &mut features);
    SuperblockLabel {
        x: sb.x as u32,
        y: sb.y as u32,
        inside,
        features,
        patch,
        residual,
        cost: f32::NAN,
        ns: 0,
        tool_cost: vec![f32::NAN; tools + 1],
        tool_ns: vec![0; tools + 1],
    }
}

/// Mean, variance, gradients and coherence of the source rows.
fn source_statistics(rows: &[&[u8]], f: &mut SuperblockFeatures) {
    let n = rows.len();
    let (mut sum, mut sum_sq) = (0f64, 0f64);
    let (mut gxx, mut gyy, mut gxy, mut ax, mut ay) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for (y, row) in rows.iter().enumerate() {
        for (x, &v) in row.iter().enumerate() {
            let v = f64::from(v);
            sum += v;
            sum_sq += v * v;
            if x + 1 < n && y + 1 < n {
                let dx = f64::from(row[x + 1]) - v;
                let dy = f64::from(rows[y + 1][x]) - v;
                gxx += dx * dx;
                gyy += dy * dy;
                gxy += dx * dy;
                ax += dx.abs();
                ay += dy.abs();
            }
        }
    }
    let area = (n * n) as f64;
    let mean = sum / area;
    f.luma_mean = mean as f32;
    f.luma_variance = (sum_sq / area - mean * mean) as f32;
    let inner = ((n - 1) * (n - 1)).max(1) as f64;
    f.gradient = [(ax / inner) as f32, (ay / inner) as f32];
    let energy = gxx + gyy;
    f.coherence = if energy > 0.0 {
        (((gxx - gyy).powi(2) + 4.0 * gxy * gxy).sqrt() / energy) as f32
    } else {
        0.0
    };
}

/// Average `side`-square samples `at(x, y)` down to the patch (or repeat
/// them up to it), writing cell `i` with `put(i, value)`; rounded to
/// nearest.
fn downscale(side: usize, at: impl Fn(usize, usize) -> i32, mut put: impl FnMut(usize, i32)) {
    let factor = (side / PATCH_SIDE).max(1);
    let count = (factor * factor) as i32;
    for py in 0..PATCH_SIDE {
        for px in 0..PATCH_SIDE {
            let (x0, y0) = (px * side / PATCH_SIDE, py * side / PATCH_SIDE);
            let mut total = 0i32;
            for y in y0..y0 + factor {
                for x in x0..x0 + factor {
                    total += at(x, y);
                }
            }
            put(
                py * PATCH_SIDE + px,
                (2 * total + count).div_euclid(2 * count),
            );
        }
    }
}

/// Mean and standard deviation of `values`.
fn mean_std(values: &[f32]) -> [f32; 2] {
    if values.is_empty() {
        return [0.0, 0.0];
    }
    let n = values.len() as f32;
    let mean = values.iter().sum::<f32>() / n;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / n;
    [mean, var.sqrt()]
}

/// Statistics of the 8x8 analysis cells under the superblock.
fn grid_statistics(inputs: &FeatureInputs<'_>, sb: &Block, f: &mut SuperblockFeatures) {
    let cells = 1usize << sb.log2_size().saturating_sub(GRID_LOG2);
    let (col0, row0) = (sb.x >> GRID_LOG2, sb.y >> GRID_LOG2);
    let samples = (1usize << (2 * GRID_LOG2)) as f32;
    let mut variances = Vec::new();
    let (mut statics, mut zero_sad, mut total) = (0usize, 0f32, 0usize);
    let (mut stills, mut runs) = (0usize, 0f32);
    let (mut best_sad, mut mvx, mut mvy) = (0f32, Vec::new(), Vec::new());
    for row in row0..row0 + cells {
        for col in col0..col0 + cells {
            if let Some(pre) = inputs.pre
                && let Some(b) = pre.blocks.try_get(col as isize, row as isize)
            {
                total += 1;
                variances.push(b.sum_sq_dev as f32 / samples);
                statics += usize::from(b.is_static);
                zero_sad += f32::from(b.sad_prev.unwrap_or(0)) / samples;
            }
            if let Some(still) = inputs.still
                && let Some(&s) = still.blocks.try_get(col as isize, row as isize)
            {
                stills += usize::from(s);
                runs += f32::from(*still.runs.get(col, row));
            }
            if let Some(motion) = inputs.motion
                && let Some(m) = motion.fine.try_get(col as isize, row as isize)
            {
                best_sad += m.sad as f32 / samples;
                mvx.push(f32::from(m.mv.x));
                mvy.push(f32::from(m.mv.y));
            }
        }
    }
    let share = |count: usize| {
        if total == 0 {
            0.0
        } else {
            count as f32 / total as f32
        }
    };
    f.block_variance = mean_std(&variances);
    f.static_share = share(statics);
    f.still = [
        share(stills),
        if total == 0 { 0.0 } else { runs / total as f32 },
    ];
    f.zero_sad = if total == 0 {
        0.0
    } else {
        zero_sad / total as f32
    };
    if !mvx.is_empty() {
        let (x, y) = (mean_std(&mvx), mean_std(&mvy));
        f.motion = [x[0], y[0], x[1], y[1]];
        f.best_sad = best_sad / mvx.len() as f32;
    }
}
