//! A spatial stream's structure choice (`Encoder::plan_spatial_structure`):
//! the rate controller is asked before the unit is planned or analysed
//! (the boundary picture's own content never reaches the offer), on the base
//! layer's own clock (a key restarts the cadence distance, whatever was held
//! or dropped before it), at a fixed structure's flat boundaries too (an
//! allocation-only choice), and with a restart where an enhancement repair
//! restarts the layered schedule (pre-review 2026-12-09, findings 1, 2, 4).
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, ControllerKind, ControllerTuning, Decision, Encoder, EncoderConfig, Feedback,
    FrameParams, FrameRate, HoldView, LayerBudget, LayerDue, ParamOverrides, RateConfig,
    RateControl, RateControlConfig, ReceiverReport, Restart, Retry, Speed, StreamSignal,
    StructureChoice, StructureOptions, TemporalPattern, TimingSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 256;
const HEIGHT: usize = 144;
/// Capture interval of the inputs (30 fps), microseconds.
const FRAME_US: i64 = 33_333;
const TARGET_BPS: u64 = 400_000;
const INPUTS: usize = 40;

/// A texture panning `speed` samples a frame (0: still).
fn frame(index: usize, speed: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let moved = x + speed * index;
                *v = (100.
                    + 60. * (moved as f64 * 0.3 + y as f64 * 0.2).sin()
                    + ((moved * 37 + y * 91) % 23) as f64) as u8;
            }
        }
    }
    picture
}

/// One offer the controller heard.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Offer {
    picture: u64,
    cadence_distance: u64,
    restart: Restart,
    single: bool,
    camera_motion: Option<f32>,
}

/// The reference spatial controller, recording each structure offer and
/// answering `pattern` for it (`None`: the encoder's choice).
struct Recorder {
    inner: Box<dyn RateControl>,
    offers: Rc<RefCell<Vec<Offer>>>,
    pattern: fn(u64) -> Option<TemporalPattern>,
    /// Units whose plan keeps only the base layer where the upper one is
    /// droppable (a short prefix), and each unit's (droppable, kept).
    short_prefix: fn(usize) -> bool,
    units: Rc<RefCell<Vec<(bool, u8)>>>,
    /// Each row set the controller was configured with, and each answered
    /// offer's chosen option rows, in call order.
    rows: Rc<RefCell<Vec<RowEvent>>>,
}

/// What the recorder saw of the rate rows.
#[derive(Clone, Debug, PartialEq)]
enum RowEvent {
    /// An offer at `picture` answered with a pattern whose option carries
    /// `rows`; `empty`: some option of the offer carried no rows.
    Chosen {
        picture: u64,
        rows: Vec<LayerBudget>,
        empty: bool,
    },
    Configured(Vec<LayerBudget>),
}

impl RateControl for Recorder {
    fn configure(&mut self, config: &RateConfig) {
        self.rows
            .borrow_mut()
            .push(RowEvent::Configured(config.layers.clone()));
        self.inner.configure(config);
    }
    fn advance(&mut self, elapsed: Duration) {
        self.inner.advance(elapsed);
    }
    fn plan_unit(&mut self, due: &[LayerDue]) -> u8 {
        let unit = self.units.borrow().len();
        let droppable = due.get(1).is_some_and(|layer| layer.droppable);
        let planned = self.inner.plan_unit(due);
        let kept = if droppable && (self.short_prefix)(unit) {
            1
        } else {
            planned
        };
        self.units.borrow_mut().push((droppable, kept));
        kept
    }
    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.inner.compute(frame)
    }
    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        self.inner.feedback(event)
    }
    fn returns_block_maps(&self) -> bool {
        self.inner.returns_block_maps()
    }
    fn measurements(&self) -> nc_encoder::Measurements {
        self.inner.measurements()
    }
    fn hold_view_of(&self, spatial: u8) -> Option<HoldView> {
        self.inner.hold_view_of(spatial)
    }
    fn receiver_report(&mut self, report: ReceiverReport) {
        self.inner.receiver_report(report);
    }
    fn plan_structure(&mut self, options: &StructureOptions<'_>) -> StructureChoice {
        self.offers.borrow_mut().push(Offer {
            picture: options.picture,
            cadence_distance: options.cadence_distance,
            restart: options.restart,
            single: options.options.len() == 1,
            camera_motion: options.facts.camera_motion,
        });
        let chosen = (self.pattern)(options.picture)
            .and_then(|pattern| options.option(pattern).map(|option| (pattern, option)));
        let Some((pattern, option)) = chosen else {
            return StructureChoice::EncoderChoice;
        };
        self.rows.borrow_mut().push(RowEvent::Chosen {
            picture: options.picture,
            rows: option.layers.to_vec(),
            empty: options.options.iter().any(|o| o.layers.is_empty()),
        });
        StructureChoice::Pattern {
            pattern,
            flat_cadence: None,
        }
    }
}

