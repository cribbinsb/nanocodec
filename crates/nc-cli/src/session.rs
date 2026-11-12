//! `nanocodec session`: the encoder and a receiver stepped frame by frame
//! over stdin/stdout, so a network model outside (`eval/nceval/losssim.py`)
//! can lose frames and return receiver feedback in a closed loop.
//!
//! The options are `encode`'s (no `--output`: nothing is written but the
//! receiver's pictures), plus `--display shown.yuv` (one stream-size picture
//! per input frame: what the viewer saw) and `--receiver transport|bitstream`.
//! Commands, one per line on stdin:
//!
//! ```text
//! ack N      the receiver's acknowledgement of frame N arrived (Encoder::acknowledge)
//! loss N     its report that frame N is missing arrived (Encoder::report_loss)
//! encode     code the next input frame; reply
//!            "frame INDEX key|inter|held|dropped LAYER BYTES REFS" (REFS: the
//!            referenced frames' indices, comma-separated, or "-")
//! receive N A  frame N reaches the receiver (A = 1) or is given up as
//!            lost (A = 0); reply "received N STATUS". Frames are received
//!            in coding order, each once; a transport that retransmits
//!            delivers a frame late, after the frames behind it waited.
//! show       write the picture on screen (once per input frame)
//! ```
//!
//! A frame is whole or lost (one lost packet loses it): no partial frames.
//! STATUS is `good` (decoded, bit-exact with the encoder's reconstruction),
//! `lost`, a freeze reason (`nc_common::outcome::FreezeReason`: not
//! decoded, the receiver keeps showing its last good picture):
//! `missing-reference` (a reference was lost; until a key frame or a frame
//! whose references it holds arrives), `missing-key` (no key frame
//! decoded yet), `corrupt` (the decoder rejected the data), or `mismatch`
//! (decoded, but not what the encoder reconstructed: a decoder that
//! predicted from a picture it did not hold).
//!
//! Receivers: `transport` (the default) decodes a frame only when it holds
//! every frame the transport's dependency signal lists
//! (`FrameMetadata::references`, as the AV1 RTP Dependency Descriptor
//! carries). `bitstream` hands every arrived frame to the decoder and
//! relies on the stream alone, as a browser receiver without that signal
//! must: H.264 `frame_num` gaps and alternating long-term indices, HEVC
//! reference picture sets (keys after the first are CRA pictures, so POC
//! keeps counting), AV1 frame ids (which a session turns on). VP9 and AV2
//! (AVM) have no such syntax: their decoders cannot tell a lost reference,
//! and their receivers need the transport signal
//! (`docs/handoff/loss-resilience.md`).

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;

use nc_common::outcome::{FrameOutcome, ReceivedFrames};
use nc_common::{Picture, PlaneIndex, yuv};
use nc_encoder::{Codec, CodecBackend, EncodedFrame, Encoder, FrameType};

use crate::decode::{Decoder, Shown};
use crate::display::Display;
use crate::input::FrameReader;
use crate::stdio;
use crate::{EncodeArgs, encoder_config};

/// Sample value of the picture shown before anything was decoded.
const BLANK_SAMPLE: u8 = 128;

/// How the receiver decides a frame can be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReceiverMode {
    Transport,
    Bitstream,
}

/// Run a session over stdin/stdout. `raw` holds the session options.
pub(crate) fn run(args: &EncodeArgs, raw: &[String]) -> Result<(), String> {
    let get = |flag: &str| {
        let i = raw.iter().position(|a| a == flag)?;
        raw.get(i + 1).cloned()
    };
    let display = PathBuf::from(get("--display").ok_or("session: missing --display")?);
    let mode = match get("--receiver").as_deref() {
        None | Some("transport") => ReceiverMode::Transport,
        Some("bitstream") => ReceiverMode::Bitstream,
        Some(other) => return Err(format!("bad --receiver {other} (transport, bitstream)")),
    };
    if !args.resizes.is_empty() || !args.rate_changes.is_empty() || args.timestamps.is_some() {
        return Err("session: --resize, --rate-change and --timestamps are not supported".into());
    }
    // Commands arrive on stdin and replies leave on stdout.
    if [&args.input, &display]
        .into_iter()
        .any(|path| stdio::is_stdio(path))
    {
        return Err(
            "session: --input and --display cannot be '-' (stdin/stdout carry the session)".into(),
        );
    }
    let out = stdio::create(&display)?;
    let receiver = Receiver::new(args.codec, mode, (args.width, args.height), out);
    match args.codec {
        Codec::Av1 => serve::<nc_av1::Av1Backend>(args, receiver),
        Codec::Vp9 => serve::<nc_vp9::Vp9Backend>(args, receiver),
        Codec::Av2 => serve::<nc_av2::Av2Backend>(args, receiver),
        Codec::H264 => serve::<nc_h264::H264Backend>(args, receiver),
        Codec::Hevc => serve::<nc_hevc::HevcBackend>(args, receiver),
        Codec::Vvc => serve::<nc_vvc::VvcBackend>(args, receiver),
    }
}

/// A frame coded and not yet received.
struct Sent {
    frame: EncodedFrame,
    /// MD5 of the encoder's reconstruction.
    recon_md5: String,
}

