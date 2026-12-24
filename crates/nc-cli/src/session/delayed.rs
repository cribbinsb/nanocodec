//! `nanocodec session` with a frame of delay (`structure.delay_frames`): an input may
//! give no unit to send, one or two, and a unit may show an earlier input than the one
//! before it. So the session differs in these replies:
//!
//! ```text
//! encode          code the next input frame; reply "units K", then K lines
//!                 "frame INDEX key|inter|held|dropped LAYER BYTES REFS", in the order
//!                 to send. INDEX names the unit (the picture it shows), REFS the
//!                 units it needs
//! finish          after the last input: what still waits, replied to as `encode`
//! receive N A [E] unit N, or its base layer and those above, reaches the receiver, or
//!                 not
//! show            once per input frame and once more after `finish`: the first
//!                 writes nothing, the next ones the picture of each input, one
//!                 interval after its capture
//! ```
//!
//! STATUS is `good` too for a unit whose picture waits for the one shown before it;
//! `mismatch` comes with the unit that lets the wrong picture be shown.

mod layers;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, Write};

use nc_common::decode::DecodeError;
use nc_common::outcome::{FrameOutcome, ReceivedFrames};
use nc_common::{DisplayLabels, Picture, ShownPicture};
use nc_encoder::{
    Codec, CodecBackend, EncodedFrame, Encoder, MAX_SPATIAL_LAYERS, OperatingPointSpec, SentUnit,
    SentUnits,
};

use super::{
    ReceiverMode, Screen, describe_as, feedback, format_spatial_reply, parse_feedback,
    parse_receive,
};
use crate::EncodeArgs;
use crate::decode::Decoder;
use crate::input::FrameReader;
use crate::md5;

/// The pictures now due of a decoder that puts them in order.
macro_rules! due {
    ($decoder:expr) => {{
        let mut shown = Vec::new();
        while let Some(picture) = $decoder.shown() {
            shown.push(copied(&picture));
            $decoder.next_shown();
        }
        shown
    }};
}

fn copied(shown: &ShownPicture<'_>) -> Picture {
    let mut picture =
        Picture::new(shown.width(), shown.height(), 0).expect("the size of a decoded picture");
    shown.copy_to(&mut picture);
    picture
}

/// Decode `unit`: the pictures now due, and how many still wait.
fn decode(decoder: &mut Decoder, unit: &[u8]) -> Result<(Vec<Picture>, usize), DecodeError> {
    Ok(match decoder {
        Decoder::H264(decoder) => {
            decoder.decode_shown(unit)?;
            (due!(decoder), decoder.waiting())
        }
        Decoder::Hevc(decoder) => {
            decoder.decode_shown(unit)?;
            (due!(decoder), decoder.waiting())
        }
        Decoder::Vvc(decoder) => {
            decoder.decode_shown(unit)?;
            (due!(decoder), decoder.waiting())
        }
        Decoder::Av1(decoder) => (decoder.decode_optional(unit)?.into_iter().collect(), 0),
        Decoder::Vp9(decoder) => (decoder.decode_optional(unit)?.into_iter().collect(), 0),
        Decoder::Av2(decoder) => {
            decoder.decode_unit(unit)?;
            let mut shown = Vec::new();
            while decoder.next_output() {
                shown.extend(decoder.shown().as_ref().map(copied));
            }
            // It does not say what it holds.
            (shown, usize::MAX)
        }
    })
}

/// The pictures still waiting, whose time has come though one before them is missing.
fn release(decoder: &mut Decoder) -> Result<Vec<Picture>, DecodeError> {
    Ok(match decoder {
        Decoder::H264(decoder) => {
            decoder.flush();
            decoder.next_shown();
            due!(decoder)
        }
        Decoder::Hevc(decoder) => {
            decoder.flush()?;
            decoder.next_shown();
            due!(decoder)
        }
        Decoder::Vvc(decoder) => {
            decoder.flush()?;
            decoder.next_shown();
            due!(decoder)
        }
        Decoder::Av1(_) | Decoder::Vp9(_) | Decoder::Av2(_) => Vec::new(),
    })
}

