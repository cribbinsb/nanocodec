//! Reconstruction: adding a decoded residual to a prediction and the inverse
//! colour and chroma mixing applied to the residual first. Codec-specific parts
//! are children named for the codec; the high-bit-depth twins live in
//! `high_depth` (`high_depth::vvc_recon`).

pub(crate) mod vvc;
