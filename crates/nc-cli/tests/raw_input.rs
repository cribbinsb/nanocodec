//! The caller's frame is coded in place (`Encoder::encode_raw`, zero-copy
//! input, docs/handoff/zero-copy-input.md): every codec and rung codes the
//! same stream from a caller's frame with padded strides, at sizes the
//! codecs and the analysis pad (the edge blocks built per frame, the rest
//! read in place), as from the same picture handed over whole. The frame
//! is NV12 (chroma split a band at a time) or I420 (chroma planes in
//! place, with edge blocks of their own). A read of a block that is not
//! one piece of the source panics (a block across the input's edge from
//! before the edge blocks, an edge block or NV12 chroma rows not fetched),
//! and any other difference in the samples read changes the stream.
//!
//! A frame coded smaller than the stream (a source scaler) and the lower
//! spatial layers are resampled from the caller's frame where it lies, NV12
//! chroma a band at a time: `resampled_nv12_codes_as_the_picture` requires
//! the stream of the same picture handed over whole, for each resampling
//! method.
//!
//! NV12 chroma is split once per band where every reader of it runs down
//! the frame with coding: `nv12_chroma_is_split_once_per_band` counts the
//! conversions (`Encoder::source_copies`).

use nc_common::{Picture, PlaneIndex, PlaneView, RawFrame};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal,
};

/// Not a multiple of 8 either way: every codec pads both edges.
const WIDTH: usize = 100;
const HEIGHT: usize = 58;
const FRAMES: usize = 4;
const QUANTIZER: u32 = 30;
/// Bytes past each row of the NV12 buffers (a caller's stride).
const STRIDE_PAD: usize = 6;

/// Frame `index` of `(width, height)`: a texture moving 2 samples a frame,
/// chroma included.
fn frame_of((width, height): (usize, usize), index: usize) -> Picture {
    let mut picture = Picture::new(width, height, 0).unwrap();
    for (k, plane) in PlaneIndex::ALL.into_iter().enumerate() {
        let mut view = picture.plane_mut(plane).view_mut();
        for y in 0..view.height() {
            for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                let u = x + 2 * index;
                *sample = ((u * 13 + y * 7 + (u * y) % 29 + k * 40) % 220 + 16) as u8;
            }
        }
    }
    picture
}

/// `picture` as NV12 buffers with [`STRIDE_PAD`] bytes past each row:
/// (luma, its stride, interleaved chroma, its stride).
fn nv12(picture: &Picture) -> (Vec<u8>, usize, Vec<u8>, usize) {
    let (y, u, v) = (
        picture.plane(PlaneIndex::Y).view(),
        picture.plane(PlaneIndex::U).view(),
        picture.plane(PlaneIndex::V).view(),
    );
    let (y_stride, uv_stride) = (y.width() + STRIDE_PAD, 2 * u.width() + STRIDE_PAD);
    let mut luma = vec![0xEE; y_stride * y.height()];
    let mut chroma = vec![0xEE; uv_stride * u.height()];
    for row in 0..y.height() {
        luma[row * y_stride..][..y.width()].copy_from_slice(y.row(row));
    }
    for row in 0..u.height() {
        for (x, (&cb, &cr)) in u.row(row).iter().zip(v.row(row)).enumerate() {
            chroma[row * uv_stride + 2 * x] = cb;
            chroma[row * uv_stride + 2 * x + 1] = cr;
        }
    }
    (luma, y_stride, chroma, uv_stride)
}

/// The stream size of the resampled cases: three 64-row bands of luma, the
/// last partial, and a half, three-quarter and two-thirds size AV1 codes.
const RESAMPLED_SIZE: (usize, usize) = (192, 144);

/// How a resampled case codes its frames smaller than the stream.
#[derive(Debug, Clone, Copy)]
enum Resampled {
    /// A single layer coded at this size (`Encoder::set_coded_resolution`).
    Coded(usize, usize),
    /// Two spatial layers, the base at this scale (`spatial.base_scale`).
    BaseLayer(f32),
}

/// An AV1 encoder of [`RESAMPLED_SIZE`] frames coded as `case` says.
fn resampling_encoder(case: Resampled) -> Encoder<nc_av1::Av1Backend> {
    let mut params = ParamOverrides::default();
    if let Resampled::BaseLayer(scale) = case {
        params.set("spatial.layers", 2.0);
        params.set("spatial.base_scale", scale);
    }
    let mut encoder = Encoder::new(EncoderConfig {
        codec: Codec::Av1,
        width: RESAMPLED_SIZE.0,
        height: RESAMPLED_SIZE.1,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer: QUANTIZER,
        intra_period: 1000,
        block_log2: 4,
        key_qp_offset: None,
        temporal_layers: 1,
        signal: StreamSignal::default(),
        params,
    })
    .unwrap();
    if let Resampled::Coded(width, height) = case {
        encoder.set_coded_resolution(width, height).unwrap();
    }
    encoder
}

