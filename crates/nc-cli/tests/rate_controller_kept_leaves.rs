//! The kept coding's leaves through the rate control trait
//! (`rate_control/api.rs` `KeptStats::prediction`): a controller that asks
//! (`Measurements::kept_leaves`) is lent every leaf of the final coding,
//! tiling an inter picture (a key lists none), at the coded step, with its prediction; survival
//! shares of residual-coded leaves only where asked for
//! (`Measurements::leaf_survival`) and measured, never 0 for unmeasured. Asking
//! changes no stream. A picture whose decision does not ask
//! (`CodeDecision::record_leaves`) reports none. H.264 (16x16 macroblocks tile 128x96 exactly) and
//! VP9. A leaf coded without a residual reports share 1 however it was
//! coded (H.264: `P_Skip` or an inter macroblock with no coded block).
//! Every codec reports the still half's leaves as zero-vector copies
//! (`KeptLeaf::zero_copy`, which the reuse term reads): until 2026-12-11
//! HEVC and VP9 reported none, so the term re-measured every still cell
//! they coded (tracked dirty cells per frame HEVC 428 and VP9 497 against
//! H.264's 128 on the same clips).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback, FrameKind,
    FrameParams, FrameRate, LeafSource, Measurements, ParamOverrides, PictureIds, RateConfig,
    RateControl, RateControlConfig, Retry, StreamSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 8;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;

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

/// What one kept picture's leaves said.
#[derive(Debug, Default)]
struct Picked {
    key: bool,
    area: usize,
    /// Leaves whose step is not the kept step.
    off_step: usize,
    intra: usize,
    copies: usize,
    predicted: usize,
    /// Survival shares: measured ones, and how many lie outside 0..=1.
    shares: usize,
    bad_shares: usize,
    /// Leaves with share exactly 1 (coded without residual).
    whole: usize,
    /// Residual leaves without a share.
    unmeasured: usize,
    /// Predictions from a reference the picture does not have.
    bad_sources: usize,
    /// Copies in the panning half, and copies whose prediction is not
    /// the primary reference at the zero vector.
    moved_copies: usize,
    bad_copies: usize,
}

struct Probe {
    survival: bool,
    /// Ask on every `ask_every`th picture only.
    ask_every: usize,
    /// Pictures computed, and whether the last one asked.
    computed: usize,
    asked: bool,
    ids: Option<PictureIds>,
    key: bool,
    seen: Rc<RefCell<Vec<Picked>>>,
}

impl RateControl for Probe {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        (self.ids, self.key) = (Some(frame.ids), frame.kind == FrameKind::Key);
        self.asked = self.computed.is_multiple_of(self.ask_every);
        self.computed += 1;
        Decision::Code(CodeDecision {
            record_leaves: self.asked,
            ..CodeDecision::at(STEP)
        })
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        let Feedback::Kept(attempt, stats) = event else {
            return None;
        };
        if !self.asked {
            assert!(stats.prediction.is_none(), "leaves of a picture not asked");
            return None;
        }
        let leaves = stats.prediction.expect("asked for the kept leaves");
        assert_eq!(Some(leaves.ids), self.ids);
        let mut picked = Picked {
            key: self.key,
            ..Picked::default()
        };
        for leaf in leaves.iter() {
            picked.area += leaf.size.0 * leaf.size.1;
            picked.off_step += usize::from(leaf.step.to_bits() != attempt.step.to_bits());
            picked.copies += usize::from(leaf.zero_vector_copy);
            picked.moved_copies += usize::from(leaf.zero_vector_copy && leaf.origin.0 >= WIDTH / 2);
            let zero_primary = leaf.prediction.is_some_and(|prediction| {
                prediction.vector == (0, 0) && matches!(prediction.source, LeafSource::Primary)
            });
            picked.bad_copies += usize::from(leaf.zero_vector_copy && !zero_primary);
            let Some(prediction) = leaf.prediction else {
                picked.intra += 1;
                continue;
            };
            picked.predicted += 1;
            let secondary = matches!(
                prediction.source,
                LeafSource::Secondary | LeafSource::Compound { .. }
            );
            picked.bad_sources += usize::from(secondary && leaves.ids.secondary.is_none());
            match prediction.survival {
                Some(share) => {
                    picked.shares += 1;
                    picked.bad_shares += usize::from(!(0. ..=1.).contains(&share));
                    picked.whole += usize::from(share >= 1.);
                }
                None => picked.unmeasured += 1,
            }
        }
        self.seen.borrow_mut().push(picked);
        None
    }

    fn measurements(&self) -> Measurements {
        Measurements {
            kept_leaves: true,
            leaf_survival: self.survival,
            ..Measurements::default()
        }
    }
}

fn code<B: CodecBackend>(
    codec: Codec,
    (survival, ask_every): (bool, usize),
) -> (Vec<Picked>, Vec<u8>) {
    let mut encoder = Encoder::<B>::new(EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match codec {
            Codec::Vp9 | Codec::Av1 | Codec::Av2 => 120,
            _ => 30,
        },
        intra_period: 60,
        temporal_layers: 1,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params: ParamOverrides::default(),
    })
    .unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let probe = Probe {
        survival,
        ask_every,
        computed: 0,
        asked: false,
        ids: None,
        key: false,
        seen: Rc::clone(&seen),
    };
    encoder
        .set_rate_controller(Box::new(probe), RateControlConfig::new(500_000))
        .unwrap();
    let mut stream = Vec::new();
    for index in 0..FRAMES {
        stream.extend_from_slice(&encoder.encode(&frame(index)).data);
    }
    let seen = std::mem::take(&mut *seen.borrow_mut());
    (seen, stream)
}

