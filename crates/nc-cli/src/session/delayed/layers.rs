//! Units of spatial layers at the receiver of a session with a frame of delay: which
//! layers of a unit it can decode, and the unit with those alone.

use nc_common::outcome::ReceivedFrames;
use nc_encoder::{Codec, LayerFrameMetadata, MAX_SPATIAL_LAYERS, OperatingPointSpec, SentUnit};

use super::super::ReceiverMode;

/// What a receiver of the operating point `op` does with a unit.
pub(super) struct Playable {
    /// The unit's layers it decodes, lowest first.
    pub layers: Vec<LayerFrameMetadata>,
    /// The STATUS of a unit it decodes exactly, else why it does not.
    pub status: &'static str,
}

/// The layers of `unit` that can be decoded where those `arrived` did and `good` holds
/// the numbers of the layers decoded so far.
pub(super) fn playable(
    unit: &SentUnit,
    op: OperatingPointSpec,
    arrived: [bool; MAX_SPATIAL_LAYERS],
    good: &ReceivedFrames,
    mode: ReceiverMode,
) -> Playable {
    let wanted = unit.layers.iter().filter(|layer| {
        layer.spatial_id <= op.max_spatial_id && layer.temporal_layer <= op.max_temporal_id
    });
    let mut layers: Vec<LayerFrameMetadata> = Vec::new();
    // The lowest layer missing: whether it was lost, or only what it needs.
    let mut missing = None;
    let mut top = None;
    for layer in wanted {
        top = Some(layer.spatial_id);
        let arrived = arrived[usize::from(layer.spatial_id)];
        let held = |number: u64| {
            layers.iter().any(|l| l.picture_index == number) || good.missing(&[number]).is_none()
        };
        let below = !layer.inter_layer_ref
            || layers.last().map(|l| l.spatial_id + 1) == Some(layer.spatial_id);
        let decodes = mode == ReceiverMode::Bitstream || layer.references.iter().all(held);
        if arrived && below && decodes {
            layers.push(*layer);
        } else {
            missing.get_or_insert(!arrived);
        }
    }
    let shown = layers.last().map(|layer| layer.spatial_id);
    let lost = missing == Some(true);
    let status = match (shown, top) {
        (_, None) => "skipped-op",
        (None, _) if lost => "lost",
        (None, _) => "missing-reference",
        (shown, top) if shown == top => "good",
        (Some(1), _) if lost => "s1-only",
        (Some(1), _) => "s2-frozen",
        _ if lost => "base-only",
        _ => "enh-frozen",
    };
    Playable { layers, status }
}

/// The bytes of `unit` with `layers` alone.
pub(super) fn with_layers(
    codec: Codec,
    unit: &SentUnit,
    layers: &[LayerFrameMetadata],
) -> Result<Vec<u8>, String> {
    if layers.len() == unit.layers.len() {
        return Ok(unit.data.clone());
    }
    match codec {
        Codec::Av1 => nc_av1::filter_temporal_unit_layers(&unit.data, |_, sid| {
            layers.iter().any(|layer| layer.spatial_id == sid)
        }),
        Codec::Vp9 => {
            let kept: Vec<_> = layers
                .iter()
                .map(|l| l.byte_offset..l.byte_offset + l.byte_len)
                .collect();
            nc_vp9::filter_superframe_ranges(&unit.data, &kept)
        }
        codec => {
            return Err(format!(
                "session: {codec:?} does not support spatial layers"
            ));
        }
    }
    .map_err(|e| e.to_string())
}
