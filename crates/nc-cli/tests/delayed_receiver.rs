//! A player of streams with a frame of delay (`structure.delay_frames`): it is
//! sent the units of `SentUnits` as the encoder returns them, decodes each at
//! once and shows every picture one interval after its capture. Whatever the
//! patterns, repeats, keys and drops (`delayed_switching.rs` draws them), the
//! picture due is there, bit-exact, and named by its label.
use nc_common::{DisplayLabels, Picture};
use nc_encoder::{Codec, CodecBackend, EncodedFrame, Encoder, SentUnits};

/// Each codec's decoder, used as a player uses it.
enum Player {
    H264(Box<nc_h264::Decoder>),
    Hevc(Box<nc_hevc::Decoder>),
    Vvc(Box<nc_vvc::Decoder>),
    Av1(Box<nc_av1::Decoder>),
    Vp9(Box<nc_vp9::Decoder>),
    Av2(Box<nc_av2::Decoder>),
}

fn copied(shown: nc_common::ShownPicture<'_>) -> Vec<u8> {
    let mut picture = Picture::new(shown.width(), shown.height(), 0).unwrap();
    shown.copy_to(&mut picture);
    super::delayed_repeats::picture_bytes(&picture)
}

/// The pictures now due of a decoder that puts them in order.
macro_rules! due {
    ($decoder:expr) => {{
        let mut shown = Vec::new();
        while let Some(picture) = $decoder.shown() {
            shown.push(copied(picture));
            $decoder.next_shown();
        }
        shown
    }};
}

impl Player {
    fn new(codec: Codec) -> Self {
        match codec {
            Codec::H264 => Self::H264(Box::default()),
            Codec::Hevc => Self::Hevc(Box::default()),
            Codec::Vvc => Self::Vvc(Box::default()),
            Codec::Av1 => Self::Av1(Box::default()),
            Codec::Vp9 => Self::Vp9(Box::default()),
            Codec::Av2 => Self::Av2(Box::default()),
        }
    }

    /// Decode one unit: the pictures now due, and how many still wait.
    fn decode(&mut self, unit: &[u8]) -> (Vec<Vec<u8>>, usize) {
        let bytes = |picture: Option<Picture>| {
            let picture = picture.map(|p| super::delayed_repeats::picture_bytes(&p));
            picture.into_iter().collect()
        };
        match self {
            Self::H264(decoder) => {
                decoder.decode_shown(unit).unwrap();
                (due!(decoder), decoder.waiting())
            }
            Self::Hevc(decoder) => {
                decoder.decode_shown(unit).unwrap();
                (due!(decoder), decoder.waiting())
            }
            Self::Vvc(decoder) => {
                decoder.decode_shown(unit).unwrap();
                (due!(decoder), decoder.waiting())
            }
            Self::Av1(decoder) => (bytes(decoder.decode_optional(unit).unwrap()), 0),
            Self::Vp9(decoder) => (bytes(decoder.decode_optional(unit).unwrap()), 0),
            Self::Av2(decoder) => {
                decoder.decode_unit(unit).unwrap();
                let mut shown = Vec::new();
                while decoder.next_output() {
                    shown.push(copied(decoder.shown().unwrap()));
                }
                (shown, usize::MAX)
            }
        }
    }

    /// The pictures still waiting are due.
    fn release(&mut self) -> Vec<Vec<u8>> {
        match self {
            Self::H264(decoder) => {
                decoder.flush();
                decoder.next_shown();
                due!(decoder)
            }
            Self::Hevc(decoder) => {
                decoder.flush().unwrap();
                decoder.next_shown();
                due!(decoder)
            }
            Self::Vvc(decoder) => {
                decoder.flush().unwrap();
                decoder.next_shown();
                due!(decoder)
            }
            Self::Av1(_) | Self::Vp9(_) | Self::Av2(_) => Vec::new(),
        }
    }
}

/// Play `coded`, the frames of `encoder` with their reconstructions and the
/// inputs they arrived at, in coding order. `gaps`: pictures were dropped, so one
/// after a missing one may need the player's clock to be released.
pub(crate) fn check_in_time<B: CodecBackend>(
    encoder: &Encoder<B>,
    coded: &[(EncodedFrame, Vec<u8>)],
    arrivals: &[usize],
    gaps: bool,
    case: &str,
) {
    let codec = encoder.config().codec;
    // What each input's place shows: its own picture, else the one before it,
    // but in AV2, whose stand-in for a dropped picture shows the one after it.
    let mut expected: Vec<Option<&[u8]>> = vec![None; coded.len()];
    for (at, (frame, recon)) in coded.iter().enumerate() {
        let metadata = &frame.metadata;
        let repeats_anchor = metadata.stands_in && B::STAND_IN_REPEATS_ANCHOR;
        expected[metadata.input as usize] = if repeats_anchor {
            Some(&coded[at - 1].1)
        } else {
            metadata.codes_picture().then_some(recon)
        };
    }
    let mut units = SentUnits::new(encoder);
    let mut player = Player::new(codec);
    let mut labels = DisplayLabels::default();
    let mut ready: std::collections::VecDeque<(i64, Vec<u8>)> = std::collections::VecDeque::new();
    let mut screen = Vec::new();
    let mut next = 0;
    let mut wanted: &[u8] = &[];
    for now in 1..=coded.len() {
        while arrivals.get(next).is_some_and(|&arrived| arrived <= now) {
            for unit in units.push(coded[next].0.clone()) {
                labels.decoded(unit.shows.input as i64);
                let (shown, waiting) = player.decode(&unit.data);
                for picture in shown {
                    ready.push_back((labels.shown().unwrap(), picture));
                }
                labels.keep(waiting);
            }
            next += 1;
        }
        let due = now as i64 - 1;
        let own = expected[now - 1];
        if own.is_some() && ready.back().is_none_or(|&(label, _)| label < due) {
            assert!(gaps, "{case}: input {due} waits");
            for picture in player.release() {
                ready.push_back((labels.shown().unwrap(), picture));
            }
        }
        while ready.front().is_some_and(|&(label, _)| label <= due) {
            let (label, picture) = ready.pop_front().unwrap();
            assert_eq!(label, due, "{case}: shown late");
            screen = picture;
        }
        wanted = own.unwrap_or(wanted);
        assert!(screen == wanted, "{case}: input {due}");
    }
    assert!(ready.is_empty() && next == coded.len(), "{case}");
}