fn kept_leaves<B: CodecBackend>(codec: Codec, exact_tiling: bool, planner_statistics: bool) {
    let (unasked, plain) = code::<B>(codec, (false, 1));
    let (asked, measured) = code::<B>(codec, (true, 1));
    assert!(
        plain == measured,
        "{codec:?}: measuring survival moved the stream"
    );
    assert_eq!((unasked.len(), asked.len()), (FRAMES, FRAMES));
    // Asked on every other picture: those report, the others none, and
    // the stream is the same.
    let (alternate, alternate_stream) = code::<B>(codec, (true, 2));
    assert!(
        plain == alternate_stream,
        "{codec:?}: asking moved the stream"
    );
    assert_eq!(alternate.len(), FRAMES.div_ceil(2), "{codec:?}");
    for (every_other, every) in alternate.iter().zip(asked.iter().step_by(2)) {
        assert_eq!(
            (every_other.area, every_other.predicted, every_other.shares),
            (every.area, every.predicted, every.shares),
            "{codec:?}"
        );
    }
    for picked in unasked.iter().chain(&asked) {
        // A key lists no leaves: all its blocks are intra.
        if picked.key {
            assert_eq!(picked.area, 0, "{codec:?} {picked:?}");
            continue;
        }
        // The leaves tile the picture (the coded one, which a 64x64 grid
        // pads), at the kept step (no map was given), from references it has.
        if exact_tiling {
            assert_eq!(picked.area, WIDTH * HEIGHT, "{codec:?} {picked:?}");
        } else {
            assert!(picked.area >= WIDTH * HEIGHT, "{codec:?} {picked:?}");
        }
        assert_eq!(picked.off_step, 0, "{codec:?} {picked:?}");
        assert_eq!(picked.bad_sources, 0, "{codec:?} {picked:?}");
        assert_eq!(picked.bad_shares, 0, "{codec:?} {picked:?}");
        assert!(picked.predicted > 0, "{codec:?} {picked:?}");
    }
    // Asked, residual leaves carry their measured share (a leaf whose
    // planner statistics are missing still has none, never 0); unasked,
    // only leaves coded without a residual have one (exactly 1).
    let shares = |pictures: &[Picked]| pictures.iter().map(|p| p.shares).sum::<usize>();
    if planner_statistics {
        assert!(shares(&asked) > shares(&unasked), "{codec:?}");
    } else {
        // On this clip no residual leaf has the statistics its survival is
        // measured from: asking measures nothing more, and none reads as 0
        // (before the per-leaf record they all read 0).
        assert_eq!(shares(&asked), shares(&unasked), "{codec:?}");
    }
    // The panning half is residual-coded somewhere: unmeasured unasked.
    assert!(unasked.iter().any(|p| p.unmeasured > 0), "{codec:?}");
    // The still half is copied at the zero vector ([`copies_reported`]).
    assert!(unasked.iter().any(|p| p.copies > 0), "{codec:?}");
    // Every leaf coded without a residual carries all of its reference
    // (share 1), whether coded as the codec's skip or as an ordinary inter
    // leaf with no coded block (H.264: before `last_cu_skipped`, only the
    // engine's skip runs did, 14 of the 24 still macroblocks here).
    for picked in unasked.iter().filter(|p| !p.key) {
        assert!(picked.whole >= picked.copies, "{codec:?} {picked:?}");
    }
}

/// The still half's leaves reach the controller as zero-vector copies,
/// coded leaves and static skips alike, and no leaf of the panning half, nor
/// one predicted otherwise, does.
fn copies_reported<B: CodecBackend>(codec: Codec) {
    let (pictures, _) = code::<B>(codec, (false, 1));
    let inter = pictures.iter().filter(|p| !p.key);
    assert!(inter.clone().count() > 0, "{codec:?}");
    assert!(
        inter.clone().all(|p| p.copies > 0),
        "{codec:?} {pictures:?}"
    );
    assert!(
        inter
            .clone()
            .all(|p| p.moved_copies == 0 && p.bad_copies == 0),
        "{codec:?} {pictures:?}"
    );
}

#[test]
fn every_codec_reports_its_still_leaves_as_copies() {
    copies_reported::<nc_h264::H264Backend>(Codec::H264);
    copies_reported::<nc_hevc::HevcBackend>(Codec::Hevc);
    copies_reported::<nc_vp9::Vp9Backend>(Codec::Vp9);
    copies_reported::<nc_av1::Av1Backend>(Codec::Av1);
    copies_reported::<nc_av2::Av2Backend>(Codec::Av2);
    copies_reported::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn a_controller_reads_the_kept_leaves_on_h264() {
    kept_leaves::<nc_h264::H264Backend>(Codec::H264, true, false);
}

#[test]
fn a_controller_reads_the_kept_leaves_on_vp9() {
    kept_leaves::<nc_vp9::Vp9Backend>(Codec::Vp9, false, true);
}