/// An encoder of `spatial` layers and `temporal` temporal layers (an
/// adaptive structure where `adaptive`), with `params` on top.
fn encoder(
    spatial: u8,
    temporal: u8,
    adaptive: bool,
    params: &[(&str, f32)],
) -> Encoder<nc_av1::Av1Backend> {
    let mut overrides = ParamOverrides::default();
    overrides.set("spatial.layers", f32::from(spatial));
    overrides.set("layers.adaptive", if adaptive { 1.0 } else { 0.0 });
    for &(name, value) in params {
        overrides.set(name, value);
    }
    Encoder::<nc_av1::Av1Backend>::new(EncoderConfig {
        codec: Codec::Av1,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: 140,
        intra_period: 24,
        temporal_layers: temporal,
        block_log2: 4,
        key_qp_offset: None,
        signal: StreamSignal {
            timing: TimingSignal::Variable,
            ..StreamSignal::default()
        },
        params: overrides,
    })
    .unwrap()
}

/// The offers of a stream coded from `source`, answered by `pattern`;
/// `before` runs before each input (a loss report, ...).
fn offers(
    encoder: Encoder<nc_av1::Av1Backend>,
    source: impl Fn(usize) -> Picture,
    pattern: fn(u64) -> Option<TemporalPattern>,
    before: impl Fn(&mut Encoder<nc_av1::Av1Backend>, usize),
) -> Vec<Offer> {
    coded(encoder, source, pattern, |_| false, before).0
}

/// What [`coded`] returns: the offers, each unit's (droppable, kept),
/// each input's (coded spatial layers, temporal layer) and the rows seen.
type Coded = (Vec<Offer>, Vec<(bool, u8)>, Vec<(usize, u8)>, Vec<RowEvent>);

/// [`offers`], with the units whose plan `short_prefix` cuts to the base
/// layer, each unit's (droppable, kept) and each input's coded spatial
/// layers and temporal layer.
fn coded(
    mut encoder: Encoder<nc_av1::Av1Backend>,
    source: impl Fn(usize) -> Picture,
    pattern: fn(u64) -> Option<TemporalPattern>,
    short_prefix: fn(usize) -> bool,
    before: impl Fn(&mut Encoder<nc_av1::Av1Backend>, usize),
) -> Coded {
    let offers: Rc<RefCell<Vec<Offer>>> = Rc::default();
    let units: Rc<RefCell<Vec<(bool, u8)>>> = Rc::default();
    let rows: Rc<RefCell<Vec<RowEvent>>> = Rc::default();
    let tuning = ControllerTuning {
        codec: Codec::Av1,
        pixels: WIDTH * HEIGHT,
        speed: Speed::Medium,
    };
    let recorder = Recorder {
        inner: ControllerKind::Rtc.build(&tuning).unwrap(),
        offers: Rc::clone(&offers),
        pattern,
        short_prefix,
        units: Rc::clone(&units),
        rows: Rc::clone(&rows),
    };
    // Layers are droppable only where the stream may drop pictures.
    let rate = RateControlConfig {
        frame_drop: (0..INPUTS).any(short_prefix),
        ..RateControlConfig::new(TARGET_BPS)
    };
    encoder
        .set_rate_controller(Box::new(recorder), rate)
        .unwrap();
    let mut layers = Vec::new();
    for input in 0..INPUTS {
        before(&mut encoder, input);
        let unit = encoder.encode_at(&source(input), input as i64 * FRAME_US);
        layers.push((unit.layers.len(), unit.metadata.temporal_layer));
    }
    drop(encoder);
    (
        Rc::try_unwrap(offers).ok().unwrap().into_inner(),
        Rc::try_unwrap(units).ok().unwrap().into_inner(),
        layers,
        Rc::try_unwrap(rows).ok().unwrap().into_inner(),
    )
}

