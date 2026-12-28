//! Encoders and decoders can move to another thread between calls: a few
//! threads can serve many streams, none tied to the thread that made it.

fn moves<T: Send>() {}

/// One line for each codec: its encoder and its own decoder.
macro_rules! codec_moves {
    ($($feature:literal: $module:ident, $backend:ident, $test:ident;)*) => {$(
        #[cfg(feature = $feature)]
        #[test]
        fn $test() {
            moves::<nanocodec::Encoder<nanocodec::$module::$backend>>();
            moves::<nanocodec::$module::Decoder>();
        }
    )*};
}

codec_moves! {
    "h264": h264, H264Backend, h264_moves;
    "hevc": hevc, HevcBackend, hevc_moves;
    "vvc": vvc, VvcBackend, vvc_moves;
    "av1": av1, Av1Backend, av1_moves;
    "vp9": vp9, Vp9Backend, vp9_moves;
    "av2": av2, Av2Backend, av2_moves;
}

#[test]
fn the_common_decoder_moves() {
    moves::<nanocodec::Decoder>();
}

/// Three streams, their pictures coded by whichever of two threads takes them
/// next, come out as they do on one thread.
#[cfg(feature = "hevc")]
#[test]
fn streams_shared_by_threads_code_as_on_one() {
    use nanocodec::hevc::HevcBackend;
    use nanocodec::{
        Codec, Encoder, EncoderConfig, FrameRate, ParamOverrides, Picture, PlaneIndex,
        RateControlConfig, StreamSignal,
    };

    const STREAMS: usize = 3;
    const PICTURES: usize = 6;

    fn encoder(stream: usize) -> Encoder<HevcBackend> {
        let mut encoder = Encoder::new(EncoderConfig {
            codec: Codec::Hevc,
            width: 64,
            height: 64,
            frame_rate: FrameRate { num: 5, den: 1 },
            quantizer: 30 + stream as u32,
            intra_period: 4,
            block_log2: 4,
            key_qp_offset: None,
            temporal_layers: 1,
            signal: StreamSignal::default(),
            params: ParamOverrides::default(),
        })
        .unwrap();
        encoder
            .set_rate_control(RateControlConfig::new(60_000))
            .unwrap();
        encoder
    }
    fn source(stream: usize, index: usize) -> Picture {
        let mut picture = Picture::new(64, 64, 0).unwrap();
        for plane in PlaneIndex::ALL {
            let mut view = picture.plane_mut(plane).view_mut();
            for y in 0..view.height() {
                for (x, sample) in view.row_mut(y).iter_mut().enumerate() {
                    *sample = (x * 3 + y * (2 + stream) + index * 5) as u8;
                }
            }
        }
        picture
    }

    let alone: Vec<Vec<u8>> = (0..STREAMS)
        .map(|stream| {
            let mut encoder = encoder(stream);
            (0..PICTURES)
                .flat_map(|index| encoder.encode(&source(stream, index)).data)
                .collect()
        })
        .collect();

    let mut shared: Vec<_> = (0..STREAMS).map(|s| (s, encoder(s), Vec::new())).collect();
    for index in 0..PICTURES {
        // The streams change threads from picture to picture.
        shared.rotate_left(1);
        let (one, two) = shared.split_at_mut(index % STREAMS);
        std::thread::scope(|scope| {
            for part in [one, two] {
                scope.spawn(move || {
                    for (stream, encoder, bytes) in part {
                        bytes.extend_from_slice(&encoder.encode(&source(*stream, index)).data);
                    }
                });
            }
        });
    }
    for (stream, _, bytes) in shared {
        assert_eq!(bytes, alone[stream], "stream {stream}");
    }
}
