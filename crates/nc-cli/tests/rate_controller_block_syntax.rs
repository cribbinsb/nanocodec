//! Block-quantizer syntax across rate-controller changes
//! (`rate_control/api.rs` `RateControl::returns_block_maps`): the syntax
//! belongs to the coded sequence, so a controller replaced mid-stream
//! changes it only at a key, and a new sequence (`set_resolution`) takes the
//! installed controller's declaration, not the preset's. Each stream is
//! decoded by the codec's own decoder, picture by picture: a slice coded
//! with syntax its parameter sets do not announce fails there.
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    BlockMap, CodeDecision, Codec, CodecBackend, Decision, Encoder, EncoderConfig, Feedback,
    FrameParams, FrameRate, ParamOverrides, QP_PER_OCTAVE, RateConfig, RateControl,
    RateControlConfig, Retry, StreamSignal,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const WIDTH: usize = 128;
const HEIGHT: usize = 96;
const FRAMES: usize = 8;
/// The input before which the controller is replaced: mid-GOP.
const SWITCH: usize = 2;
/// The step every picture is coded at, sample levels.
const STEP: f64 = 16.;
/// The finer cells' offset, QP units: half the base step.
const FINER: f64 = -QP_PER_OCTAVE;

/// A texture panning one sample a frame, `width` samples wide.
fn frame(index: usize, width: usize) -> Picture {
    let mut picture = Picture::new(width, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, v) in view.row_mut(y).iter_mut().enumerate() {
                let x = x + index;
                *v = ((x * 13 + y * 7 + (x * y) % 17) % 200 + 20) as u8;
            }
        }
    }
    picture
}

/// Codes every picture at `step`; with `maps`, its left half `offset`
/// from it ([`STEP`] and [`FINER`] but in [`Fixed::at`]).
pub(crate) struct Fixed {
    maps: bool,
    step: f64,
    offset: f64,
    map: Vec<f64>,
}

impl Fixed {
    pub(crate) fn boxed(maps: bool) -> Box<Self> {
        Box::new(Self::at(maps, STEP, FINER))
    }

    fn at(maps: bool, step: f64, offset: f64) -> Self {
        Self {
            maps,
            step,
            offset,
            map: Vec::new(),
        }
    }
}

impl RateControl for Fixed {
    fn configure(&mut self, _config: &RateConfig) {}

    fn advance(&mut self, _elapsed: Duration) {}

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.map.clear();
        if let Some(cells) = frame.blocks.filter(|_| self.maps) {
            let grid = cells.grid;
            self.map.extend((0..grid.len()).map(|cell| {
                if cell % grid.cols < grid.cols / 2 {
                    self.offset
                } else {
                    0.
                }
            }));
        }
        Decision::Code(CodeDecision {
            block_offsets: (!self.map.is_empty()).then_some(BlockMap {
                qp_offsets: &self.map,
                cells: None,
                squares: false,
            }),
            ..CodeDecision::at(self.step)
        })
    }

    fn feedback(&mut self, _event: Feedback<'_>) -> Option<Retry> {
        None
    }

    fn returns_block_maps(&self) -> bool {
        self.maps
    }
}

fn encoder<B: CodecBackend>(codec: Codec, params: ParamOverrides) -> Encoder<B> {
    Encoder::<B>::new(EncoderConfig {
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
        params,
    })
    .unwrap()
}

/// The packets of a stream whose controller declaring `before` is replaced
/// by one declaring `after` before input [`SWITCH`].
fn switched<B: CodecBackend>(codec: Codec, before: bool, after: bool) -> Vec<Vec<u8>> {
    let mut encoder = encoder::<B>(codec, ParamOverrides::default());
    let rate = RateControlConfig::new(500_000);
    encoder
        .set_rate_controller(Fixed::boxed(before), rate)
        .unwrap();
    (0..FRAMES)
        .map(|index| {
            if index == SWITCH {
                encoder
                    .set_rate_controller(Fixed::boxed(after), rate)
                    .unwrap();
            }
            encoder.encode(&frame(index, WIDTH)).data
        })
        .collect()
}

/// Every packet of each switch decodes, in both directions.
fn switches_decode<B: CodecBackend>(codec: Codec, decode: impl Fn(&[Vec<u8>]) -> Option<usize>) {
    for (before, after) in [(false, true), (true, false)] {
        let packets = switched::<B>(codec, before, after);
        assert_eq!(
            decode(&packets),
            None,
            "{codec:?}: maps {before} -> {after}: the first packet that fails"
        );
    }
}