/// Reconstruction hashes, by input and spatial layer (0 without layers).
type Reconstructions = HashMap<(u64, u8), String>;

/// The receiving end: decodes each unit on arrival and shows each picture an
/// interval after its capture.
struct Player {
    decoder: Decoder,
    mode: ReceiverMode,
    /// The units decoded exactly, or of spatial layers each layer's number
    /// ([`SentUnit::layers`]).
    good: ReceivedFrames,
    labels: DisplayLabels,
    /// Decoded pictures not on screen yet, by input.
    ready: VecDeque<(i64, Picture)>,
    screen: Screen,
    /// Times `show` was asked for.
    shows: i64,
}

impl Player {
    /// The layers of unit `sent` that `arrived`, for a receiver of `op`.
    fn receive_layers(
        &mut self,
        codec: Codec,
        (sent, arrived): (&SentUnit, [bool; MAX_SPATIAL_LAYERS]),
        op: OperatingPointSpec,
        recon: &Reconstructions,
    ) -> Result<&'static str, String> {
        let playable = layers::playable(sent, op, arrived, &self.good, self.mode);
        let Some(top) = playable.layers.last() else {
            return Ok(playable.status);
        };
        let data = layers::with_layers(codec, sent, &playable.layers)?;
        let shown = match decode(&mut self.decoder, &data) {
            Ok((shown, _)) => shown,
            Err(DecodeError::MissingReference) => return Ok("missing-reference"),
            Err(_) => return Ok("error"),
        };
        self.labels.decoded(sent.shows.input.cast_signed());
        let exact = self.queue(shown, recon, top.spatial_id);
        self.labels.keep(0);
        if !exact {
            return Ok("mismatch");
        }
        for layer in &playable.layers {
            self.good.decoded(layer.picture_index);
        }
        Ok(playable.status)
    }

    /// Unit `sent` arrived; `recon`: each input's reconstruction hash.
    fn receive(&mut self, sent: &SentUnit, recon: &Reconstructions) -> &'static str {
        let name = sent.shows.index;
        let references: &[u64] = match self.mode {
            ReceiverMode::Transport => &sent.references,
            ReceiverMode::Bitstream => &[],
        };
        let decoder = &mut self.decoder;
        let (outcome, decoded) = self
            .good
            .receive(name, references, || decode(decoder, &sent.data));
        let (shown, waiting) = match (outcome, decoded) {
            (FrameOutcome::Frozen { reason, .. }, _) => return reason.name(),
            (FrameOutcome::Decoded, decoded) => decoded.expect("a decoded unit"),
        };
        self.labels.decoded(sent.shows.input.cast_signed());
        let exact = self.queue(shown, recon, 0);
        self.labels.keep(waiting);
        if exact {
            "good"
        } else {
            // Not a picture later units may predict from.
            self.good.forget(name);
            "mismatch"
        }
    }

    /// `pictures`, of spatial layer `layer`, are due next; whether they are the
    /// encoder's.
    fn queue(&mut self, pictures: Vec<Picture>, recon: &Reconstructions, layer: u8) -> bool {
        let mut exact = true;
        for picture in pictures {
            let Some(input) = self.labels.shown() else {
                return false;
            };
            // An input not coded has none: what stands in for it repeats another.
            let expected = recon.get(&(input.cast_unsigned(), layer));
            exact &= expected.is_none_or(|expected| *expected == md5::picture(&picture));
            self.ready.push_back((input, picture));
        }
        exact
    }

    /// The next interval: the picture due is that of the input before.
    fn show(&mut self) -> Result<(), String> {
        let due = self.shows - 1;
        self.shows += 1;
        if due < 0 {
            return Ok(());
        }
        if self.ready.back().is_none_or(|&(input, _)| input < due) {
            let late = release(&mut self.decoder).map_err(|e| e.to_string())?;
            self.queue(late, &HashMap::new(), 0);
        }
        while self.ready.front().is_some_and(|&(input, _)| input <= due)
            && let Some((_, picture)) = self.ready.pop_front()
        {
            self.screen.present(&picture)?;
        }
        self.screen.write()
    }
}