// The recorder's pattern signature, where `None` leaves the choice to the
// controller it wraps.
#[allow(clippy::unnecessary_wraps)]
fn layered_from_8(picture: u64) -> Option<TemporalPattern> {
    Some(if picture >= 8 {
        TemporalPattern::ThreeLayer
    } else {
        TemporalPattern::Flat
    })
}

/// The offer at a boundary reads the stream before it: two sources that
/// differ only from the boundary picture on give the same offer there.
#[test]
fn a_spatial_offer_precedes_its_boundary_pictures_analysis() {
    let still = offers(
        encoder(2, 3, true, &[]),
        |i| frame(i, 0),
        layered_from_8,
        |_, _| (),
    );
    let moving_from_8 = offers(
        encoder(2, 3, true, &[]),
        |i| frame(i, if i >= 8 { 6 } else { 0 }),
        layered_from_8,
        |_, _| (),
    );
    let at = |offers: &[Offer]| {
        *offers
            .iter()
            .find(|o| o.picture == 8)
            .expect("offered at 8")
    };
    assert_eq!(at(&still), at(&moving_from_8));
}

/// After a key the cadence distance counts the base layer's pictures from
/// it, whatever was held before it.
#[test]
fn a_spatial_offer_counts_from_the_key_on_the_base_layers_clock() {
    let offers = offers(
        encoder(2, 3, true, &[("hold.enable", 1.0)]),
        // Still from 16 on: the inputs before the second key may be held.
        |i| frame(i, if i < 16 { 2 } else { 0 }),
        |_| None,
        |_, _| (),
    );
    let keys: Vec<Offer> = offers
        .iter()
        .copied()
        .filter(|o| o.restart == Restart::Key)
        .collect();
    assert!(keys.len() >= 2, "{offers:?}");
    for offer in &offers {
        let key = keys
            .iter()
            .rev()
            .find(|k| k.picture <= offer.picture)
            .expect("a key before every offer");
        if offer.restart == Restart::Continue {
            assert_eq!(
                offer.cadence_distance,
                offer.picture - key.picture,
                "{offers:?}"
            );
        }
    }
}

/// A fixed (L2T1) spatial stream is still offered its flat boundaries: an
/// allocation-only choice.
#[test]
fn a_fixed_spatial_stream_is_offered_its_flat_boundaries() {
    let offers = offers(
        encoder(2, 1, false, &[]),
        |i| frame(i, 2),
        |_| None,
        |_, _| (),
    );
    assert!(
        offers
            .iter()
            .any(|o| o.single && o.restart == Restart::Continue),
        "{offers:?}"
    );
    assert!(
        offers
            .iter()
            .all(|o| o.cadence_distance % 4 == 0 || o.restart != Restart::Continue)
    );
}

/// An enhancement repair that restarts the layered schedule off the grid is
/// offered as a restart.
#[test]
fn an_enhancement_repair_restarts_the_spatial_structure() {
    let offers = offers(
        encoder(2, 3, true, &[]),
        |i| frame(i, 2),
        |_| Some(TemporalPattern::ThreeLayer),
        |encoder, input| {
            // Unit 8's S1 picture is a T0 (referenced), lost: repaired at
            // unit 11, off the four-picture grid.
            if input == 11 {
                encoder.report_layer_loss(8, 1);
            }
        },
    );
    assert!(
        offers
            .iter()
            .any(|o| o.restart == Restart::LongTermRecovery && o.picture > 8),
        "{offers:?}"
    );
}