/// Answer commands until stdin ends.
fn serve<B: CodecBackend>(args: &EncodeArgs, mut receiver: Receiver) -> Result<(), String> {
    let mut config = encoder_config(args);
    if args.codec == Codec::Av1 {
        // A session returns loss feedback, so AV1 codes frame ids (unless
        // `--param av1.frame_ids=0`) and a bitstream receiver can tell a lost
        // reference without a long-term reference too.
        config.params = config
            .params
            .layered_over(&[(nc_av1::FRAME_IDS_PARAM, 1.0)]);
    }
    let mut encoder = Encoder::<B>::new(config).map_err(|e| e.to_string())?;
    if let Some(rate_control) = args.rate_control {
        encoder
            .set_rate_control(rate_control)
            .map_err(|error| error.to_string())?;
    }
    let mut input = FrameReader::new(
        stdio::open(&args.input)?,
        args.input_format,
        args.width,
        args.height,
    );
    input.look_ahead_second(&mut encoder)?;
    let stdout = std::io::stdout();
    let mut reply = stdout.lock();
    // Coded frames by index until received; held and dropped frames send
    // nothing.
    let mut sent: HashMap<u64, Sent> = HashMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let (command, value) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let number = || {
            value
                .trim()
                .parse::<u64>()
                .map_err(|_| format!("session: bad command '{line}'"))
        };
        match command {
            "ack" => encoder.acknowledge(number()?),
            "loss" => encoder.report_loss(number()?),
            "encode" => {
                let frame = input
                    .encode_next(&mut encoder, None)?
                    .ok_or("session: input ended")?;
                let coded = !frame.metadata.dropped && !frame.metadata.held;
                let recon_md5 = coded.then(|| Shown::whole(encoder.reconstruction().clone()).md5());
                writeln!(reply, "{}", describe(&frame)).map_err(|e| e.to_string())?;
                if let Some(recon_md5) = recon_md5 {
                    sent.insert(frame.metadata.index, Sent { frame, recon_md5 });
                }
            }
            "receive" => {
                let (index, arrived) = value
                    .split_once(' ')
                    .and_then(|(i, a)| Some((i.parse::<u64>().ok()?, a == "1")))
                    .ok_or_else(|| format!("session: bad command '{line}'"))?;
                let frame = sent
                    .remove(&index)
                    .ok_or_else(|| format!("session: frame {index} was not sent"))?;
                let status = if arrived {
                    receiver.decode(&frame.frame, &frame.recon_md5)?
                } else {
                    "lost"
                };
                writeln!(reply, "received {index} {status}").map_err(|e| e.to_string())?;
            }
            "show" => receiver.show()?,
            _ => return Err(format!("session: unknown command '{line}'")),
        }
        reply.flush().map_err(|e| e.to_string())?;
    }
    receiver.out.flush().map_err(|e| e.to_string())
}

/// The `encode` reply for `frame`.
fn describe(frame: &EncodedFrame) -> String {
    let meta = &frame.metadata;
    let kind = if meta.dropped {
        "dropped"
    } else if meta.held {
        "held"
    } else if meta.frame_type == FrameType::Key {
        "key"
    } else {
        "inter"
    };
    let references: Vec<String> = meta.references.iter().map(|i| i.to_string()).collect();
    let references = if references.is_empty() {
        "-".to_string()
    } else {
        references.join(",")
    };
    format!(
        "frame {} {kind} {} {} {references}",
        meta.index,
        meta.temporal_layer,
        frame.data.len()
    )
}

/// The receiving end: our decoder and the picture on screen.
struct Receiver {
    decoder: Decoder,
    mode: ReceiverMode,
    /// Frames decoded bit-exactly: those later frames may predict from.
    good: ReceivedFrames,
    /// The picture on screen (stream size), once one was decoded.
    shown: Option<Picture>,
    display: Display,
    stream: (usize, usize),
    out: stdio::Output,
}

impl Receiver {
    fn new(codec: Codec, mode: ReceiverMode, stream: (usize, usize), out: stdio::Output) -> Self {
        let mut decoder = Decoder::new(codec);
        decoder.skip_film_grain();
        Self {
            decoder,
            mode,
            good: ReceivedFrames::default(),
            shown: None,
            display: Display::default(),
            stream,
            out,
        }
    }

    fn decode(&mut self, frame: &EncodedFrame, recon_md5: &str) -> Result<&'static str, String> {
        let meta = &frame.metadata;
        let references: Vec<u64> = match self.mode {
            ReceiverMode::Transport => meta.references.iter().collect(),
            ReceiverMode::Bitstream => Vec::new(),
        };
        let decoder = &mut self.decoder;
        let (outcome, decoded) = self
            .good
            .receive(meta.index, &references, || decoder.decode(&frame.data));
        let decoded = match (outcome, decoded) {
            (FrameOutcome::Frozen { reason, .. }, _) => return Ok(reason.name()),
            (FrameOutcome::Decoded, Some(Some(decoded))) => decoded,
            // A packet that shows nothing (a VP9 hidden frame): nothing new.
            (FrameOutcome::Decoded, _) => return Ok("corrupt"),
        };
        let exact = decoded.md5() == recon_md5;
        if !exact {
            // Not a picture later frames may predict from.
            self.good.forget(meta.index);
        }
        // A mismatching picture is shown too: it is what the viewer sees.
        let decoded = decoded
            .owned()
            .ok_or("the session decoder shows its own pictures")?;
        let picture = self.display.shown(decoded, self.stream)?;
        match self.shown.as_mut() {
            Some(shown) => shown.clone_from(picture),
            None => self.shown = Some(picture.clone()),
        }
        Ok(if exact { "good" } else { "mismatch" })
    }

    /// Write the picture on screen (blank before the first decoded one).
    fn show(&mut self) -> Result<(), String> {
        if self.shown.is_none() {
            let (width, height) = self.stream;
            let mut blank = Picture::new(width, height, 0).map_err(|e| e.to_string())?;
            for plane in PlaneIndex::ALL {
                blank.plane_mut(plane).view_mut().fill(BLANK_SAMPLE);
            }
            self.shown = Some(blank);
        }
        let picture = self.shown.as_ref().expect("set above");
        yuv::write_frame(&mut self.out, picture).map_err(|e| e.to_string())
    }
}
