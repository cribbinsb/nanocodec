//! The caller's frame is read during the encode call only: every codec
//! codes the same stream from one buffer that is overwritten with garbage
//! as soon as each `encode_raw` / `look_ahead` returns (and refilled just
//! before the next call) as from untouched buffers, one per input, that
//! all stay alive.
//!
//! What this proves, and what it does not. In safe Rust the borrow of a
//! `RawFrame` ends with the call, so the encoder cannot read the buffer
//! afterwards whatever this test does; the same check through the C ABI,
//! where a raw pointer could be kept, is `nc-capi`'s
//! `ffi::input_poison_tests`. Here the two runs differ in the identity and
//! reuse of the caller's memory: a stream that depended on a buffer's
//! address, on a buffer being fresh, or on reading one input through
//! another's borrow would differ. It does NOT prove that the encoder keeps
//! no copy of the input: a copy made during the call codes the same stream
//! from both runs; what the encoder keeps is bounded by its own tests
//! (docs/handoff/zero-copy-input.md, "Proof").
//!
//! Each codec runs every structure it supports ([`Structure`]) at a size no
//! codec codes unpadded (NV12, padded strides) and at an aligned size
//! (I420), from inputs that move and repeat ([`SCHEDULE`]).

use nc_common::{PlaneView, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, EncoderConfig, FrameRate, ParamOverrides,
    StreamSignal, TimingSignal,
};

/// A size every codec codes as it is (whole 64-sample superblocks).
const ALIGNED: (usize, usize) = (128, 64);
/// Not a multiple of 8 either way: every codec pads both edges
/// (`raw_input.rs`).
const UNALIGNED: (usize, usize) = (100, 58);
/// Bytes past each row of the caller's planes (a caller's stride).
const STRIDE_PAD: usize = 6;
/// What the bytes past each row hold; the encoder must never read them.
const STRIDE_FILL: u8 = 0xEE;
/// The first poison: every byte of the buffer.
const POISON: u8 = 0xA5;
/// Capture interval of the inputs (30 fps).
const FRAME_US: i64 = 33_333;
/// The source picture of each input: motion, single repeats and a run of
/// repeats (a recurring repeat is what frame hold holds, `hold.rs`).
const SCHEDULE: [usize; 11] = [0, 1, 1, 2, 2, 3, 3, 3, 4, 5, 6];
/// The input before which the stream is reconfigured (a forced key, a new
/// size), and the one before which a coded-size switch is undone.
const SWITCH_INPUT: usize = 5;
const RESTORE_INPUT: usize = 8;
/// Key interval of [`Structure::Keys`]: several periodic keys in the run.
const SHORT_INTRA_PERIOD: u32 = 4;
/// No periodic key in the run.
const LONG_INTRA_PERIOD: u32 = 1000;
/// AV1 superres at half width (`av1.superres_denom`, AV1 §5.9.8): the
/// coded picture is narrower than the stream, so a source scaler runs.
const SUPERRES_HALF_WIDTH: f32 = 16.0;

/// How the caller lays its frame out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    I420,
    Nv12,
}

/// The stream structure a case codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Structure {
    /// One layer, one key.
    Flat,
    /// Fixed temporal layers (L1T2, L1T3).
    TemporalLayers(u8),
    /// Timestamped inputs with variable timing, as a repeat source is sent:
    /// recurring repeats are held (asserted).
    Hold,
    /// Periodic keys and a key on request.
    Keys,
    /// `Encoder::set_resolution` mid-stream: a key at a new stream size.
    Resize,
    /// `Encoder::set_coded_resolution` mid-stream and back: scaled
    /// references and a source scaler, no key.
    CodedResize,
    /// A source scaler from the first frame (AV1 superres).
    Superres,
    /// Two spatial layers.
    SpatialLayers,
    /// The second input handed over before the first (`look_ahead`).
    LookAhead,
}

impl Structure {
    const ALL: [Self; 10] = [
        Self::Flat,
        Self::TemporalLayers(2),
        Self::TemporalLayers(3),
        Self::Hold,
        Self::Keys,
        Self::Resize,
        Self::CodedResize,
        Self::Superres,
        Self::SpatialLayers,
        Self::LookAhead,
    ];