#[allow(clippy::unnecessary_wraps)] // As `layered_from_8`.
fn layered_8_to_16(picture: u64) -> Option<TemporalPattern> {
    Some(if (8..16).contains(&picture) {
        TemporalPattern::ThreeLayer
    } else {
        TemporalPattern::Flat
    })
}

/// Across a switch (flat to layered at 8, back at 16) a plan that keeps only
/// the base layer where the upper one is droppable is coded as planned, and
/// the drop plan reads the staged pattern: the base pictures (T0) of the
/// layered stretch are never offered as droppable, though the flat pattern
/// before the switch was droppable everywhere.
#[test]
fn a_short_prefix_across_a_switch_is_coded_as_planned() {
    let (_, units, layers, _) = coded(
        encoder(2, 3, true, &[]),
        |i| frame(i, 2),
        layered_8_to_16,
        |unit| (6..11).contains(&unit) || (14..19).contains(&unit),
        |_, _| (),
    );
    assert!(
        units
            .iter()
            .any(|&(droppable, kept)| droppable && kept == 1),
        "{units:?}"
    );
    for (unit, (&(_, kept), &(coded, temporal))) in units.iter().zip(&layers).enumerate() {
        assert_eq!(
            coded,
            usize::from(kept),
            "unit {unit}: {units:?} {layers:?}"
        );
        if (8..16).contains(&unit) && temporal == 0 {
            assert_eq!(
                coded, 2,
                "unit {unit}: a layered base dropped: {units:?} {layers:?}"
            );
        }
    }
}

/// A spatial stream's default controller reads its structure choice's
/// inputs from its base layer's learned size model: every input the size
/// model provides is observed (not missing) once the stream has run a
/// while (pre-review 2026-12-09, finding 3).
#[test]
fn a_spatial_streams_chooser_inputs_are_observed() {
    let mut encoder = encoder(2, 1, false, &[]);
    encoder
        .set_rate_control(RateControlConfig::new(TARGET_BPS))
        .unwrap();
    for input in 0..INPUTS {
        encoder.encode_at(&frame(input, 2), input as i64 * FRAME_US);
    }
    let state = encoder.rate_controller_state();
    for name in [
        "sf_err_d1",
        "sf_zero_d1",
        "sf_source_change",
        "sf_intra_variance",
        "sf_near_zero",
        "sf_forecast_miss",
        "sf_noise_step",
        "sf_err_noise",
    ] {
        let value = state.iter().find(|(n, _)| *n == name).map_or_else(
            || panic!("{name} not in the rate log: {state:?}"),
            |&(_, v)| v,
        );
        assert!(value.is_finite(), "{name} = {value}: {state:?}");
    }
}

/// Every option of a spatial offer carries the rows the controller is
/// configured with while it is coded: at each switch (flat to L1T3 at 8,
/// back at 16), the configuration that follows the answer carries exactly
/// the chosen option's rows (pre-review of the 2026-12-09 stack, finding 6:
/// every spatial option carried none).
#[test]
fn a_spatial_offer_carries_the_rows_its_answer_configures() {
    let (_, _, _, events) = coded(
        encoder(2, 3, true, &[]),
        |i| frame(i, 2),
        layered_8_to_16,
        |_| false,
        |_, _| (),
    );
    let mut switches = 0;
    let mut in_force: Option<&[LayerBudget]> = None;
    for (at, event) in events.iter().enumerate() {
        match event {
            RowEvent::Configured(rows) => in_force = Some(rows),
            RowEvent::Chosen {
                picture,
                rows,
                empty,
            } => {
                assert!(!empty, "picture {picture}: an option without rows");
                if in_force == Some(rows.as_slice()) {
                    continue;
                }
                // A switch: the next configuration carries the chosen rows.
                let next = events[at + 1..]
                    .iter()
                    .map_while(|e| match e {
                        RowEvent::Configured(rows) => Some(rows),
                        RowEvent::Chosen { .. } => None,
                    })
                    .next();
                assert_eq!(next, Some(rows), "picture {picture}: {events:#?}");
                switches += 1;
            }
        }
    }
    assert!(switches >= 2, "{events:#?}");
}
