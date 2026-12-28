//! What a stream is, for every crate that names one: its format and its
//! nominal frame rate.

/// The output bitstream format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// H.264 / AVC.
    H264,
    /// H.265 / HEVC.
    Hevc,
    /// AV1.
    Av1,
    /// VP9 Profile 0.
    Vp9,
    /// AV2 final v1.0.0 (native subset).
    Av2,
    /// H.266 / VVC (real-time subset).
    Vvc,
}

/// A frame rate as an exact rational number (e.g. 30000/1001).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRate {
    /// Frames per `den` seconds.
    pub num: u32,
    /// Time base denominator.
    pub den: u32,
}
