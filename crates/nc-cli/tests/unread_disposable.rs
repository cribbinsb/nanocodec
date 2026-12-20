//! A disposable picture searches no in-loop filter parameters
//! (`Encoder::apply_filter_effort`), so where the caller does not read the
//! reconstruction (`Encoder::set_reconstruction_read`) the encoder runs no
//! filter on it: the stream is the same whether or not the reconstruction
//! is read, every read and every referenced picture is the decoder's
//! output, and an unread disposable picture is left unfiltered. Checked for
//! each codec whose disposable pictures carry in-loop filters (HEVC, VVC,
//! VP9, AV2), through the shared engine.

use nc_av2::Av2Backend;
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{
    Codec, CodecBackend, Encoder, EncoderConfig, FrameRate, ParamOverrides, StreamSignal,
};
use nc_hevc::HevcBackend;
use nc_vp9::Vp9Backend;
use nc_vvc::VvcBackend;

const WIDTH: usize = 128;
const HEIGHT: usize = 64;
const FRAMES: usize = 12;

/// A decoder of one codec's packets, each into its picture.
type Decode = Box<dyn FnMut(&[u8]) -> Picture>;

/// A smooth ramp moving by three samples a frame, with a texture that
/// changes every frame: every picture codes a residual, and coarse steps
/// leave block edges the in-loop filters change.
fn ramp(frame: usize) -> Picture {
    let mut picture = Picture::new(WIDTH, HEIGHT, 0).unwrap();
    for plane in PlaneIndex::ALL {
        let mut view = picture.plane_mut(plane).view_mut();
        for row in 0..view.height() {
            for (col, sample) in view.row_mut(row).iter_mut().enumerate() {
                let texture = (col * 31 + row * 17 + frame * 7) % 23;
                *sample =
                    (32 + (col + 3 * frame) + row + texture + plane as usize * 40).min(255) as u8;
            }
        }
    }
    picture
}

fn same(a: &Picture, b: &Picture) -> bool {
    PlaneIndex::ALL.into_iter().all(|plane| {
        let (a, b) = (a.plane(plane).view(), b.plane(plane).view());
        (0..a.height()).all(|y| a.row(y) == b.row(y))
    })
}

/// Each frame's packet, temporal layer, reconstruction and decode, forced
/// L1T2 at `quantizer` and superblock size `block_log2`, with the
/// reconstruction `read` or not.
fn coded<B: CodecBackend>(
    codec: Codec,
    (quantizer, block_log2): (u32, u8),
    mut decode: Decode,
    read: bool,
) -> Vec<(Vec<u8>, u8, Picture, Picture)> {
    let mut params = ParamOverrides::default();
    params.set("layers.adaptive", 0.0);
    let config = EncoderConfig {
        codec,
        width: WIDTH,
        height: HEIGHT,
        frame_rate: FrameRate { num: 30, den: 1 },
        quantizer,
        intra_period: 300,
        temporal_layers: 2,
        block_log2,
        key_qp_offset: None,
        signal: StreamSignal::default(),
        params,
    };
    let mut encoder = Encoder::<B>::new(config).unwrap();
    encoder.set_reconstruction_read(read);
    (0..FRAMES)
        .map(|frame| {
            let encoded = encoder.encode(&ramp(frame));
            let decoded = decode(&encoded.data);
            (
                encoded.data,
                encoded.metadata.temporal_layer,
                encoder.reconstruction().clone(),
                decoded,
            )
        })
        .collect()
}

/// The check, for one codec: `decoder` makes a fresh decoder for each pass.
fn check<B: CodecBackend>(codec: Codec, settings: (u32, u8), decoder: fn() -> Decode) {
    let read = coded::<B>(codec, settings, decoder(), true);
    let unread = coded::<B>(codec, settings, decoder(), false);
    let mut left_unfiltered = 0;
    for (index, ((a, a_layer, a_recon, a_decoded), (b, b_layer, b_recon, b_decoded))) in
        read.iter().zip(&unread).enumerate()
    {
        assert_eq!(
            a, b,
            "{codec:?} frame {index}: the stream does not depend on the reader"
        );
        // L1T2 after the key: odd frames are the disposable upper layer.
        let layer = u8::from(index % 2 == 1);
        assert_eq!(
            (*a_layer, *b_layer),
            (layer, layer),
            "{codec:?} frame {index} layer"
        );
        assert!(
            same(a_recon, a_decoded),
            "{codec:?} frame {index}: read picture"
        );
        if layer == 0 {
            assert!(
                same(b_recon, b_decoded),
                "{codec:?} frame {index}: referenced picture"
            );
        } else {
            left_unfiltered += usize::from(!same(b_recon, b_decoded));
        }
    }
    assert!(
        left_unfiltered > 0,
        "{codec:?}: every unread disposable picture was filtered"
    );
}

#[test]
fn hevc_unread_disposable_pictures_run_no_filters() {
    check::<HevcBackend>(Codec::Hevc, (40, 6), || {
        let mut decoder = nc_hevc::Decoder::new();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    });
}

#[test]
fn vvc_unread_disposable_pictures_run_no_filters() {
    check::<VvcBackend>(Codec::Vvc, (45, 5), || {
        let mut decoder = nc_vvc::Decoder::new();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    });
}

#[test]
fn vp9_unread_disposable_pictures_run_no_filters() {
    check::<Vp9Backend>(Codec::Vp9, (230, 4), || {
        let mut decoder = nc_vp9::stream::Decoder::new();
        Box::new(move |packet| decoder.decode(packet).unwrap())
    });
}

#[test]
fn av2_unread_disposable_pictures_run_no_filters() {
    check::<Av2Backend>(Codec::Av2, (230, 3), || {
        let mut decoder = nc_av2::Decoder::default();
        Box::new(move |packet| decoder.decode_ref(packet).unwrap().clone())
    });
}
