//! Block offsets through the rate control trait (`rate_control/api.rs`): a
//! controller is handed the picture's per-cell analysis on its 8x8 grid,
//! and the map a controller that declares maps returns is coded: finer cells lower the
//! effective step below the base step. On H.264 (a delta per macroblock)
//! and VP9 (at most eight segment quantizers). The refreshed cells do not
//! depend on a per-picture leaf request, through a retry.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Attempt, BlockMap, CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig,
    Feedback, FrameParams, FrameRate, Measurements, ParamOverrides, QP_PER_OCTAVE, RateConfig,
    RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 8;
/// The base step every picture is coded at, sample levels.
const STEP: f64 = 16.;
/// The finer cells' offset, QP units: half the base step.
const FINER: f64 = -QP_PER_OCTAVE;
/// A controller map's right half, QP units: a quarter of the base step,
/// non-uniform enough that a key oracle centred without it moves the key's
/// effective step by about a fifth.
const RIGHT_HALF_FINER: f64 = 2. * FINER;

/// A texture whose right half pans one sample a frame; the left half holds
/// still.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = if x >= half { x + index } else { x };
                *v = ((x * 13 + y * 7 + (x * y) % 17) % 200 + 20) as u8;
            }
        }
    }
    picture
}

/// What the probe saw.
#[derive(Debug, Default)]
struct Seen {
    grids: Vec<usize>,
    /// Inter pictures' cells with a zero-motion SAD above 0, and static.
    moving: usize,
    still: usize,
    variance: u64,
    /// Kept attempts' (step, effective step).
    kept: Vec<(f64, f64)>,
}

