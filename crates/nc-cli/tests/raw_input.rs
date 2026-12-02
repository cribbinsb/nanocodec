//! The caller's frame is coded in place (`Encoder::encode_raw`, zero-copy
//! input, docs/handoff/zero-copy-input.md): every codec and rung codes the
//! same stream from an NV12 frame (chroma split per fetched area) at a size
//! no codec codes unpadded (edge superblocks padded per fetch) as from the
//! same picture handed over whole. A read outside the area fetched for a
//! superblock panics (NV12 chroma holds only that area), and any other
//! difference in the samples read changes the stream.

use nc_common::{Picture, PlaneIndex, PlaneView, RawFrame};
use nc_encoder::{Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, StreamSignal};

/// Not a multiple of 8 either way: every codec pads both edges.
const WIDTH: usize = 100;
const HEIGHT: usize = 58;
const FRAMES: usize = 4;
const QUANTIZER: u32 = 30;
/// Bytes past each row of the NV12 buffers (a caller's stride).
const STRIDE_PAD: usize = 6;

/// Frame `index`: a texture moving 2 samples a frame, chroma included.
fn frame(index: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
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

fn check<B: CodecBackend>(codec: Codec) {
    for speed in nc_encoder::speeds(codec) {
        let new = || {
            Encoder::<B>::new(EncoderConfig {
                codec,
                width: WIDTH,
                height: HEIGHT,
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
            let picture = frame(index);
            let (luma, y_stride, chroma, uv_stride) = nv12(&picture);
            let frame = RawFrame::nv12(
                PlaneView::new(&luma, y_stride, WIDTH, HEIGHT).unwrap(),
                PlaneView::new(&chroma, uv_stride, WIDTH, HEIGHT.div_ceil(2)).unwrap(),
            );
            let expected = whole.encode(&picture);
            let got = raw.encode_raw(&frame).unwrap();
            assert_eq!(
                got.data,
                expected.data,
                "{codec:?} {} frame {index}",
                speed.name()
            );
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