/// The index of the first packet `decode` refuses.
fn first_failure<E>(
    packets: &[Vec<u8>],
    mut decode: impl FnMut(&[u8]) -> Result<Picture, E>,
) -> Option<usize> {
    packets.iter().position(|packet| decode(packet).is_err())
}

#[test]
fn a_controller_switch_keeps_hevc_decodable() {
    switches_decode::<nc_hevc::HevcBackend>(Codec::Hevc, |packets| {
        let mut decoder = nc_hevc::Decoder::new();
        first_failure(packets, |p| decoder.decode(p))
    });
}

#[test]
fn a_controller_switch_keeps_vvc_decodable() {
    switches_decode::<nc_vvc::VvcBackend>(Codec::Vvc, |packets| {
        let mut decoder = nc_vvc::Decoder::new();
        first_failure(packets, |p| decoder.decode(p))
    });
}

#[test]
fn a_controller_switch_keeps_av1_decodable() {
    switches_decode::<nc_av1::Av1Backend>(Codec::Av1, |packets| {
        let mut decoder = nc_av1::Decoder::new();
        first_failure(packets, |p| decoder.decode(p))
    });
}

#[test]
fn a_controller_switch_keeps_vp9_decodable() {
    switches_decode::<nc_vp9::Vp9Backend>(Codec::Vp9, |packets| {
        let mut decoder = nc_vp9::Decoder::new();
        first_failure(packets, |p| decoder.decode(p))
    });
}

/// A controller that returns no maps, resized from [`WIDTH`] to a wider
/// picture after one input: the stream, coded with the preset's own block
/// terms on (whose planner sets the syntax up for a fresh backend), equals
/// the one coded with them off, where nothing sets it up.
fn resize_keeps_the_declaration<B: CodecBackend>(codec: Codec) {
    let code = |params: ParamOverrides| {
        let mut encoder = encoder::<B>(codec, params);
        encoder
            .set_rate_controller(Fixed::boxed(false), RateControlConfig::new(500_000))
            .unwrap();
        let mut stream = encoder.encode(&frame(0, WIDTH)).data;
        let wider = WIDTH + 32;
        encoder.set_resolution(wider, HEIGHT).unwrap();
        for index in 1..3 {
            stream.extend(encoder.encode(&frame(index, wider)).data);
        }
        stream
    };
    let mut off = ParamOverrides::default();
    off.set("persist.reuse", 0.);
    off.set("layers.propagation", 0.);
    assert!(
        code(ParamOverrides::default()) == code(off),
        "{codec:?}: the resized stream took the preset's block syntax"
    );
}

#[test]
fn a_resized_hevc_stream_keeps_the_controllers_declaration() {
    resize_keeps_the_declaration::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn a_resized_vvc_stream_keeps_the_controllers_declaration() {
    resize_keeps_the_declaration::<nc_vvc::VvcBackend>(Codec::Vvc);
}

/// Far past VP9's coarsest step: every picture is coded at qindex 255.
const PAST_COARSEST: f64 = 1e6;

/// VP9 at its largest quantizer with a map of coarser offsets, which no
/// block can take there: no block-quantizer syntax is coded, so the stream
/// is the one coded with no map (nc-vp9 `finish_segment_quantizers`: the
/// segment ids cost 48 bits a picture and overran a strict buffer,
/// `rc_stability` `videos283` VP9 medium L1T2 124k-dip15for1s).
#[test]
fn a_vp9_map_no_block_can_take_codes_no_segmentation() {
    let code = |maps: bool| {
        let mut encoder = encoder::<nc_vp9::Vp9Backend>(Codec::Vp9, ParamOverrides::default());
        encoder
            .set_rate_controller(
                Box::new(Fixed::at(maps, PAST_COARSEST, QP_PER_OCTAVE)),
                RateControlConfig::new(500_000),
            )
            .unwrap();
        (0..FRAMES)
            .map(|index| encoder.encode(&frame(index, WIDTH)).data)
            .collect::<Vec<_>>()
    };
    assert_eq!(code(true), code(false));
}

/// The packets of a stream under a strict buffer starved so that every
/// picture comes in over its hard room at the largest quantizer, coded at
/// [`PAST_COARSEST`] with a map of finer offsets (`maps`) or none.
fn starved<B: CodecBackend>(codec: Codec, maps: bool) -> Vec<Vec<u8>> {
    let mut encoder = encoder::<B>(codec, ParamOverrides::default());
    encoder
        .set_rate_controller(
            Box::new(Fixed::at(maps, PAST_COARSEST, FINER)),
            starved_rate(),
        )
        .unwrap();
    (0..FRAMES)
        .map(|index| encoder.encode(&frame(index, WIDTH)).data)
        .collect()
}

/// A strict buffer every textured picture overruns at the largest quantizer.
fn starved_rate() -> RateControlConfig {
    RateControlConfig {
        strict_buffer: true,
        buffer_ms: STARVED_BUFFER_MS,
        ..RateControlConfig::new(STARVED_BPS)
    }
}

/// VP9 under a starved strict buffer with a map of finer offsets: the
/// encoder codes each picture again with every block at the frame step
/// (`Encoder::flat_strict_retry`), so the kept stream is the one coded with
/// no map (`rc_stability` `videos283` VP9 medium L1T2 124k-dip15for1s: finer
/// leaves at qindex 255 overran the strict buffer).
#[test]
fn a_vp9_picture_over_its_strict_room_at_the_largest_quantizer_drops_its_finer_blocks() {
    assert_eq!(
        starved::<nc_vp9::Vp9Backend>(Codec::Vp9, true),
        starved::<nc_vp9::Vp9Backend>(Codec::Vp9, false)
    );
}

/// The same on AV1, whose re-code takes its block-QP syntax from the retry's
/// plan (`delta_q_present`, nc-av1 `backend/delta_q.rs`): the flat re-code
/// codes none, so its bytes are those of the stream coded with block QP off
/// (before, it kept the mapped attempt's syntax and coded zero deltas).
#[test]
fn an_av1_flat_strict_retry_codes_no_block_quantizer_syntax() {
    assert_eq!(
        starved::<nc_av1::Av1Backend>(Codec::Av1, true),
        starved::<nc_av1::Av1Backend>(Codec::Av1, false)
    );
}

/// What a controller heard of one coding: a trial or the kept coding,
/// whether its blocks realised a finer step than the picture's, and (kept)
/// whether it was the encoder's flat last-resort coding.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Heard {
    Trial { finer: bool },
    Kept { finer: bool, flat: bool },
}