    /// Whether `codec` offers the structure: scaled references and superres
    /// are AV1's (`CodecBackend::supports_scaled_references`), spatial
    /// layers AV1's and VP9's (`CodecBackend::max_spatial_layers`).
    fn offered_by(self, codec: Codec) -> bool {
        match self {
            Self::CodedResize | Self::Superres => codec == Codec::Av1,
            Self::SpatialLayers => matches!(codec, Codec::Av1 | Codec::Vp9),
            _ => true,
        }
    }

    fn temporal_layers(self) -> u8 {
        match self {
            Self::TemporalLayers(count) => count,
            _ => 1,
        }
    }

    fn params(self, mut params: ParamOverrides) -> ParamOverrides {
        match self {
            // The fixed pattern, so every layer is coded in a short run.
            Self::TemporalLayers(_) => params.set("layers.adaptive", 0.0),
            Self::Superres => params.set("av1.superres_denom", SUPERRES_HALF_WIDTH),
            Self::SpatialLayers => params.set("spatial.layers", 2.0),
            // The engine default, set here so no preset turns it off.
            Self::LookAhead => params.set("rate.fixed_qp_moving_key", 6.0),
            // Every input coded, so the short run holds several periods.
            Self::Keys => params.set("hold.enable", 0.0),
            _ => {}
        }
        params
    }

    /// The stream size for a nominal `size`: spatial layers code a
    /// half-size base layer, so the stream is twice the size and the base
    /// layer has the nominal (padded or aligned) one.
    fn stream_size(self, (width, height): (usize, usize)) -> (usize, usize) {
        match self {
            Self::SpatialLayers => (2 * width, 2 * height),
            _ => (width, height),
        }
    }
}

/// One encode: a codec at a rung, a structure, and the caller's frames.
#[derive(Debug, Clone)]
struct Case {
    codec: Codec,
    speed: &'static str,
    params: ParamOverrides,
    structure: Structure,
    layout: Layout,
    size: (usize, usize),
}

/// Sample (`x`, `y`) of plane `plane` (0 luma, 1 Cb, 2 Cr) of source
/// picture `source`: a texture moving 2 samples a picture, chroma included.
fn sample(plane: usize, x: usize, y: usize, source: usize) -> u8 {
    let u = x + 2 * source;
    ((u * 13 + y * 7 + (u * y) % 29 + plane * 40) % 220 + 16) as u8
}

/// A frame in the caller's own memory: its planes with [`STRIDE_PAD`] bytes
/// past each row.
#[derive(Debug)]
struct CallerFrame {
    layout: Layout,
    width: usize,
    height: usize,
    /// Luma, then Cb and Cr (I420) or the interleaved chroma (NV12).
    planes: Vec<Vec<u8>>,
}

impl CallerFrame {
    fn new(layout: Layout, (width, height): (usize, usize)) -> Self {
        let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
        let plane =
            |row_bytes: usize, rows: usize| vec![STRIDE_FILL; (row_bytes + STRIDE_PAD) * rows];
        let planes = match layout {
            Layout::I420 => vec![
                plane(width, height),
                plane(chroma_width, chroma_height),
                plane(chroma_width, chroma_height),
            ],
            Layout::Nv12 => vec![
                plane(width, height),
                plane(nc_common::NV12_CHROMA_BYTES * chroma_width, chroma_height),
            ],
        };
        Self {
            layout,
            width,
            height,
            planes,
        }
    }

    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Bytes of a row of plane `index` that hold samples.
    fn row_bytes(&self, index: usize) -> usize {
        let chroma_width = self.width.div_ceil(2);
        match (self.layout, index) {
            (_, 0) => self.width,
            (Layout::I420, _) => chroma_width,
            (Layout::Nv12, _) => nc_common::NV12_CHROMA_BYTES * chroma_width,
        }
    }

    /// Write source picture `source` into the planes.
    fn fill(&mut self, source: usize) {
        for index in 0..self.planes.len() {
            let row_bytes = self.row_bytes(index);
            let interleaved = self.layout == Layout::Nv12 && index > 0;
            let rows = self.planes[index].chunks_exact_mut(row_bytes + STRIDE_PAD);
            for (y, row) in rows.enumerate() {
                for (byte, value) in row[..row_bytes].iter_mut().enumerate() {
                    *value = if interleaved {
                        let pair = nc_common::NV12_CHROMA_BYTES;
                        sample(1 + byte % pair, byte / pair, y, source)
                    } else {
                        sample(index, byte, y, source)
                    };
                }
            }
        }
    }

