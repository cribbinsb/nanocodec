//! `--label-dump DIR`: the encoder's decision labels (`nc_encoder::labels`)
//! as one shard of the nn dataset, a directory of numpy `.npy` columns in
//! three tables (`frame/`, `sb/`, `node/`). The layout is
//! `docs/analysis/nn-dataset-schema.md`; `eval/nceval/nndata` is the only
//! reader, and it checks [`FORMAT_VERSION`].

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use nc_encoder::labels::{
    CANDIDATE_SLOTS, FrameLabels, LabelConfig, LabelTool, PATCH_CELLS, PATCH_SIDE, TRIAL_INPUTS,
};
use nc_encoder::{Codec, CodecBackend, Encoder, ParamOverrides};

/// The shard layout's version: the reader refuses any other.
pub const FORMAT_VERSION: u32 = 4;
/// `.npy` format 1.0 headers are padded to a multiple of this.
const NPY_ALIGN: usize = 64;

/// The label dump's clock (`--label-dump`): nanoseconds since the first
/// call. The epoch is set once and only read after, so the clock stays a
/// plain function the engine can hold.
fn clock_ns() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let epoch = EPOCH.get_or_init(std::time::Instant::now);
    u64::try_from(epoch.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Every `--label-tool` of an encode's arguments.
pub fn tools_from_args(args: &[String]) -> Result<Vec<LabelTool>, String> {
    let specs: Vec<&str> = args
        .windows(2)
        .filter(|pair| pair[0] == "--label-tool")
        .map(|pair| pair[1].as_str())
        .collect();
    parse_tools(&specs)
}

/// `--label-tool NAME:PARAM=VALUE[,PARAM=VALUE...]`, each.
pub fn parse_tools(specs: &[&str]) -> Result<Vec<LabelTool>, String> {
    specs
        .iter()
        .map(|spec| {
            let (name, settings) = spec
                .split_once(':')
                .ok_or_else(|| format!("--label-tool {spec}: NAME:PARAM=VALUE[,...]"))?;
            let mut overrides = ParamOverrides::default();
            for setting in settings.split(',') {
                let (param, value) = setting
                    .split_once('=')
                    .ok_or_else(|| format!("--label-tool {spec}: {setting} is not PARAM=VALUE"))?;
                let value: f32 = value
                    .parse()
                    .map_err(|_| format!("--label-tool {spec}: {value} is not a number"))?;
                overrides.set(param, value);
            }
            Ok(LabelTool {
                name: name.to_string(),
                overrides,
            })
        })
        .collect()
}

/// One numpy element type.
trait Element: Copy {
    /// Its numpy `descr`.
    const DESCR: &'static str;
    fn put(self, out: &mut Vec<u8>);
}

macro_rules! element {
    ($t:ty, $descr:literal) => {
        impl Element for $t {
            const DESCR: &'static str = $descr;
            fn put(self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
    };
}

element!(u8, "|u1");
element!(i8, "|i1");
element!(i16, "<i2");
element!(u32, "<u4");
element!(i32, "<i4");
element!(u64, "<u8");
element!(f32, "<f4");

/// A column being gathered: its elements and the shape of one row.
struct Column<T: Element> {
    values: Vec<T>,
    row_shape: Vec<usize>,
}

impl<T: Element> Column<T> {
    fn new(row_shape: &[usize]) -> Self {
        Self {
            values: Vec::new(),
            row_shape: row_shape.to_vec(),
        }
    }

    /// Write it as `dir/name.npy`.
    fn write(&self, dir: &Path, name: &str) -> Result<(), String> {
        let per_row: usize = self.row_shape.iter().product();
        let rows = self.values.len() / per_row.max(1);
        let shape: Vec<String> = std::iter::once(rows)
            .chain(self.row_shape.iter().copied())
            .map(|d| d.to_string())
            .collect();
        let shape = if shape.len() == 1 {
            format!("({},)", shape[0])
        } else {
            format!("({})", shape.join(", "))
        };
        let mut header = format!(
            "{{'descr': '{}', 'fortran_order': False, 'shape': {shape}, }}",
            T::DESCR
        );
        // Magic (6) + version (2) + length (2) + header + newline, aligned.
        let unpadded = 10 + header.len() + 1;
        header.push_str(&" ".repeat(unpadded.next_multiple_of(NPY_ALIGN) - unpadded));
        header.push('\n');
        let mut out = Vec::with_capacity(10 + header.len() + self.values.len() * 8);
        out.extend_from_slice(b"\x93NUMPY\x01\x00");
        let length = u16::try_from(header.len()).map_err(|_| "npy header too long")?;
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(header.as_bytes());
        for &v in &self.values {
            v.put(&mut out);
        }
        let path = dir.join(format!("{name}.npy"));
        fs::write(&path, out).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// No per-row shape: one value per row.
const SCALAR: &[usize] = &[];
/// Two values per row.
const PAIR: &[usize] = &[2];
/// Four values per row.
const QUAD: &[usize] = &[4];
/// One value per candidate slot.
const SLOTS: &[usize] = &[CANDIDATE_SLOTS];
/// A luma patch.
const PATCH: &[usize] = &[PATCH_SIDE, PATCH_SIDE];

/// The `frame/` table.
struct FrameTable {
    index: Column<u32>,
    key: Column<u8>,
    temporal_layer: Column<u8>,
    quantizer: Column<u32>,
    lambda: Column<f32>,
    noise_sigma: Column<f32>,
    width: Column<u32>,
    height: Column<u32>,
    superblock_log2: Column<u8>,
    min_block_log2: Column<u8>,
}

/// The `sb/` table.
struct SuperblockTable {
    frame: Column<u32>,
    x: Column<u32>,
    y: Column<u32>,
    inside: Column<u8>,
    cost: Column<f32>,
    ns: Column<u64>,
    luma_mean: Column<f32>,
    luma_variance: Column<f32>,
    gradient: Column<f32>,
    coherence: Column<f32>,
    block_variance: Column<f32>,
    static_share: Column<f32>,
    still: Column<f32>,
    zero_sad: Column<f32>,
    best_sad: Column<f32>,
    motion: Column<f32>,
    search_vector: Column<i16>,
    residual_energy: Column<f32>,
    patch: Column<u8>,
    residual: Column<i16>,
    tool_cost: Column<f32>,
    tool_ns: Column<u64>,
}

/// The `node/` table.
struct NodeTable {
    frame: Column<u32>,
    sb: Column<u32>,
    parent: Column<i32>,
    x: Column<u32>,
    y: Column<u32>,
    log2: Column<u8>,
    planned: Column<u8>,
    chosen: Column<u8>,
    eligible: Column<u8>,
    plan_margin: Column<f32>,
    gates: Column<u8>,
    context: Column<i8>,
    has_inputs: Column<u8>,
    inputs: Column<u8>,
    cost: Column<f32>,
    ns: Column<u64>,
}

/// A shard being gathered, written by [`LabelDump::finish`].
pub struct LabelDump {
    dir: PathBuf,
    /// The labelled tools' names, after the preset's own slot.
    tools: Vec<String>,
    frames: FrameTable,
    sb: SuperblockTable,
    nodes: NodeTable,
}

impl LabelDump {
    /// With `--label-dump DIR`: turn the encoder's labels on (with `tools`,
    /// timed by `clock`) and gather a shard for `DIR`.
    pub fn start<B: CodecBackend>(
        dir: &Option<PathBuf>,
        tools: &[LabelTool],
        encoder: &mut Encoder<B>,
    ) -> Result<Option<Self>, String> {
        let Some(dir) = dir else {
            return Ok(None);
        };
        encoder.enable_labels(LabelConfig {
            clock: clock_ns,
            tools: tools.to_vec(),
        })?;
        let names = tools.iter().map(|t| t.name.clone()).collect();
        Ok(Some(Self::new(dir.to_path_buf(), names)))
    }

    fn new(dir: PathBuf, tools: Vec<String>) -> Self {
        let slots = [tools.len() + 1];
        Self {
            dir,
            tools,
            frames: FrameTable {
                index: Column::new(SCALAR),
                key: Column::new(SCALAR),
                temporal_layer: Column::new(SCALAR),
                quantizer: Column::new(SCALAR),
                lambda: Column::new(SCALAR),
                noise_sigma: Column::new(SCALAR),
                width: Column::new(SCALAR),
                height: Column::new(SCALAR),
                superblock_log2: Column::new(SCALAR),
                min_block_log2: Column::new(SCALAR),
            },
            sb: SuperblockTable {
                frame: Column::new(SCALAR),
                x: Column::new(SCALAR),
                y: Column::new(SCALAR),
                inside: Column::new(SCALAR),
                cost: Column::new(SCALAR),
                ns: Column::new(SCALAR),
                luma_mean: Column::new(SCALAR),
                luma_variance: Column::new(SCALAR),
                gradient: Column::new(PAIR),
                coherence: Column::new(SCALAR),
                block_variance: Column::new(PAIR),
                static_share: Column::new(SCALAR),
                still: Column::new(PAIR),
                zero_sad: Column::new(SCALAR),
                best_sad: Column::new(SCALAR),
                motion: Column::new(QUAD),
                search_vector: Column::new(PAIR),
                residual_energy: Column::new(SCALAR),
                patch: Column::new(PATCH),
                residual: Column::new(PATCH),
                tool_cost: Column::new(&slots),
                tool_ns: Column::new(&slots),
            },
            nodes: NodeTable {
                frame: Column::new(SCALAR),
                sb: Column::new(SCALAR),
                parent: Column::new(SCALAR),
                x: Column::new(SCALAR),
                y: Column::new(SCALAR),
                log2: Column::new(SCALAR),
                planned: Column::new(SCALAR),
                chosen: Column::new(SCALAR),
                eligible: Column::new(SCALAR),
                plan_margin: Column::new(SCALAR),
                gates: Column::new(SCALAR),
                context: Column::new(PAIR),
                has_inputs: Column::new(SCALAR),
                inputs: Column::new(&[TRIAL_INPUTS]),
                cost: Column::new(SLOTS),
                ns: Column::new(SLOTS),
            },
        }
    }

    /// Add the frames the encoder finished. Superblock and parent indices
    /// become rows of the whole shard.
    fn add(&mut self, frames: Vec<FrameLabels>) {
        for frame in frames {
            let c = frame.context;
            let index = u32::try_from(c.index).unwrap_or(u32::MAX);
            let t = &mut self.frames;
            t.index.values.push(index);
            t.key.values.push(u8::from(c.key));
            t.temporal_layer.values.push(c.temporal_layer);
            t.quantizer.values.push(c.quantizer);
            t.lambda.values.push(c.lambda);
            t.noise_sigma.values.push(c.noise_sigma);
            t.width.values.push(c.width);
            t.height.values.push(c.height);
            t.superblock_log2.values.push(c.superblock_log2);
            t.min_block_log2.values.push(c.min_block_log2);
            let sb_base = self.sb.frame.values.len() as u32;
            let node_base = self.nodes.frame.values.len() as i32;
            for s in &frame.superblocks {
                self.add_superblock(index, s);
            }
            let n = &mut self.nodes;
            for node in &frame.nodes {
                n.frame.values.push(index);
                n.sb.values.push(sb_base + node.superblock);
                n.parent.values.push(if node.parent < 0 {
                    -1
                } else {
                    node_base + node.parent
                });
                n.x.values.push(node.x);
                n.y.values.push(node.y);
                n.log2.values.push(node.log2);
                n.planned.values.push(node.planned);
                n.chosen.values.push(node.chosen);
                n.eligible.values.push(node.eligible);
                n.plan_margin.values.push(node.plan_margin);
                n.gates.values.push(node.gates);
                n.context.values.extend_from_slice(&node.context);
                n.has_inputs.values.push(u8::from(node.inputs.is_some()));
                n.inputs
                    .values
                    .extend_from_slice(&node.inputs.unwrap_or([0; TRIAL_INPUTS]));
                n.cost.values.extend_from_slice(&node.cost);
                n.ns.values.extend_from_slice(&node.ns);
            }
        }
    }

    fn add_superblock(&mut self, frame: u32, s: &nc_encoder::labels::SuperblockLabel) {
        let t = &mut self.sb;
        let f = &s.features;
        t.frame.values.push(frame);
        t.x.values.push(s.x);
        t.y.values.push(s.y);
        t.inside.values.push(u8::from(s.inside));
        t.cost.values.push(s.cost);
        t.ns.values.push(s.ns);
        t.luma_mean.values.push(f.luma_mean);
        t.luma_variance.values.push(f.luma_variance);
        t.gradient.values.extend_from_slice(&f.gradient);
        t.coherence.values.push(f.coherence);
        t.block_variance.values.extend_from_slice(&f.block_variance);
        t.static_share.values.push(f.static_share);
        t.still.values.extend_from_slice(&f.still);
        t.zero_sad.values.push(f.zero_sad);
        t.best_sad.values.push(f.best_sad);
        t.motion.values.extend_from_slice(&f.motion);
        t.search_vector.values.extend_from_slice(&f.search_vector);
        t.residual_energy.values.push(f.residual_energy);
        debug_assert_eq!(s.patch.len(), PATCH_CELLS);
        t.patch.values.extend_from_slice(&s.patch[..]);
        t.residual.values.extend_from_slice(&s.residual[..]);
        t.tool_cost.values.extend_from_slice(&s.tool_cost);
        t.tool_ns.values.extend_from_slice(&s.tool_ns);
    }

    /// Write the shard: every column, then `labels.json` naming the format.
    /// The whole shard is gathered in memory either way, so the encoder's
    /// records are taken once, here.
    pub fn finish<B: CodecBackend>(
        mut self,
        encoder: &mut Encoder<B>,
        codec: Codec,
    ) -> Result<(), String> {
        self.add(encoder.take_labels());
        let codec = format!("{codec:?}").to_lowercase();
        let table = |name: &str| -> Result<PathBuf, String> {
            let dir = self.dir.join(name);
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            Ok(dir)
        };
        let d = table("frame")?;
        let f = &self.frames;
        f.index.write(&d, "index")?;
        f.key.write(&d, "key")?;
        f.temporal_layer.write(&d, "temporal_layer")?;
        f.quantizer.write(&d, "quantizer")?;
        f.lambda.write(&d, "lambda")?;
        f.noise_sigma.write(&d, "noise_sigma")?;
        f.width.write(&d, "width")?;
        f.height.write(&d, "height")?;
        f.superblock_log2.write(&d, "superblock_log2")?;
        f.min_block_log2.write(&d, "min_block_log2")?;
        let d = table("sb")?;
        let s = &self.sb;
        s.frame.write(&d, "frame")?;
        s.x.write(&d, "x")?;
        s.y.write(&d, "y")?;
        s.inside.write(&d, "inside")?;
        s.cost.write(&d, "cost")?;
        s.ns.write(&d, "ns")?;
        s.luma_mean.write(&d, "luma_mean")?;
        s.luma_variance.write(&d, "luma_variance")?;
        s.gradient.write(&d, "gradient")?;
        s.coherence.write(&d, "coherence")?;
        s.block_variance.write(&d, "block_variance")?;
        s.static_share.write(&d, "static_share")?;
        s.still.write(&d, "still")?;
        s.zero_sad.write(&d, "zero_sad")?;
        s.best_sad.write(&d, "best_sad")?;
        s.motion.write(&d, "motion")?;
        s.search_vector.write(&d, "search_vector")?;
        s.residual_energy.write(&d, "residual_energy")?;
        s.patch.write(&d, "patch")?;
        s.residual.write(&d, "residual")?;
        s.tool_cost.write(&d, "tool_cost")?;
        s.tool_ns.write(&d, "tool_ns")?;
        let d = table("node")?;
        let n = &self.nodes;
        n.frame.write(&d, "frame")?;
        n.sb.write(&d, "sb")?;
        n.parent.write(&d, "parent")?;
        n.x.write(&d, "x")?;
        n.y.write(&d, "y")?;
        n.log2.write(&d, "log2")?;
        n.planned.write(&d, "planned")?;
        n.chosen.write(&d, "chosen")?;
        n.eligible.write(&d, "eligible")?;
        n.plan_margin.write(&d, "plan_margin")?;
        n.gates.write(&d, "gates")?;
        n.context.write(&d, "context")?;
        n.has_inputs.write(&d, "has_inputs")?;
        n.inputs.write(&d, "inputs")?;
        n.cost.write(&d, "cost")?;
        n.ns.write(&d, "ns")?;
        let path = self.dir.join("labels.json");
        let mut out = fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let tools: Vec<String> = std::iter::once("preset")
            .chain(self.tools.iter().map(String::as_str))
            .map(|t| format!("\"{t}\""))
            .collect();
        writeln!(
            out,
            "{{\"format_version\": {FORMAT_VERSION}, \"codec\": \"{codec}\", \"candidate_slots\": {CANDIDATE_SLOTS}, \"patch_side\": {PATCH_SIDE}, \"tools\": [{}]}}",
            tools.join(", ")
        )
        .map_err(|e| e.to_string())
    }
}
