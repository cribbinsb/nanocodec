//! Through the C ABI, the caller's frame is read during the call only: an
//! encoder codes the same packets from one buffer that is overwritten with
//! garbage as soon as each `nc_encoder_encode` / `nc_encoder_look_ahead`
//! returns (and refilled just before the next call) as from untouched
//! buffers, one per input, that all stay alive.
//!
//! This is the one interface where the encoder is handed raw pointers, so
//! the one place it could keep one: a frame read through a kept pointer
//! after its call would read the poison (or the next input) and change the
//! packets. It proves the encoder does not depend on the caller's memory
//! after the call; it does not prove that no copy is kept (a copy made
//! during the call codes the same packets): that is `nc-cli`'s
//! `retained_samples.rs` (the encoder's own account of what it keeps,
//! `Encoder::retained_samples`) and the heap census of
//! docs/handoff/zero-copy-input.md, "Proof". The safe-Rust half, with every
//! codec
//! and structure, is `nc-cli`'s `input_not_read_after_call.rs`.

use std::ffi::CString;

use super::*;

/// A size no codec codes unpadded, and one every codec codes as it is.
const UNALIGNED: (u32, u32) = (100, 58);
const ALIGNED: (u32, u32) = (128, 64);
/// Bytes past each row of the caller's planes.
const STRIDE_PAD: usize = 6;
/// The first poison: every byte of the buffer.
const POISON: u8 = 0xA5;
/// The source picture of each input: motion and repeats (a recurring
/// repeat is held, and comes back as a dropped packet).
const SCHEDULE: [usize; 10] = [0, 1, 1, 2, 2, 3, 3, 4, 5, 6];
/// The input before which the stream is reconfigured.
const SWITCH_INPUT: usize = 5;
/// Key interval of [`Structure::Keys`]: several periodic keys in the run.
const SHORT_INTRA_PERIOD: u32 = 4;

/// The stream structure a case codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Structure {
    /// The codec's default structure.
    Default,
    /// Three temporal layers.
    TemporalLayers,
    /// Periodic keys and `nc_encoder_request_keyframe`.
    Keys,
    /// `nc_encoder_set_resolution` mid-stream.
    Resize,
    /// Two spatial layers (AV1 and VP9).
    SpatialLayers,
    /// `nc_encoder_look_ahead` with the second input before the first.
    LookAhead,
}

impl Structure {
    const ALL: [Self; 6] = [
        Self::Default,
        Self::TemporalLayers,
        Self::Keys,
        Self::Resize,
        Self::SpatialLayers,
        Self::LookAhead,
    ];

    fn offered_by(self, codec: u32) -> bool {
        self != Self::SpatialLayers || matches!(codec, NC_CODEC_AV1 | NC_CODEC_VP9)
    }

    /// The parameter overrides the structure needs.
    fn params(self) -> &'static [(&'static str, f32)] {
        match self {
            Self::SpatialLayers => &[("spatial.layers", 2.0)],
            // The engine default, set here so no codec default turns the
            // fixed-QP look-ahead off.
            Self::LookAhead => &[("rate.fixed_qp_moving_key", 6.0)],
            // Every input coded, so the short run holds several periods.
            Self::Keys => &[("hold.enable", 0.0)],
            _ => &[],
        }
    }

    /// The stream size for a nominal `size`: spatial layers code a
    /// half-size base layer, which then has the nominal size.
    fn stream_size(self, (width, height): (u32, u32)) -> (u32, u32) {
        if self == Self::SpatialLayers {
            (2 * width, 2 * height)
        } else {
            (width, height)
        }
    }
}

/// Sample (`x`, `y`) of plane `plane` (0 luma, 1 Cb, 2 Cr) of source
/// picture `source`: a texture moving 2 samples a picture.
fn sample(plane: usize, x: usize, y: usize, source: usize) -> u8 {
    let u = x + 2 * source;
    ((u * 13 + y * 7 + (u * y) % 29 + plane * 40) % 220 + 16) as u8
}

/// A frame in the caller's memory, as C would hold it: planes with
/// [`STRIDE_PAD`] bytes past each row.
#[derive(Debug)]
struct CallerFrame {
    format: u32,
    width: usize,
    height: usize,
    planes: Vec<Vec<u8>>,
}

