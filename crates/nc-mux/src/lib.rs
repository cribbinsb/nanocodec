//! Container files around coded video: MP4 (whole or fragmented), Matroska
//! and `WebM`.
//!
//! The packets of H.264, HEVC, VVC, AV1 and VP9 streams go in as an encoder
//! gives them, in decoding order, each with its time of showing; a player then
//! shows them at the right rate and can seek to the keys. An AAC or Opus track
//! is copied beside them. AV2 has no mapping yet. Packets that stand in another
//! file go in as they are, with that file's record ([`VideoTrack::record`]).
//!
//! - [`FileWriter`]: one whole file, to a seekable output (a file, memory).
//! - [`SegmentWriter`]: a start segment and one segment for each group of
//!   pictures (a key and what follows it), each returned as bytes, to store
//!   apart or write to any `Write`.
//! - [`Movie`]: what the file says of its tracks: size, time scale, colour,
//!   rotation, the sound's header, and where showing begins (between two keys
//!   too, in MP4).
//! - [`Clip`]: which packets a clip of a stored stream needs, from any picture on.
//! - [`configuration_record`] and [`container_packet`]: `avcC`, `hvcC`,
//!   `vvcC`, `av1C` or `vpcC`, and a packet as containers store it, for callers
//!   with a container of their own.
//!
//! Packets come from callers, so everything about them is checked: a malformed
//! one is an [`Error`], never a panic.
//!
//! # Example
//!
//! A VP9 stream of two groups in fragments, then as a whole file in memory:
//!
//! ```
//! use nc_common::{Codec, FrameRate};
//! use nc_mux::{Container, FileWriter, Movie, SegmentKind, SegmentWriter, VideoPacket, VideoTrack};
//!
//! # fn main() -> Result<(), nc_mux::Error> {
//! // Coded frames, here only their first bytes: (data, time in ms, key).
//! let coded: [(&[u8], i64, bool); 4] = [
//!     (&[0x82, 0x49, 0x83], 0, true),
//!     (&[0x86, 0x00], 200, false),
//!     (&[0x82, 0x49, 0x83], 400, true),
//!     (&[0x86, 0x00], 600, false),
//! ];
//! let rate = FrameRate { num: 5, den: 1 };
//! let movie = Movie::new(VideoTrack::new(Codec::Vp9, 640, 360, rate, 1000));
//!
//! let mut stream: Vec<u8> = Vec::new(); // or a socket, a pipe, one object per segment
//! let mut groups = Vec::new();
//! let mut writer = SegmentWriter::new(Container::Mp4, movie.clone())?;
//! let mut finished = Vec::new();
//! for (data, pts, key) in coded {
//!     finished.extend(writer.write_video(&VideoPacket::new(data, pts, key))?);
//! }
//! finished.extend(writer.finish(800)?);
//! for segment in finished {
//!     stream.extend(&segment.data);
//!     if let SegmentKind::Group { pts } = segment.kind {
//!         groups.push(pts);
//!     }
//! }
//! assert_eq!(groups, [0, 400]);
//!
//! let mut writer = FileWriter::new(std::io::Cursor::new(Vec::new()), Container::WebM, movie)?;
//! for (data, pts, key) in coded {
//!     writer.write_video(&VideoPacket::new(data, pts, key))?;
//! }
//! let file = writer.finish(800)?.into_inner();
//! assert!(file.len() > 100);
//! # Ok(())
//! # }
//! ```
//!
//! # From nanocodec's encoder
//!
//! Every unit of `nc_encoder::SentUnits` is one [`VideoPacket`]: its bytes,
//! `shows.timestamp_us` as `pts` (time scale 1,000,000), `shows.frame_type`
//! for `key`, and `disposable` for `droppable` (without a frame of delay: a
//! frame of the top temporal layer, unless `context_saved`).

#![forbid(unsafe_code)]

mod audio;
mod av1_sequence;
mod clip;
mod codec_config;
mod ebml;
mod error;
mod file;
mod mkv;
mod movie;
mod mp4;
mod packet;
mod segments;
mod time;

pub use clip::{Clip, PacketEntry, PacketKind};
pub use codec_config::{configuration_record, container_packet};
pub use error::{Error, Result};
pub use file::FileWriter;
pub use movie::{AudioCodec, AudioTrack, Container, Movie, Rotation, VideoTrack};
pub use packet::{AudioPacket, VideoPacket};
pub use segments::{Segment, SegmentKind, SegmentWriter};
