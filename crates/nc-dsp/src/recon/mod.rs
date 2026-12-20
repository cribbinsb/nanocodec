//! Reconstruction: adding a decoded residual to a prediction and the inverse
//! colour and chroma mixing applied to the residual first. Codec-specific parts
//! are children named for the codec. The `u16` instances of these kernels
//! are the same generic code, routed by `high_depth::vvc_recon`.

pub(crate) mod vvc;