impl CallerFrame {
    fn new(format: u32, (width, height): (u32, u32)) -> Self {
        let mut frame = Self {
            format,
            width: width as usize,
            height: height as usize,
            planes: Vec::new(),
        };
        let chroma_rows = chroma_len(frame.height);
        let plane_count = if format == NC_FORMAT_NV12 { 2 } else { 3 };
        for index in 0..plane_count {
            let rows = if index == 0 {
                frame.height
            } else {
                chroma_rows
            };
            frame.planes.push(vec![0; frame.stride(index) * rows]);
        }
        frame
    }

    fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    /// Bytes of a row of plane `index` that hold samples.
    fn row_bytes(&self, index: usize) -> usize {
        match (self.format, index) {
            (_, 0) => self.width,
            (NC_FORMAT_NV12, _) => NV12_CHROMA_BYTES * chroma_len(self.width),
            _ => chroma_len(self.width),
        }
    }

    fn stride(&self, index: usize) -> usize {
        self.row_bytes(index) + STRIDE_PAD
    }

    /// The colour plane (0 luma, 1 Cb, 2 Cr) that byte `byte` of a row of
    /// buffer plane `index` belongs to, and its sample column.
    fn sample_at(&self, index: usize, byte: usize) -> (usize, usize) {
        match (self.format, index) {
            (_, 0) => (0, byte),
            (NC_FORMAT_NV12, _) => (1 + byte % NV12_CHROMA_BYTES, byte / NV12_CHROMA_BYTES),
            // YV12 stores Cr before Cb.
            (NC_FORMAT_YV12, _) => (3 - index, byte),
            _ => (index, byte),
        }
    }

