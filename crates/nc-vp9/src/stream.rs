//! Stateful forward VP9 encoder and matching emitted-subset decoder.
//!
//! Reference replacement is transactional: a failed packet never poisons the
//! reference used by a subsequent frame. Keyframes reset the reference chain.
use nc_common::Picture;
use nc_common::decode::{DecodeError, Result};

use crate::inter::{decode_inter, encode_inter};
use crate::intra::{EncodedFrame, decode_keyframe, encode_keyframe};

/// Native forward encoder with an explicit previous reconstruction.
#[derive(Debug, Default)]
pub struct Encoder {
    reference: Option<Picture>,
}

impl Encoder {
    /// Create an encoder whose first picture is necessarily a keyframe.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Encode a frame, forcing random access on request or resolution changes.
    /// # Errors
    /// Returns unsupported dimensions, coding or allocation errors.
    pub fn encode(
        &mut self,
        source: &Picture,
        qindex: u8,
        force_keyframe: bool,
    ) -> Result<EncodedFrame> {
        let reference = self.reference.as_ref().filter(|r| {
            !force_keyframe && (r.width(), r.height()) == (source.width(), source.height())
        });
        let encoded = if let Some(reference) = reference {
            encode_inter(source, reference, qindex)?
        } else {
            encode_keyframe(source, qindex)?
        };
        self.reference = Some(encoded.reconstruction.clone());
        Ok(encoded)
    }
}

/// Matching bounded decoder for the native intra and forward subsets.
#[derive(Debug, Default)]
pub struct Decoder {
    reference: Option<Picture>,
}

impl Decoder {
    /// Create a decoder awaiting a keyframe.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode a packet and commit its reconstruction as the next reference.
    /// # Errors
    /// Rejects missing reference, unsupported or malformed syntax and truncation.
    pub fn decode(&mut self, packet: &[u8]) -> Result<Picture> {
        let first = *packet.first().ok_or(DecodeError::Truncated)?;
        let frame = if first & 4 == 0 {
            decode_keyframe(packet)?
        } else {
            let reference = self
                .reference
                .as_ref()
                .ok_or(DecodeError::Malformed("VP9 inter frame before keyframe"))?;
            decode_inter(packet, reference)?
        };
        self.reference = Some(frame.clone());
        Ok(frame)
    }
}
