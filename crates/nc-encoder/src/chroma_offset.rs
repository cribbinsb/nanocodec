//! Noise-adaptive chroma quantizer offset, shared by the codecs that code a
//! frame-level chroma delta (AV1 `DeltaQUAc`, AV2 `u_ac_delta_q`): a finer
//! chroma quantizer pays on clean content but would spend bits coding sensor
//! noise, so the offset fades out as the analyzer's noise estimate rises.

/// `base` (a chroma qindex offset, codec units) attenuated linearly to zero
/// at noise sigma `scale`; a non-positive `scale` disables the adaptation.
/// Callers round and clamp to their syntax range.
///
/// AV1 evidence (scale 2): five TRAIN noise families sit above the cutoff,
/// natural lowlight is 0.22–0.49; with base −24 the 15-natural-clip TRAIN
/// mean PSNR/VMAF-v1 BD-rate is −7.77%/−6.28% versus offset 0 (see
/// docs/handoff/av1.md).
#[must_use]
pub fn noise_attenuated_chroma_offset(base: f32, sigma: f32, scale: f32) -> f32 {
    let attenuation = if scale > 0.0 {
        (1.0 - sigma.max(0.0) / scale).clamp(0.0, 1.0)
    } else {
        1.0
    };
    base * attenuation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_fades_linearly_to_zero_at_the_scale() {
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 0.0, 2.0), -24.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 1.0, 2.0), -12.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 2.0, 2.0), 0.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 9.0, 2.0), 0.0);
        assert_eq!(noise_attenuated_chroma_offset(-24.0, 9.0, 0.0), -24.0);
    }
}