    /// Write source picture `source` into the planes.
    fn fill(&mut self, source: usize) {
        for index in 0..self.planes.len() {
            let (row_bytes, stride) = (self.row_bytes(index), self.stride(index));
            for y in 0..self.planes[index].len() / stride {
                for byte in 0..row_bytes {
                    let (plane, x) = self.sample_at(index, byte);
                    self.planes[index][y * stride + byte] = sample(plane, x, y, source);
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

    /// The `nc_frame` naming these planes.
    fn frame(&self) -> NcFrame {
        let mut frame = NcFrame {
            format: self.format,
            planes: [std::ptr::null(); 3],
            strides: [0; 3],
            timestamp_us: 0,
            has_timestamp: 0,
        };
        for (index, plane) in self.planes.iter().enumerate() {
            frame.planes[index] = plane.as_ptr();
            frame.strides[index] = self.stride(index);
        }
        frame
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
    fn filled(&mut self, format: u32, size: (u32, u32), source: usize) -> &CallerFrame {
        let frame = match self {
            Self::Untouched(kept) => {
                kept.push(CallerFrame::new(format, size));
                kept.last_mut().expect("just pushed")
            }
            Self::Poisoned(shared, _) => {
                if shared.as_ref().is_none_or(|frame| frame.size() != size) {
                    *shared = Some(CallerFrame::new(format, size));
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

/// One packet, copied out of the encoder: its bytes and every field.
type Coded = (Vec<u8>, u64, i64, u8, u8, u8, u32);

/// An encoder for `structure` at `size`, created through the ABI.
fn create(codec: u32, structure: Structure, size: (u32, u32)) -> *mut NcEncoder {
    let mut config = std::mem::MaybeUninit::<NcEncoderConfig>::uninit();
    // SAFETY: `config` is writable memory for one config.
    let status = unsafe { nc_encoder_config_default(config.as_mut_ptr(), codec, size.0, size.1) };
    assert_eq!(status, NcStatus::Ok);
    // SAFETY: `nc_encoder_config_default` returned Ok, so it wrote the config.
    let mut config = unsafe { config.assume_init() };
    if structure == Structure::TemporalLayers {
        config.temporal_layers = 3;
    }
    if structure == Structure::Keys {
        config.intra_period = SHORT_INTRA_PERIOD;
    }
    let names: Vec<CString> = structure
        .params()
        .iter()
        .map(|(name, _)| CString::new(*name).unwrap())
        .collect();
    let params: Vec<NcParam> = names
        .iter()
        .zip(structure.params())
        .map(|(name, &(_, value))| NcParam {
            name: name.as_ptr(),
            value,
        })
        .collect();
    let mut encoder = std::ptr::null_mut();
    // SAFETY: a valid config, `params.len()` entries with NUL-terminated
    // names that outlive the call, and a valid out pointer.
    let status = unsafe {
        nc_encoder_create(
            &raw const config,
            params.as_ptr(),
            params.len(),
            &raw mut encoder,
        )
    };
    assert_eq!(status, NcStatus::Ok, "codec {codec} {structure:?}");
    encoder
}

/// The packets of one run, its frames read from untouched buffers or from
/// one poisoned after every call.
fn encode(
    codec: u32,
    structure: Structure,
    format: u32,
    size: (u32, u32),
    poisoned: bool,
) -> Vec<Coded> {
    let mut size = structure.stream_size(size);
    let encoder = create(codec, structure, size);
    let mut buffers = if poisoned {
        Buffers::Poisoned(None, 0)
    } else {
        Buffers::Untouched(Vec::new())
    };
    if structure == Structure::LookAhead {
        let mut wants = 0u8;
        // SAFETY: a valid encoder and out pointer.
        let status = unsafe { nc_encoder_wants_look_ahead(encoder, &raw mut wants) };
        assert_eq!((status, wants), (NcStatus::Ok, 1), "codec {codec}");
        let next = buffers.filled(format, size, SCHEDULE[1]).frame();
        // SAFETY: a valid encoder; the frame's planes cover `size` at
        // their strides and are live for the call.
        let status = unsafe { nc_encoder_look_ahead(encoder, &raw const next) };
        assert_eq!(status, NcStatus::Ok);
        buffers.returned();
    }
    let mut coded = Vec::new();
    for (input, &source) in SCHEDULE.iter().enumerate() {
        if input == SWITCH_INPUT && structure == Structure::Keys {
            // SAFETY: a valid encoder.
            let status = unsafe { nc_encoder_request_keyframe(encoder) };
            assert_eq!(status, NcStatus::Ok);
        }
        if input == SWITCH_INPUT && structure == Structure::Resize {
            size = (size.0 - 16, size.1 - 8);
            // SAFETY: a valid encoder.
            let status = unsafe { nc_encoder_set_resolution(encoder, size.0, size.1) };
            assert_eq!(status, NcStatus::Ok);
        }
        let frame = buffers.filled(format, size, source).frame();
        let mut packet = std::mem::MaybeUninit::<NcPacket>::uninit();
        // SAFETY: a valid encoder and packet; the frame's planes cover
        // `size` at their strides and are live for the call.
        let status = unsafe { nc_encoder_encode(encoder, &raw const frame, packet.as_mut_ptr()) };
        assert_eq!(
            status,
            NcStatus::Ok,
            "codec {codec} {structure:?} input {input}"
        );
        // The caller's memory is overwritten before the packet is read.
        buffers.returned();
        // SAFETY: `nc_encoder_encode` returned Ok, so it wrote the packet.
        let packet = unsafe { packet.assume_init() };
        // SAFETY: the packet's bytes are the encoder's until its next call.
        let data = unsafe { slice(packet.data, packet.size) }.unwrap().to_vec();
        coded.push((
            data,
            packet.index,
            packet.timestamp_us,
            packet.keyframe,
            packet.temporal_layer,
            packet.dropped,
            packet.quantizer,
        ));
    }
    // SAFETY: created by `create`, not used again.
    unsafe { nc_encoder_destroy(encoder) };
    coded
}

#[test]
fn packets_do_not_depend_on_the_callers_memory_after_the_call() {
    let mut differing = Vec::new();
    for codec in [NC_CODEC_H264, NC_CODEC_HEVC, NC_CODEC_AV1, NC_CODEC_VP9] {
        for structure in Structure::ALL {
            if !structure.offered_by(codec) {
                continue;
            }
            for (format, size) in [
                (NC_FORMAT_I420, ALIGNED),
                (NC_FORMAT_NV12, UNALIGNED),
                (NC_FORMAT_YV12, UNALIGNED),
            ] {
                let untouched = encode(codec, structure, format, size, false);
                let poisoned = encode(codec, structure, format, size, true);
                let label = format!("codec {codec} {structure:?} format {format} {size:?}");
                assert!(
                    untouched.iter().any(|packet| !packet.0.is_empty()),
                    "{label}: nothing coded"
                );
                if let Some(input) = (0..untouched.len()).find(|&i| untouched[i] != poisoned[i]) {
                    differing.push(format!(
                        "{label}: input {input} differs ({} against {} bytes)",
                        untouched[input].0.len(),
                        poisoned[input].0.len()
                    ));
                }
            }
        }
    }
    assert!(
        differing.is_empty(),
        "packets depend on the caller's memory after the call:\n{}",
        differing.join("\n")
    );
}