    /// Overwrite every byte: [`POISON`] the first time (`call` 0), then
    /// different garbage after each call.
    fn poison(&mut self, call: usize) {
        // Odd multiplier and increment of a 64-bit LCG (Knuth's MMIX).
        const MULTIPLIER: u64 = 6_364_136_223_846_793_005;
        const INCREMENT: u64 = 1_442_695_040_888_963_407;
        let mut state = call as u64;
        for value in self.planes.iter_mut().flatten() {
            state = state.wrapping_mul(MULTIPLIER).wrapping_add(INCREMENT);
            *value = if call == 0 {
                POISON
            } else {
                (state >> 56) as u8
            };
        }
    }

    fn view(&self, index: usize) -> PlaneView<'_> {
        let row_bytes = self.row_bytes(index);
        let rows = if index == 0 {
            self.height
        } else {
            self.height.div_ceil(2)
        };
        PlaneView::new(&self.planes[index], row_bytes + STRIDE_PAD, row_bytes, rows).unwrap()
    }

    fn raw(&self) -> RawFrame<'_> {
        match self.layout {
            Layout::I420 => RawFrame::i420(self.view(0), self.view(1), self.view(2)),
            Layout::Nv12 => RawFrame::nv12(self.view(0), self.view(1)),
        }
    }
}

/// Where the caller's frames live for one run.
#[derive(Debug)]
enum Buffers {
    /// A buffer per input, never written again and never freed.
    Untouched(Vec<CallerFrame>),
    /// One buffer for every input (reallocated only for a new frame size),
    /// poisoned after each call; the count of calls so far.
    Poisoned(Option<CallerFrame>, usize),
}

impl Buffers {
    /// A buffer of `size` holding source picture `source`.
    fn filled(&mut self, layout: Layout, size: (usize, usize), source: usize) -> &CallerFrame {
        let frame = match self {
            Self::Untouched(kept) => {
                kept.push(CallerFrame::new(layout, size));
                kept.last_mut().expect("just pushed")
            }
            Self::Poisoned(shared, _) => {
                if shared.as_ref().is_none_or(|frame| frame.size() != size) {
                    *shared = Some(CallerFrame::new(layout, size));
                }
                shared.as_mut().expect("just set")
            }
        };
        frame.fill(source);
        frame
    }

    /// The call that read the last buffer has returned.
    fn returned(&mut self) {
        if let Self::Poisoned(Some(shared), calls) = self {
            shared.poison(*calls);
            *calls += 1;
        }
    }
}

/// A coded size the stream switches to mid-run: three quarters of `size`,
/// even (4:2:0).
fn switched_size((width, height): (usize, usize)) -> (usize, usize) {
    let scale = |side: usize| (side * 3 / 4).next_multiple_of(2);
    (scale(width), scale(height))
}

fn encoder<B: CodecBackend>(case: &Case) -> Encoder<B> {
    let (width, height) = case.structure.stream_size(case.size);
    let config = EncoderConfig {
        codec: case.codec,
        width,
        height,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: match case.codec {
            Codec::Av1 | Codec::Vp9 | Codec::Av2 => 140,
            Codec::Vvc => 34,
            _ => 30,
        },
        intra_period: if case.structure == Structure::Keys {
            SHORT_INTRA_PERIOD
        } else {
            LONG_INTRA_PERIOD
        },
        block_log2: match case.codec {
            Codec::Av2 => 3,
            Codec::Vvc => 5,
            _ => 4,
        },
        key_qp_offset: None,
        temporal_layers: case.structure.temporal_layers(),
        signal: StreamSignal {
            timing: if case.structure == Structure::Hold {
                TimingSignal::Variable
            } else {
                TimingSignal::default()
            },
            ..StreamSignal::default()
        },
        params: case.structure.params(case.params.clone()),
    };
    Encoder::<B>::new(config).unwrap_or_else(|e| panic!("{case:?}: {e}"))
}