/// [`Fixed`], recording what it hears.
struct Recorded {
    fixed: Fixed,
    heard: Rc<RefCell<Vec<Heard>>>,
}

impl RateControl for Recorded {
    fn configure(&mut self, config: &RateConfig) {
        self.fixed.configure(config);
    }

    fn advance(&mut self, elapsed: Duration) {
        self.fixed.advance(elapsed);
    }

    fn compute(&mut self, frame: &FrameParams<'_>) -> Decision<'_> {
        self.fixed.compute(frame)
    }

    fn feedback(&mut self, event: Feedback<'_>) -> Option<Retry> {
        let heard = match event {
            Feedback::Trial(attempt) => Heard::Trial {
                finer: attempt.effective_step < attempt.step,
            },
            Feedback::Kept(attempt, stats) => Heard::Kept {
                finer: attempt.effective_step < attempt.step,
                flat: stats.flat_coding,
            },
        };
        self.heard.borrow_mut().push(heard);
        self.fixed.feedback(event)
    }

    fn returns_block_maps(&self) -> bool {
        self.fixed.returns_block_maps()
    }
}

/// The last-resort flat re-code under a starved strict buffer, as the
/// controller hears it: each picture's mapped coding, discarded, comes once
/// as a trial with its finer blocks, and the kept coding says it is the flat
/// one, at the picture's step (the default controller then learns it at a
/// unit block ratio, not at the discarded map's).
#[test]
fn a_flat_strict_retry_reports_the_discarded_coding_and_the_flat_one() {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let mut encoder = encoder::<nc_vp9::Vp9Backend>(Codec::Vp9, ParamOverrides::default());
    let control = Recorded {
        fixed: Fixed::at(true, PAST_COARSEST, FINER),
        heard: Rc::clone(&heard),
    };
    encoder
        .set_rate_controller(Box::new(control), starved_rate())
        .unwrap();
    for index in 0..FRAMES {
        encoder.encode(&frame(index, WIDTH));
    }
    let heard = heard.borrow();
    let pictures = [
        Heard::Trial { finer: true },
        Heard::Kept {
            finer: false,
            flat: true,
        },
    ];
    assert_eq!(heard.len(), 2 * FRAMES, "{heard:?}");
    for picture in heard.chunks(2) {
        assert_eq!(picture, pictures, "{heard:?}");
    }
}

/// A target far under the textured pictures at VP9's largest quantizer.
const STARVED_BPS: u64 = 500;
/// A buffer (50 bits) every picture overruns at the largest quantizer.
const STARVED_BUFFER_MS: u32 = 100;
