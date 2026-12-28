//! What a packet's headers say about it without decoding it: [`PacketInfo`],
//! which each codec crate's `PacketParser` works out ([`PacketFacts`]). It
//! states what the headers show and nothing more: where they leave a question
//! open the answer is "unknown".

use crate::StreamFacts;
use crate::decode::Result;

/// Whether decoding can begin at a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Start {
    /// Not at a point the format marks for it. An intra picture alone is none:
    /// later pictures may refer to earlier ones (an H.264 I picture without a
    /// recovery point, an AV1 or VP9 intra-only frame, gradual refresh).
    #[default]
    No,
    /// At this packet, and every later one decodes: an IDR or BLA picture, a
    /// key frame.
    Key,
    /// At this packet, but pictures coded after it and shown before it may
    /// need earlier packets: an HEVC or VVC CRA picture, an H.264 I picture
    /// with a recovery point SEI message of no further frames, an AV1 key frame shown
    /// later, an AV2 open-loop key frame.
    OpenGop,
    /// The headers cannot be read without parameter sets not seen yet.
    Unknown,
}

/// Whether every later packet decodes the same without a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Droppable {
    /// Nothing it holds is used later.
    Yes,
    /// It leaves something that later packets may use: a reference picture,
    /// saved probabilities, parameter sets.
    No,
    /// Its headers do not say.
    Unknown,
}

impl Droppable {
    /// The answer for a packet of two parts.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::No, _) | (_, Self::No) => Self::No,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Yes, Self::Yes) => Self::Yes,
        }
    }
}

/// The plain facts about one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketInfo {
    /// Whether decoding can begin here.
    pub start: Start,
    /// Whether it can be left out.
    pub droppable: Droppable,
    /// Width and height in pixels of the picture it shows, as the decoder gives
    /// it out; `None` when the headers do not say, or it holds no picture.
    pub size: Option<(usize, usize)>,
}

impl PacketInfo {
    /// A packet without a picture or anything later ones need.
    pub const EMPTY: Self = Self {
        start: Start::No,
        droppable: Droppable::Yes,
        size: None,
    };
}

/// What one frame's header says, in a codec whose packets may hold several
/// frames (AV1, VP9, AV2).
#[derive(Debug, Clone, Copy)]
pub struct FrameFacts {
    /// Whether decoding can begin at the frame.
    pub start: Start,
    /// Whether it can be left out.
    pub droppable: Droppable,
    /// Whether it is shown.
    pub shown: bool,
    /// Its size, as [`PacketInfo::size`].
    pub size: Option<(usize, usize)>,
}

impl FrameFacts {
    /// A frame whose header cannot be read.
    pub const UNKNOWN: Self = Self {
        start: Start::Unknown,
        droppable: Droppable::Unknown,
        shown: true,
        size: None,
    };
}

/// The facts about a packet from those of its frames, in coded order.
#[derive(Debug)]
pub struct FrameTally {
    info: PacketInfo,
    has_frame: bool,
    has_shown: bool,
}

impl Default for FrameTally {
    fn default() -> Self {
        Self {
            info: PacketInfo::EMPTY,
            has_frame: false,
            has_shown: false,
        }
    }
}

impl FrameTally {
    /// The next frame. The packet begins as its first does (higher spatial
    /// layers follow their base's key frame), and gives out the last one shown.
    pub fn add(&mut self, frame: FrameFacts) {
        if !self.has_frame {
            self.info.start = frame.start;
        }
        self.info.droppable = self.info.droppable.and(frame.droppable);
        if frame.shown || !self.has_shown {
            self.info.size = frame.size;
        }
        self.has_frame = true;
        self.has_shown |= frame.shown;
    }

    /// The packet holds something else that later ones need.
    pub fn keep(&mut self) {
        self.info.droppable = Droppable::No;
    }

    /// The facts about the packet.
    #[must_use]
    pub fn info(&self) -> PacketInfo {
        self.info
    }
}

/// A codec's header parser. It remembers the parameter sets it has seen and no
/// other state, so packets may be left out between calls.
pub trait PacketFacts: std::fmt::Debug {
    /// The facts about the packet of these `units`: its NAL units, headers
    /// included, or for a codec without them the packet whole.
    ///
    /// # Errors
    /// Damaged unit headers. A damaged or unsupported parameter set or picture
    /// header leaves its questions unanswered instead.
    fn read(&mut self, units: &[&[u8]]) -> Result<PacketInfo>;

    /// What the parameter sets seen so far agree on; nothing in a codec
    /// without them.
    fn stream(&self) -> StreamFacts {
        StreamFacts::default()
    }
}