/// A stream-size NV12 frame resampled where it lies codes the stream of the
/// same picture handed over whole: by the 2x2 mean (half size), by scalar
/// Lanczos-3 (three quarters), and into a spatial base layer at half and at
/// two thirds of the size (the top layer codes the frame in place).
#[test]
fn resampled_nv12_codes_as_the_picture() {
    let (width, height) = RESAMPLED_SIZE;
    let cases = [
        Resampled::Coded(width / 2, height / 2),
        Resampled::Coded(width * 3 / 4, height * 3 / 4),
        Resampled::BaseLayer(0.5),
        Resampled::BaseLayer(2.0 / 3.0),
    ];
    for case in cases {
        let (mut whole, mut raw) = (resampling_encoder(case), resampling_encoder(case));
        for index in 0..FRAMES {
            let picture = frame_of(RESAMPLED_SIZE, index);
            let (luma, y_stride, chroma, uv_stride) = nv12(&picture);
            let frame = RawFrame::nv12(
                PlaneView::new(&luma, y_stride, width, height).unwrap(),
                PlaneView::new(&chroma, uv_stride, width, height.div_ceil(2)).unwrap(),
            );
            let expected = whole.encode(&picture);
            let got = raw.encode_raw(&frame).unwrap();
            assert_eq!(got.data, expected.data, "{case:?} frame {index}");
        }
    }
}

/// The layout of the caller's frame.
#[derive(Debug, Clone, Copy)]
enum Layout {
    Nv12,
    I420,
}

/// The cases: (layout, width, height).
const CASES: [(Layout, usize, usize); 3] = [
    // Not a multiple of 8 either way: every codec pads both edges.
    (Layout::Nv12, WIDTH, HEIGHT),
    (Layout::I420, WIDTH, HEIGHT),
    // Whole blocks wide, more than one block row high: only the height is
    // padded, and blocks above the partial block row are read in place.
    (Layout::I420, 128, 90),
];

/// `rows` of `width` samples in a buffer with [`STRIDE_PAD`] bytes past
/// each row, and its stride.
fn padded_rows<'a>(rows: impl Iterator<Item = &'a [u8]>, width: usize) -> (Vec<u8>, usize) {
    let stride = width + STRIDE_PAD;
    let mut buffer = Vec::new();
    for row in rows {
        buffer.extend_from_slice(&row[..width]);
        buffer.resize(buffer.len() + STRIDE_PAD, 0xEE);
    }
    (buffer, stride)
}

/// `picture` as a caller's buffers in `layout`, each with its stride.
fn caller_buffers(picture: &Picture, layout: Layout) -> Vec<(Vec<u8>, usize)> {
    match layout {
        Layout::I420 => PlaneIndex::ALL
            .map(|index| {
                let view = picture.plane(index).view();
                padded_rows(view.rows(), view.width())
            })
            .into(),
        Layout::Nv12 => {
            let (luma, y_stride, chroma, uv_stride) = nv12(picture);
            vec![(luma, y_stride), (chroma, uv_stride)]
        }
    }
}

/// The caller's frame of `size` over `buffers` ([`caller_buffers`]).
fn raw_frame(
    buffers: &[(Vec<u8>, usize)],
    layout: Layout,
    (width, height): (usize, usize),
) -> RawFrame<'_> {
    let chroma = (width.div_ceil(2), height.div_ceil(2));
    let view = |index: usize, (w, h): (usize, usize)| {
        let (data, stride) = &buffers[index];
        PlaneView::new(data, *stride, w, h).unwrap()
    };
    let luma = view(0, (width, height));
    match layout {
        Layout::I420 => RawFrame::i420(luma, view(1, chroma), view(2, chroma)),
        Layout::Nv12 => RawFrame::nv12(luma, view(1, (width, chroma.1))),
    }
}

fn check<B: CodecBackend>(codec: Codec) {
    for (layout, width, height) in CASES {
        for speed in nc_encoder::speeds(codec) {
            let new = || {
                Encoder::<B>::new(EncoderConfig {
                    codec,
                    width,
                    height,
                    frame_rate: FrameRate { num: 30, den: 1 },
                    quantizer: QUANTIZER,
                    intra_period: 1000,
                    block_log2: match codec {
                        Codec::Av2 => 3,
                        Codec::Vvc => 5,
                        _ => 4,
                    },
                    key_qp_offset: None,
                    temporal_layers: 1,
                    signal: StreamSignal::default(),
                    params: nc_encoder::preset_params(codec, 1, speed.name()).unwrap(),
                })
                .unwrap()
            };
            let (mut whole, mut raw) = (new(), new());
            for index in 0..FRAMES {
                let picture = frame_of((width, height), index);
                let buffers = caller_buffers(&picture, layout);
                let frame = raw_frame(&buffers, layout, (width, height));
                let expected = whole.encode(&picture);
                let got = raw.encode_raw(&frame).unwrap();
                assert_eq!(
                    got.data,
                    expected.data,
                    "{codec:?} {} {layout:?} {width}x{height} frame {index}",
                    speed.name()
                );
            }
        }
    }
}