/// Keep the hash of what `frame`, just coded, reconstructs, by layer.
fn note_reconstructions<B: CodecBackend>(
    recon: &mut Reconstructions,
    encoder: &Encoder<B>,
    frame: &EncodedFrame,
) {
    let input = frame.metadata.input;
    for layer in &frame.layers {
        let layer = layer.spatial_id;
        let picture = encoder.layer_reconstruction(layer);
        let hash = md5::picture(picture.expect("a layer just coded"));
        recon.insert((input, layer), hash);
    }
    if frame.metadata.codes_picture() && frame.layers.is_empty() {
        recon.insert((input, 0), md5::picture(encoder.reconstruction()));
    }
}

/// Answer commands until stdin ends.
pub(super) fn serve<B: CodecBackend>(
    args: &EncodeArgs,
    mut encoder: Encoder<B>,
    operating_point: Option<OperatingPointSpec>,
    (decoder, mode, screen): (Decoder, ReceiverMode, Screen),
) -> Result<(), String> {
    let mut input = FrameReader::open(&args.input, args.input_format)?;
    input.look_ahead_second(&mut encoder)?;
    let mut player = Player {
        decoder,
        mode,
        good: ReceivedFrames::default(),
        labels: DisplayLabels::default(),
        ready: VecDeque::new(),
        screen,
        shows: 0,
    };
    let mut units = SentUnits::new(&encoder);
    let mut sent: HashMap<u64, SentUnit> = HashMap::new();
    let mut recon = Reconstructions::new();
    let mut reply = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let (command, value) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        match command {
            "encode" | "finish" => {
                let mut coded = Vec::new();
                let mut keep = |encoder: &Encoder<B>, frame: Option<EncodedFrame>| {
                    let Some(frame) = frame else { return false };
                    note_reconstructions(&mut recon, encoder, &frame);
                    coded.push(frame);
                    true
                };
                if command == "encode" {
                    let mut first = None;
                    if !input.encode_next_delayed(&mut encoder, None, &mut first)? {
                        return Err("session: input ended".into());
                    }
                    keep(&encoder, first);
                } else {
                    let last = encoder.finish_delayed();
                    keep(&encoder, last);
                }
                loop {
                    let due = encoder.encode_waiting();
                    if !keep(&encoder, due) {
                        break;
                    }
                }
                let mut lines = Vec::new();
                for frame in coded {
                    if frame.data.is_empty() {
                        lines.push(describe_as(&frame.metadata, 0, &[]));
                    }
                    for unit in units.push(frame) {
                        let line = describe_as(&unit.shows, unit.data.len(), &unit.references);
                        lines.push(match (encoder.spatial_config(), operating_point) {
                            (Some(config), Some(op)) => {
                                format_spatial_reply(&line, &unit.layers, config, op)
                            }
                            _ => line,
                        });
                        sent.insert(unit.shows.index, unit);
                    }
                }
                writeln!(reply, "units {}", lines.len()).map_err(|e| e.to_string())?;
                for line in lines {
                    writeln!(reply, "{line}").map_err(|e| e.to_string())?;
                }
            }
            "receive" => {
                let (index, arrived) = parse_receive(value, &line)?;
                let unit = sent
                    .remove(&index)
                    .ok_or_else(|| format!("session: frame {index} was not sent"))?;
                let status = if let Some(op) = operating_point {
                    player.receive_layers(args.codec, (&unit, arrived), op, &recon)?
                } else if arrived[0] {
                    player.receive(&unit, &recon)
                } else {
                    "lost"
                };
                writeln!(reply, "received {index} {status}").map_err(|e| e.to_string())?;
            }
            "show" => player.show()?,
            "ack" | "loss" => {
                // The receiver names units; the encoder knows pictures.
                let (unit, layer) = parse_feedback(value, &line)?;
                let layer = layer.map_or_else(String::new, |layer| format!(" {layer}"));
                for picture in units.coded_with(unit) {
                    let picture = format!("{picture}{layer}");
                    feedback(&mut encoder, command, &picture, &line)?;
                }
            }
            _ => feedback(&mut encoder, command, value, &line)?,
        }
        reply.flush().map_err(|e| e.to_string())?;
    }
    player.screen.flush()
}