/// The coded units of `case`, its frames read from untouched buffers or
/// from one poisoned after every call.
fn encode<B: CodecBackend>(case: &Case, poisoned: bool) -> Vec<EncodedFrame> {
    let mut encoder = encoder::<B>(case);
    let mut buffers = if poisoned {
        Buffers::Poisoned(None, 0)
    } else {
        Buffers::Untouched(Vec::new())
    };
    let mut size = case.structure.stream_size(case.size);
    if case.structure == Structure::LookAhead {
        assert!(encoder.wants_look_ahead(), "{case:?}");
        let next = buffers.filled(case.layout, size, SCHEDULE[1]);
        encoder.look_ahead(&next.raw()).unwrap();
        buffers.returned();
    }
    let mut coded = Vec::new();
    for (input, &source) in SCHEDULE.iter().enumerate() {
        match (case.structure, input) {
            (Structure::Keys, SWITCH_INPUT) => encoder.request_keyframe(),
            (Structure::Resize, SWITCH_INPUT) => {
                size = switched_size(size);
                encoder.set_resolution(size.0, size.1).unwrap();
            }
            (Structure::CodedResize, SWITCH_INPUT) => {
                let (width, height) = switched_size(size);
                encoder.set_coded_resolution(width, height).unwrap();
            }
            (Structure::CodedResize, RESTORE_INPUT) => {
                encoder.set_coded_resolution(size.0, size.1).unwrap();
            }
            _ => {}
        }
        let frame = buffers.filled(case.layout, size, source);
        let unit = if case.structure == Structure::Hold {
            encoder.encode_raw_at(&frame.raw(), input as i64 * FRAME_US)
        } else {
            encoder.encode_raw(&frame.raw())
        };
        buffers.returned();
        coded.push(unit.unwrap_or_else(|e| panic!("{case:?} input {input}: {e}")));
    }
    coded
}

/// Every case of `codec`: each structure at the default rung on an aligned
/// I420 and a padded NV12 frame, the flat one also with the layouts
/// swapped and, aligned I420, at every other rung.
fn cases(codec: Codec) -> Vec<Case> {
    let medium = |structure, layout, size| Case {
        codec,
        speed: "medium",
        params: ParamOverrides::default(),
        structure,
        layout,
        size,
    };
    let mut cases = Vec::new();
    for structure in Structure::ALL {
        if structure.offered_by(codec) {
            cases.push(medium(structure, Layout::I420, ALIGNED));
            cases.push(medium(structure, Layout::Nv12, UNALIGNED));
        }
    }
    cases.push(medium(Structure::Flat, Layout::Nv12, ALIGNED));
    cases.push(medium(Structure::Flat, Layout::I420, UNALIGNED));
    for speed in nc_encoder::speeds(codec) {
        if speed.name() != "medium" {
            cases.push(Case {
                speed: speed.name(),
                params: nc_encoder::preset_params(codec, 1, speed.name()).unwrap(),
                ..medium(Structure::Flat, Layout::I420, ALIGNED)
            });
        }
    }
    cases
}

fn check<B: CodecBackend>(codec: Codec) {
    let mut differing = Vec::new();
    for case in cases(codec) {
        let untouched = encode::<B>(&case, false);
        let poisoned = encode::<B>(&case, true);
        let label = format!(
            "{codec:?} {} {:?} {:?} {}x{}",
            case.speed, case.structure, case.layout, case.size.0, case.size.1
        );
        assert!(
            untouched.iter().any(|unit| !unit.data.is_empty()),
            "{label}: nothing coded"
        );
        if case.structure == Structure::Hold {
            let held = untouched.iter().filter(|unit| unit.metadata.held).count();
            assert!(held > 0, "{label}: no input was held");
        }
        if case.structure == Structure::Keys {
            let keys = untouched
                .iter()
                .filter(|unit| unit.metadata.frame_type == nc_encoder::FrameType::Key)
                .count();
            assert!(keys > 2, "{label}: {keys} keys");
        }
        // Units and their metadata (index, type, layer, time, quantizer,
        // references, spatial layers): `EncodedFrame` compares them all.
        if let Some(input) = (0..untouched.len()).find(|&i| untouched[i] != poisoned[i]) {
            differing.push(format!(
                "{label}: input {input} differs ({} against {} bytes)",
                untouched[input].data.len(),
                poisoned[input].data.len()
            ));
        }
    }
    assert!(
        differing.is_empty(),
        "streams depend on the caller's buffer after the call:\n{}",
        differing.join("\n")
    );
}

#[test]
fn h264_reads_the_input_during_the_call_only() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_reads_the_input_during_the_call_only() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_reads_the_input_during_the_call_only() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_reads_the_input_during_the_call_only() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_reads_the_input_during_the_call_only() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_reads_the_input_during_the_call_only() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}
