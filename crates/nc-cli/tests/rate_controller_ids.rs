//! Picture ids through the rate control trait (`rate_control/api.rs`
//! `PictureIds`): opaque ids, one per coded picture, increasing, possibly
//! with gaps (a dropped temporal leaf leaves one), whose references always
//! resolve to earlier kept pictures; held inputs take none. The kept leaves
//! name the references the picture was coded with, which may differ from
//! the plan the controller was given before the picture's analysis (a
//! withdrawn secondary reference).
#![allow(
    clippy::disallowed_methods,
    reason = "synthetic test inputs and checks: never an encoder decision"
)]
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameParams,
    FrameRate, LeafSource, Measurements, ParamOverrides, PictureIds, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal, TimingSignal,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
/// Capture interval of the inputs (30 fps), microseconds.
const FRAME_US: i64 = 33_333;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;

/// A texture whose right half pans two samples a frame.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        let half = view.width() / 2;
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = if x < half { x } else { x + 2 * index };
                *v = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

/// Per coded picture: the ids it was planned with, and the kept leaves'
/// ids with whether any leaf predicted from a secondary reference.
type Seen = Vec<(PictureIds, PictureIds, bool)>;

struct Probe {
    planned: Option<PictureIds>,
    /// Drop the first droppable top-layer picture (once).
    drop_leaf: bool,
    seen: Arc<Mutex<Seen>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.planned = Some(frame.ids);
        if self.drop_leaf && frame.temporal > 0 && frame.droppable {
            self.drop_leaf = false;
            return Decision::Drop;
        }
        Decision::Code(CodeDecision {
            record_leaves: true,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        if let Feedback::Kept(_, stats) = event {
            let leaves = stats.prediction.expect("asked for the kept leaves");
            let secondary = leaves.iter().any(|leaf| {
                leaf.prediction.is_some_and(|p| {
                    matches!(
                        p.source,
                        LeafSource::Secondary | LeafSource::Compound { .. }
                    )
                })
            });
            let planned = self.planned.expect("computed before kept");
            self.seen
                .lock()
                .unwrap()
                .push((planned, leaves.ids, secondary));
        }
        None
    }

    fn measurements(&self) -> Measurements {
        Measurements {
            kept_leaves: true,
            ..Measurements::default()
        }
    }
}

/// The pictures of `inputs` (an input number each, repeats held), coded
/// with `params` in `temporal_layers` fixed layers (the controller dropping
/// the first droppable top-layer picture when `drop_leaf`), and how many
/// inputs were held.
fn code<B: CodecBackend>(
    codec: Codec,
    (params, temporal_layers, drop_leaf): (ParamOverrides, u8, bool),
    inputs: &[usize],
) -> (Seen, usize) {
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 30,
        intra_period: 1000,
        temporal_layers,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params,
    })
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let probe = Probe {
        planned: None,
        drop_leaf,
        seen: Arc::clone(&seen),
    };
    let mut rate = RateControlConfig::new(500_000);
    rate.frame_drop = drop_leaf;
    encoder.set_rate_controller(Box::new(probe), rate).unwrap();
    let mut held = 0;
    for (input, &source) in inputs.iter().enumerate() {
        let coded = encoder.encode_at(&frame(source), input as i64 * FRAME_US);
        held += usize::from(coded.metadata.held);
    }
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    (seen, held)
}

/// Every kept picture's id is its own and later than the last, and its
/// references resolve to earlier kept pictures.
fn ids_resolve(seen: &Seen) {
    let mut kept: Vec<u64> = Vec::new();
    for (planned, ids, _) in seen {
        assert_eq!(planned.picture, ids.picture, "{seen:?}");
        assert!(
            kept.last().is_none_or(|&last| last < ids.picture),
            "{seen:?}"
        );
        for reference in [ids.primary, ids.secondary].into_iter().flatten() {
            assert!(kept.contains(&reference), "{ids:?} in {seen:?}");
        }
        kept.push(ids.picture);
    }
}

/// Held inputs take no id, and the references still resolve.
#[test]
fn held_inputs_take_no_picture_id() {
    // Every source after the first given twice: the repeats are held.
    let inputs: Vec<usize> = (0..10).flat_map(|source| [source, source]).collect();
    let stream = (ParamOverrides::default(), 1, false);
    let (seen, held) = code::<nc_h264::H264Backend>(Codec::H264, stream, &inputs);
    assert!(held > 0, "no input was held");
    assert_eq!(seen.len() + held, inputs.len());
    ids_resolve(&seen);
}

/// Fixed L1T2, the first top-layer picture dropped: the base picture after
/// it predicts from the kept key, whose id it names, though its own id
/// leaves a gap (2 after the key's 0, one packet before it).
#[test]
fn a_dropped_leaf_leaves_a_gap_and_references_resolve() {
    let mut params = ParamOverrides::default();
    params.set("layers.adaptive", 0.0);
    let inputs: Vec<usize> = (0..8).collect();
    let (seen, _) = code::<nc_h264::H264Backend>(Codec::H264, (params, 2, true), &inputs);
    assert_eq!(
        seen.len(),
        inputs.len() - 1,
        "one picture dropped: {seen:?}"
    );
    let (key, base) = (seen[0].1, seen[1].1);
    assert_eq!(base.primary, Some(key.picture), "{seen:?}");
    assert!(base.picture > key.picture + 1, "no gap: {seen:?}");
    ids_resolve(&seen);
}

/// A plan that offers the secondary reference before the analysis and
/// withdraws it after (`structure.secondary_min_depth` at its maximum, above the depth this clip reaches): the
/// controller was told of it, the kept leaves report the references coded,
/// none of which is the secondary.
#[test]
fn kept_leaves_name_the_references_coded_with() {
    let mut params = ParamOverrides::default();
    params.set("structure.unified", 1.0);
    params.set("structure.secondary_min_depth", 1.0);
    let inputs: Vec<usize> = (0..24).collect();
    let (seen, _) = code::<nc_hevc::HevcBackend>(Codec::Hevc, (params, 1, false), &inputs);
    let withdrawn = seen
        .iter()
        .filter(|(planned, kept, _)| planned.secondary.is_some() && kept.secondary.is_none())
        .count();
    assert!(
        withdrawn > 0,
        "no secondary was planned and withdrawn: {seen:?}"
    );
    for (_, kept, secondary) in &seen {
        assert!(!secondary || kept.secondary.is_some(), "{kept:?}");
    }
}