#[test]
fn h264_codes_a_raw_frame_in_place() {
    check::<nc_h264::H264Backend>(Codec::H264);
}

#[test]
fn hevc_codes_a_raw_frame_in_place() {
    check::<nc_hevc::HevcBackend>(Codec::Hevc);
}

#[test]
fn vvc_codes_a_raw_frame_in_place() {
    check::<nc_vvc::VvcBackend>(Codec::Vvc);
}

#[test]
fn av1_codes_a_raw_frame_in_place() {
    check::<nc_av1::Av1Backend>(Codec::Av1);
}

#[test]
fn vp9_codes_a_raw_frame_in_place() {
    check::<nc_vp9::Vp9Backend>(Codec::Vp9);
}

#[test]
fn av2_codes_a_raw_frame_in_place() {
    check::<nc_av2::Av2Backend>(Codec::Av2);
}

/// NV12 chroma conversions per chroma sample per frame, for each rung of
/// `codec` at a size no codec pads (so no edge block is split): H.264, whose
/// only chroma reader is coding, splits each sample once. The others' frame
/// passes that read chroma behind coding (HEVC and VVC SAO a row behind,
/// AV1 and AV2 frame-end filter searches and the chroma offset) split their
/// rows again with one band buffer (docs/handoff/zero-copy-input.md,
/// "pass order"): HEVC's figures are printed; AV1's and AV2's are held to
/// what the CDEF searches' band-by-band scoring left (each band's U and V
/// split once for every candidate strength).
fn nv12_conversions<B: CodecBackend>(codec: Codec) -> Vec<(String, f64)> {
    let (width, height) = (320, 192);
    let frames = 3;
    nc_encoder::speeds(codec)
        .into_iter()
        .map(|speed| {
            let mut encoder = Encoder::<B>::new(EncoderConfig {
                codec,
                width,
                height,
                frame_rate: FrameRate { num: 30, den: 1 },
                quantizer: QUANTIZER,
                intra_period: 1000,
                block_log2: 4,
                key_qp_offset: None,
                temporal_layers: 1,
                signal: StreamSignal::default(),
                params: nc_encoder::preset_params(codec, 1, speed.name()).unwrap(),
            })
            .unwrap();
            for index in 0..frames {
                let picture = frame_of((width, height), index);
                let buffers = caller_buffers(&picture, Layout::Nv12);
                let frame = raw_frame(&buffers, Layout::Nv12, (width, height));
                encoder.encode_raw(&frame).unwrap();
            }
            let copies = encoder.source_copies();
            assert_eq!(
                copies.padded,
                0,
                "{codec:?} {}: nothing padded",
                speed.name()
            );
            let chroma_samples = 2 * (width / 2) * (height / 2) * frames;
            (
                speed.name().to_owned(),
                copies.split as f64 / chroma_samples as f64,
            )
        })
        .collect()
}

#[test]
fn nv12_chroma_is_split_once_per_band() {
    // The most per chroma sample at any rung (320x192, three frames), with
    // the CDEF searches scoring every candidate of a band from one split:
    // AV2 fast was 9.68 when each candidate's pass split the plane again.
    const AV1_MOST: f64 = 2.35;
    const AV2_MOST: f64 = 2.68;
    for (rung, conversions) in nv12_conversions::<nc_h264::H264Backend>(Codec::H264) {
        assert!(
            conversions <= 1.0,
            "H264 {rung}: {conversions:.3} conversions per chroma sample"
        );
    }
    for (rung, conversions) in nv12_conversions::<nc_hevc::HevcBackend>(Codec::Hevc) {
        println!("Hevc {rung}: {conversions:.3} conversions per chroma sample");
    }
    let bounded = [
        (
            Codec::Av1,
            nv12_conversions::<nc_av1::Av1Backend>(Codec::Av1),
            AV1_MOST,
        ),
        (
            Codec::Av2,
            nv12_conversions::<nc_av2::Av2Backend>(Codec::Av2),
            AV2_MOST,
        ),
    ];
    for (codec, rungs, most) in bounded {
        for (rung, conversions) in rungs {
            println!("{codec:?} {rung}: {conversions:.3} conversions per chroma sample");
            assert!(
                conversions <= most,
                "{codec:?} {rung}: {conversions:.3} conversions per chroma sample (at most {most})"
            );
        }
    }
}