/// Codes every picture at [`STEP`], finer by [`FINER`] on the still cells
/// (or, with `right_half`, by [`RIGHT_HALF_FINER`] on the right half of the
/// picture).
struct Probe {
    seen: Arc<Mutex<Seen>>,
    map: Vec<f64>,
    right_half: bool,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let blocks = frame.blocks.expect("an analysed picture has its cells");
        let mut seen = self.seen.lock().unwrap();
        let cells = blocks.grid.len();
        seen.grids.push(cells);
        self.map.clear();
        for cell in 0..cells {
            seen.variance += u64::from(blocks.cells.variance_sum(cell));
            let moving = blocks.cells.zero_motion_sad(cell).is_some_and(|s| s > 0);
            let still = blocks.cells.is_static(cell) == Some(true);
            seen.moving += usize::from(moving);
            seen.still += usize::from(still);
            let right = cell % blocks.grid.cols >= blocks.grid.cols / 2;
            let finer = if self.right_half { right } else { still };
            let offset = if self.right_half {
                RIGHT_HALF_FINER
            } else {
                FINER
            };
            self.map.push(if finer { offset } else { 0. });
        }
        Decision::Code(CodeDecision {
            block_offsets: Some(BlockMap {
                qp_offsets: &self.map,
                cells: None,
                squares: false,
            }),
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(
            Attempt {
                step,
                effective_step,
                ..
            },
            _,
        ) = event
        {
            self.seen.lock().unwrap().kept.push((step, effective_step));
        }
        None
    }

    fn returns_block_maps(&self) -> bool {
        true
    }
}

fn probe<B: CodecBackend>(codec: Codec) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let probe = Probe {
        seen: Arc::clone(&seen),
        map: Vec::new(),
        right_half: false,
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    for index in 0..FRAMES {
        assert_ne!(
            encoder.encode(&frame(index)).data.len(),
            0,
            "{codec:?} {index}"
        );
    }
    let seen = seen.lock().unwrap();
    let cells = WIDTH.div_ceil(8) * HEIGHT.div_ceil(8);
    assert!(
        seen.grids.iter().all(|&g| g == cells),
        "{codec:?} {:?}",
        seen.grids
    );
    assert!(
        seen.moving > 0 && seen.still > 0 && seen.variance > 0,
        "{codec:?} {seen:?}"
    );
    // Every inter picture codes its still half finer than the base step.
    let finer = seen.kept.iter().skip(1).filter(|(s, e)| e < s).count();
    assert!(finer > 0, "{codec:?} {:?}", seen.kept);
}

#[test]
fn a_block_map_reaches_the_coding_on_h264() {
    probe::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn a_block_map_reaches_the_coding_on_vp9() {
    probe::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

/// What [`AlternateRequest`] saw of each kept picture: its refreshed
/// cells, and its leaf count where it was lent the leaves.
type KeptView = (Vec<bool>, Option<usize>);

/// Asks for the kept leaves on every other picture (`asks`) with refreshed
/// cells declared, codes the key's left half and every inter picture's
/// right (panning) half [`FINER`], and forces a retry of the second picture.
struct AlternateRequest {
    asks: bool,
    map: Vec<f64>,
    computed: usize,
    asked: bool,
    trials: Arc<Mutex<usize>>,
    kept: Arc<Mutex<Vec<KeptView>>>,
}

impl RateControl for AlternateRequest {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let grid = frame
            .blocks
            .expect("an analysed picture has its cells")
            .grid;
        let key = frame.kind == nc_encoder::FrameKind::Key;
        self.map.clear();
        self.map.extend((0..grid.len()).map(|cell| {
            let left = cell % grid.cols < grid.cols / 2;
            if left == key { FINER } else { 0. }
        }));
        let index = self.computed;
        self.computed += 1;
        self.asked = self.asks && index.is_multiple_of(2);
        Decision::Code(CodeDecision {
            // One bit: the second picture's first coding is a trial.
            max_bits: (index == 1).then_some(1.),
            block_offsets: Some(BlockMap {
                qp_offsets: &self.map,
                cells: None,
                squares: false,
            }),
            record_leaves: self.asked,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        match event {
            Feedback::Trial(attempt) => {
                let mut trials = self.trials.lock().unwrap();
                *trials += 1;
                // One retry, coarser; its coding is kept whatever its size.
                (*trials == 1).then_some(Retry {
                    step: attempt.step * 2.,
                    forecast_bits: None,
                })
            }
            Feedback::Kept(_, stats) => {
                let cells = stats
                    .refreshed_cells
                    .expect("asked for the refreshed cells");
                let leaves = stats.prediction.map(|leaves| leaves.len());
                assert_eq!(leaves.is_some(), self.asked, "leaves only where asked");
                self.kept.lock().unwrap().push((cells.to_vec(), leaves));
                None
            }
        }
    }

    fn returns_block_maps(&self) -> bool {
        true
    }

    fn measurements(&self) -> Measurements {
        Measurements {
            refreshed_cells: true,
            kept_leaves: true,
            ..Measurements::default()
        }
    }
}

/// The kept pictures' views and the trials, coding [`FRAMES`] pictures
/// asking for the leaves on every other one (`asks`) or none.
fn alternate_request<B: CodecBackend>(codec: Codec, asks: bool) -> (Vec<KeptView>, usize) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let (trials, kept) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
    let control = AlternateRequest {
        asks,
        map: Vec::new(),
        computed: 0,
        asked: false,
        trials: Arc::clone(&trials),
        kept: Arc::clone(&kept),
    };
    encoder
        .set_rate_controller(Box::new(control), RateControlConfig::new(500_000))
        .unwrap();
    for index in 0..FRAMES {
        encoder.encode(&frame(index));
    }
    let kept = std::mem::take(&mut *kept.lock().unwrap());
    let trials = *trials.lock().unwrap();
    (kept, trials)
}

/// The refreshed-cell mask does not depend on the per-picture leaf request
/// (its coded-block record is kept for it either way), through a retry; the
/// leaves come only with the requested pictures' kept codings.
fn leaf_request_keeps_the_refresh_mask<B: CodecBackend>(codec: Codec) {
    let (unasked, unasked_trials) = alternate_request::<B>(codec, false);
    let (alternate, trials) = alternate_request::<B>(codec, true);
    // The retry is over its one bit too: a second trial, then kept.
    assert_eq!(
        (unasked_trials, trials),
        (2, 2),
        "{codec:?}: one forced retry"
    );
    assert_eq!(
        (unasked.len(), alternate.len()),
        (FRAMES, FRAMES),
        "{codec:?}"
    );
    for (index, ((mask, leaves), (alone, none))) in alternate.iter().zip(&unasked).enumerate() {
        assert_eq!(mask, alone, "{codec:?} picture {index}: the mask moved");
        assert_eq!(*none, None, "{codec:?} picture {index}");
        // A key lists none; the asked inter pictures list theirs.
        assert_eq!(
            leaves.is_some(),
            index.is_multiple_of(2),
            "{codec:?} picture {index}"
        );
        assert!(
            index == 0 || leaves.is_none_or(|n| n > 0),
            "{codec:?} picture {index}"
        );
    }
    let half = WIDTH.div_ceil(8) / 2 * HEIGHT.div_ceil(8);
    assert_eq!(
        alternate[0].0.iter().filter(|&&c| c).count(),
        half,
        "{codec:?}"
    );
    assert!(
        alternate[1..].iter().any(|(mask, _)| mask.contains(&true)),
        "{codec:?}: an inter picture refreshes cells"
    );
}

#[test]
fn a_leaf_request_keeps_the_refresh_mask_on_h264() {
    leaf_request_keeps_the_refresh_mask::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn a_leaf_request_keeps_the_refresh_mask_on_vp9() {
    leaf_request_keeps_the_refresh_mask::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

/// Codes the key's left half [`FINER`] and records each kept picture's
/// refreshed cells (left half, right half).
struct KeyRefresh {
    map: Vec<f64>,
    refreshed: Arc<Mutex<Vec<(usize, usize)>>>,
}

impl RateControl for KeyRefresh {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let grid = frame
            .blocks
            .expect("an analysed picture has its cells")
            .grid;
        let key = frame.kind == nc_encoder::FrameKind::Key;
        self.map.clear();
        self.map.extend((0..grid.len()).map(|cell| {
            if key && cell % grid.cols < grid.cols / 2 {
                FINER
            } else {
                0.
            }
        }));
        Decision::Code(CodeDecision {
            block_offsets: Some(BlockMap {
                qp_offsets: &self.map,
                cells: None,
                squares: false,
            }),
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            let cells = stats.refreshed_cells.expect("asked for the kept leaves");
            let cols = WIDTH.div_ceil(8);
            let left = (0..cells.len()).filter(|&c| cells[c] && c % cols < cols / 2);
            let right = (0..cells.len()).filter(|&c| cells[c] && c % cols >= cols / 2);
            self.refreshed
                .lock()
                .unwrap()
                .push((left.count(), right.count()));
        }
        None
    }

    fn returns_block_maps(&self) -> bool {
        true
    }

    fn measurements(&self) -> Measurements {
        Measurements {
            refreshed_cells: true,
            ..Measurements::default()
        }
    }
}

/// A key coded finer on its left half reports those cells refreshed (its
/// intra leaves are in the block record), and nothing on the right half,
/// coded at the base step.
fn key_refresh<B: CodecBackend>(codec: Codec) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let refreshed = Arc::new(Mutex::new(Vec::new()));
    let control = KeyRefresh {
        map: Vec::new(),
        refreshed: Arc::clone(&refreshed),
    };
    encoder
        .set_rate_controller(Box::new(control), RateControlConfig::new(500_000))
        .unwrap();
    encoder.encode(&frame(0));
    let (left, right) = refreshed.lock().unwrap()[0];
    let half = WIDTH.div_ceil(8) / 2 * HEIGHT.div_ceil(8);
    assert_eq!((left, right), (half, 0), "{codec:?}");
}

#[test]
fn a_finer_key_reports_its_refreshed_cells_on_h264() {
    key_refresh::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn a_finer_key_reports_its_refreshed_cells_on_vp9() {
    key_refresh::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

/// A key offset map (`Encoder::set_next_key_offsets`, the oracle behind
/// `--key-offsets`) of one value per cell: the right half [`FINER`].
fn right_half_finer() -> Vec<f64> {
    let cols = WIDTH.div_ceil(8);
    (0..cols * HEIGHT.div_ceil(8))
        .map(|cell| if cell % cols >= cols / 2 { FINER } else { 0. })
        .collect()
}

/// The stream and the kept (step, effective step) of [`FRAMES`] pictures
/// under [`Probe`] (its map on the right half with `right_half`), with the
/// key offset map set before picture `map_at` and a key requested before
/// `key_at`.
fn with_key_offsets<B: CodecBackend>(
    codec: Codec,
    right_half: bool,
    map_at: Option<usize>,
    key_at: Option<usize>,
) -> (Vec<u8>, Vec<(f64, f64)>) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let probe = Probe {
        seen: Arc::clone(&seen),
        map: Vec::new(),
        right_half,
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    let mut stream = Vec::new();
    for index in 0..FRAMES {
        if map_at == Some(index) {
            encoder
                .set_next_key_offsets(Some(right_half_finer()))
                .unwrap();
        }
        if key_at == Some(index) {
            encoder.request_keyframe();
        }
        stream.extend_from_slice(&encoder.encode(&frame(index)).data);
    }
    let kept = std::mem::take(&mut seen.lock().unwrap().kept);
    (stream, kept)
}

/// Under a plugged controller a key offset map is added to the controller's
/// map on the key it is set for, made bits-neutral: the key changes, its
/// effective step stays near the controller's step (the map moves bits
/// between its cells). The map is taken by the picture it is set before:
/// one set before an inter picture is not left for a later key.
fn key_offsets_reach_a_plugged_key<B: CodecBackend>(codec: Codec) {
    /// How far the mapped key's effective step may stray from the plain
    /// key's: the codec's quantizers round the neutral map's offsets.
    const NEUTRAL_TOLERANCE: f64 = 0.15;
    // The controller's map still on the left half (the first picture has
    // no static cells: a uniform map), or finer on the right half, where
    // the oracle refines too: centred against the uniform map, the sum
    // moved the key's effective step from 6.39 to 4.75 (review 2026-12-07:
    // H.264, the oracle at twice this test's).
    for right_half in [false, true] {
        let (plain, plain_kept) = with_key_offsets::<B>(codec, right_half, None, None);
        let (mapped, mapped_kept) = with_key_offsets::<B>(codec, right_half, Some(0), None);
        assert_ne!(plain, mapped, "{codec:?}: the key map changed nothing");
        let (plain_key, mapped_key) = (plain_kept[0], mapped_kept[0]);
        assert!(
            (mapped_key.1 / plain_key.1 - 1.).abs() < NEUTRAL_TOLERANCE,
            "{codec:?} {right_half}: the key map moved the key's effective step: {plain_key:?} -> {mapped_key:?}"
        );
    }
    let key_at = Some(2);
    let (requested, _) = with_key_offsets::<B>(codec, false, None, key_at);
    let (left_over, _) = with_key_offsets::<B>(codec, false, Some(1), key_at);
    assert_eq!(
        requested, left_over,
        "{codec:?}: the map outlived its picture"
    );
}

#[test]
fn key_offsets_reach_a_plugged_key_on_h264() {
    key_offsets_reach_a_plugged_key::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn key_offsets_reach_a_plugged_key_on_vp9() {
    key_offsets_reach_a_plugged_key::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

/// An encoder of `codec` at the probes' size with `params`.
fn plain_encoder<B: CodecBackend>(codec: Codec, params: ParamOverrides) -> Encoder<B> {
    Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap()
}

/// A key offset map the stream cannot code is refused, not ignored (review
/// 2026-12-07: H.264 under a controller that returns no maps, and AV1 /
/// VP9 L2T1, whose base layer took the full-size map, coded the control
/// byte for byte): clearing is always accepted.
#[test]
fn a_key_offset_map_the_stream_cannot_code_is_refused() {
    let mut mapless = plain_encoder::<nc_h264::H264Backend>(Codec::H264, ParamOverrides::default());
    mapless
        .set_rate_controller(
            Box::new(crate::constant_controller::Constant),
            RateControlConfig::new(500_000),
        )
        .unwrap();
    assert!(
        mapless
            .set_next_key_offsets(Some(right_half_finer()))
            .is_err()
    );
    assert!(mapless.set_next_key_offsets(None).is_ok());
    for selector in [0., 4.] {
        let mut params = ParamOverrides::default();
        params.set("spatial.layers", 2.);
        params.set("rate.controller", selector);
        let mut spatial = plain_encoder::<nc_av1::Av1Backend>(Codec::Av1, params);
        spatial
            .set_rate_control(RateControlConfig::new(500_000))
            .unwrap();
        assert!(
            spatial
                .set_next_key_offsets(Some(right_half_finer()))
                .is_err()
        );
    }
    // A controller that returns maps takes it (`key_offsets_reach_a_plugged_key`).
}

/// Each picture's facts as a controller reads them, checked against what
/// the content makes them and against the analysis' own per-cell answers.
struct FactsProbe {
    /// Pictures whose facts were checked.
    checked: Arc<Mutex<usize>>,
    /// The codec's block-quantizer square, log2, and offset count.
    grid: (u8, usize),
    /// Whether the codec measures reference inheritance by default
    /// (`structure.inherited_depth`).
    inherits: bool,
}

impl RateControl for FactsProbe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        let ids = frame.ids;
        let cells = frame.blocks.expect("an analysed picture has its cells");
        let grid = cells.grid;
        let quantizers = cells
            .block_quantizers
            .expect("a codec with block quantizers");
        assert_eq!((quantizers.side_log2, quantizers.max_offsets), self.grid);
        let key = frame.kind == nc_encoder::FrameKind::Key;
        assert_eq!(key, ids.primary.is_none(), "{ids:?}");
        assert!(ids.primary.is_none_or(|p| p < ids.picture), "{ids:?}");
        // Where the codec measures inheritance (VP9 by default, not H.264):
        // a strength from its floor to the default maximum.
        match frame.inheritance_strength {
            Some(strength) => assert!((0.25..=1.).contains(&strength), "{ids:?} {strength}"),
            None => assert!(!self.inherits, "{ids:?}: measured by default"),
        }
        // The planner's weights: each `1 + sqrt` of the cell's zero-motion
        // SAD (else its variance sum), summing to the picture's whole weight.
        let weights: Vec<f64> = (0..grid.len())
            .map(|cell| {
                let activity = cells
                    .cells
                    .zero_motion_sad(cell)
                    .map_or(cells.cells.variance_sum(cell), u32::from);
                let weight = cells.cells.bit_weight(cell);
                assert_eq!(weight, 1. + (activity as f32).sqrt(), "{ids:?} {cell}");
                f64::from(weight)
            })
            .collect();
        let total = cells.cells.total_bit_weight();
        let sum: f64 = weights.iter().sum();
        assert!((sum - total).abs() <= 1e-9 * total, "{ids:?} {sum} {total}");
        let (static_runs, still_runs) = (cells.static_runs.unwrap(), cells.still_runs.unwrap());
        assert_eq!(
            (static_runs.len(), still_runs.len()),
            (grid.len(), grid.len())
        );
        // The left half has held still since the first picture, the right
        // half never: one static picture per picture after the first.
        let (left, right) = (0, grid.cols - 1);
        let run = u8::try_from(ids.picture).unwrap();
        assert_eq!((static_runs[left], static_runs[right]), (run, 0), "{ids:?}");
        // Still once static for the stillness test's minimum run.
        assert_eq!(still_runs[left], if run >= STILL_RUN { run } else { 0 });
        assert_eq!(still_runs[right], 0);
        match cells.scene_motion {
            None => assert!(key, "{ids:?}: an inter picture has its scene motion"),
            Some(motion) => {
                assert_eq!(motion.len(), grid.len());
                for cell in 0..grid.len() {
                    let scene = motion.get(cell);
                    // At the zero vector the scene SAD is the cell's
                    // change against the reference's source.
                    if scene.vector == (0, 0) {
                        let change = cells.cells.source_change_sad(cell).unwrap();
                        assert_eq!(scene.sad, u32::from(change), "{ids:?} {cell}");
                    }
                }
                assert_eq!(motion.get(left).sad, 0);
                assert!(motion.get(right).sad > 0);
            }
        }
        *self.checked.lock().unwrap() += 1;
        Decision::code(STEP)
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }
}

/// The stillness test's minimum run (`nc_analysis::still::DEFAULT_MIN_RUN`).
const STILL_RUN: u8 = 8;
/// Pictures past the minimum run, so still cells are seen.
const FACT_FRAMES: usize = 12;

fn picture_facts<B: CodecBackend>(codec: Codec, grid: (u8, usize), inherits: bool) {
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: if codec == Codec::Vp9 { 120 } else { 30 },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    let checked = Arc::new(Mutex::new(0));
    let probe = FactsProbe {
        checked: Arc::clone(&checked),
        grid,
        inherits,
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    for index in 0..FACT_FRAMES {
        encoder.encode(&frame(index));
    }
    assert_eq!(*checked.lock().unwrap(), FACT_FRAMES, "{codec:?}");
}

#[test]
fn a_controller_reads_the_pictures_facts_on_h264() {
    // A delta per 16x16 macroblock, any value.
    picture_facts::<nc_h264::H264Backend>(Codec::H264, (4, usize::MAX), false);
}

#[test]
fn a_controller_reads_the_pictures_facts_on_vp9() {
    // Segments on 64x64 superblocks, at most seven non-zero offsets.
    picture_facts::<nc_vp9::Vp9Backend>(Codec::Vp9, (6, 7), true);
}
