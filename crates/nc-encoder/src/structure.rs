//! The reference/GOP manager: which earlier frame each frame predicts from,
//! which reference slots it replaces, and its temporal layer.
//!
//! Structures (`DESIGN_NOTES.md` §6.1; SVT-AV1 real-time `--hierarchical-levels`,
//! `docs/reference/svt-av1-m12-rtc.md` §1 "Reference structure"):
//!
//! ```text
//! flat (1 layer)   T0 <- T0 <- T0 <- T0 ...           every frame refreshes slot 0
//! L1T2 (2 layers)  T0 <- T1   T0 <- T1 ...            period 2
//!                  pos 0: T0, refs slot 0 (previous T0), refreshes slot 0
//!                  pos 1: T1, refs slot 0, non-reference
//! L1T3 (3 layers)  period 4
//!                  pos 0: T0, refs slot 0 (previous T0), refreshes slot 0
//!                  pos 1: T2, refs slot 0, non-reference
//!                  pos 2: T1, refs slot 0, refreshes slot 1
//!                  pos 3: T2, refs slot 1, non-reference
//! ```
//!
//! Every frame references exactly one earlier frame, so coding order is
//! display order (no reorder delay). T0 frames reference only T0 frames,
//! and top-layer frames are never referenced, so a decoder can drop the top
//! layer (or keep T0 alone) and still decode what is left. A key frame
//! refreshes every slot and restarts the pattern at position 0.

use nc_analysis::link::{FrameLink, MAX_REFERENCE_SLOTS, ReferenceLink, SlotMask};

use crate::layer::LayerPosition;

/// Most temporal layers supported.
pub const MAX_TEMPORAL_LAYERS: u8 = 3;

/// Everything the structure decides for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameReferences {
    /// Temporal layer and mini-GOP position.
    pub position: LayerPosition,
    /// The slot inter prediction reads, and how many frames back it is.
    /// Key frames carry the reference their position would use, for
    /// source analysis only.
    pub reference: ReferenceLink,
    /// Slots this frame's reconstruction replaces (empty: non-reference).
    pub refresh: SlotMask,
}

impl FrameReferences {
    /// An inter frame of a flat chain: references the previous frame in
    /// slot 0 and replaces it.
    pub const FLAT: FrameReferences = FrameReferences {
        position: LayerPosition::FLAT,
        reference: FrameLink::PREVIOUS.reference,
        refresh: FrameLink::PREVIOUS.refresh,
    };

    /// The analysis link of this frame.
    #[must_use]
    pub fn link(&self) -> FrameLink {
        FrameLink {
            reference: self.reference,
            refresh: self.refresh,
        }
    }
}

/// One position of a mini-GOP pattern.
#[derive(Debug, Clone, Copy)]
struct PatternEntry {
    layer: u8,
    reference_slot: usize,
    refresh: SlotMask,
}

const fn entry(layer: u8, reference_slot: usize, refresh: SlotMask) -> PatternEntry {
    PatternEntry {
        layer,
        reference_slot,
        refresh,
    }
}

/// The patterns, indexed by `layers - 1`.
const PATTERNS: [&[PatternEntry]; MAX_TEMPORAL_LAYERS as usize] = [
    &[entry(0, 0, SlotMask::only(0))],
    &[entry(0, 0, SlotMask::only(0)), entry(1, 0, SlotMask::NONE)],
    &[
        entry(0, 0, SlotMask::only(0)),
        entry(2, 0, SlotMask::NONE),
        entry(1, 0, SlotMask::only(1)),
        entry(2, 1, SlotMask::NONE),
    ],
];

/// Reference slots a structure of `temporal_layers` layers keeps (codecs
/// size their reference buffers from it).
#[must_use]
pub fn reference_slots(temporal_layers: u8) -> usize {
    TemporalStructure::new(temporal_layers).slot_count()
}

/// The reference/GOP manager for one stream.
#[derive(Debug, Clone)]
pub struct TemporalStructure {
    pattern: &'static [PatternEntry],
    layers: u8,
    /// Frames coded since the last key frame (the next frame's offset).
    since_key: u64,
    /// Index of the frame each slot holds (valid once a key frame has been
    /// coded, which refreshes all of them).
    slot_frame: [u64; MAX_REFERENCE_SLOTS],
}

impl TemporalStructure {
    /// A structure with `layers` temporal layers (1..=[`MAX_TEMPORAL_LAYERS`]).
    ///
    /// # Panics
    ///
    /// If `layers` is out of range (the configuration is validated first).
    #[must_use]
    pub fn new(layers: u8) -> Self {
        assert!((1..=MAX_TEMPORAL_LAYERS).contains(&layers));
        Self {
            pattern: PATTERNS[usize::from(layers - 1)],
            layers,
            since_key: 0,
            slot_frame: [0; MAX_REFERENCE_SLOTS],
        }
    }

    /// Reference slots this structure uses (the encoder keeps one
    /// reconstruction per slot).
    #[must_use]
    pub fn slot_count(&self) -> usize {
        self.pattern
            .iter()
            .flat_map(|e| (0..MAX_REFERENCE_SLOTS).filter(move |&s| e.refresh.contains(s)))
            .max()
            .map_or(1, |s| s + 1)
    }

    /// Whether the next inter frame may be skipped without disturbing the
    /// structure: any frame of a flat chain (the chain simply continues from
    /// the last coded frame), or a top-layer frame of a layered one, which
    /// no frame references (skipping it is partial sub-stream extraction).
    #[must_use]
    pub fn next_is_droppable(&self) -> bool {
        self.droppable_at(self.since_key)
    }

    /// Frames after the next one that cannot be dropped before the next
    /// droppable one: 0 in a flat chain, the lower-layer frames between
    /// two top-layer frames otherwise.
    #[must_use]
    pub fn protected_after_next(&self) -> u32 {
        let period = self.pattern.len() as u64;
        (1..period)
            .take_while(|&ahead| !self.droppable_at(self.since_key + ahead))
            .count() as u32
    }

    /// Whether the frame `since_key` frames after the last key is droppable.
    fn droppable_at(&self, since_key: u64) -> bool {
        let position = (since_key % self.pattern.len() as u64) as usize;
        self.layers == 1 || self.pattern[position].layer + 1 == self.layers
    }

    /// The references frame `index` (coding order) would have as a key
    /// frame (`key`) or an inter frame, without committing to either: the
    /// encoder may analyse a frame as inter and then code it as a key
    /// (scene cut).
    #[must_use]
    pub fn peek(&self, index: u64, key: bool) -> FrameReferences {
        let since_key = if key { 0 } else { self.since_key };
        let period = self.pattern.len() as u64;
        let position = (since_key % period) as usize;
        let entry = self.pattern[position];
        let reference = ReferenceLink {
            slot: entry.reference_slot,
            distance: u32::try_from(index - self.slot_frame[entry.reference_slot])
                .unwrap_or(u32::MAX)
                .max(1),
        };
        FrameReferences {
            position: LayerPosition {
                layer: entry.layer,
                layers: self.layers,
                position: position as u8,
                period: period as u8,
            },
            reference,
            refresh: if key { SlotMask::ALL } else { entry.refresh },
        }
    }

    /// The references of frame `index` (coding order), which is a key frame
    /// if `key`. Must be called once per coded frame, in order.
    pub fn next(&mut self, index: u64, key: bool) -> FrameReferences {
        let references = self.peek(index, key);
        for (slot, frame) in self.slot_frame.iter_mut().enumerate() {
            if references.refresh.contains(slot) {
                *frame = index;
            }
        }
        self.since_key = if key { 1 } else { self.since_key + 1 };
        references
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_top_layer_frames_are_droppable() {
        for (layers, droppable, protected) in [
            (1u8, [true; 4], [0u32; 4]),
            // A top-layer frame is followed by one lower-layer frame.
            (2, [false, true, false, true], [0, 1, 0, 1]),
            (3, [false, true, false, true], [0, 1, 0, 1]),
        ] {
            let mut s = TemporalStructure::new(layers);
            for frame in 0..4u64 {
                assert_eq!(
                    s.next_is_droppable(),
                    droppable[frame as usize],
                    "{layers} {frame}"
                );
                assert_eq!(s.protected_after_next(), protected[frame as usize]);
                s.next(frame, frame == 0);
            }
        }
    }

    fn run(layers: u8, keys: &[u64], frames: u64) -> Vec<FrameReferences> {
        let mut s = TemporalStructure::new(layers);
        (0..frames).map(|i| s.next(i, keys.contains(&i))).collect()
    }

    #[test]
    fn flat_references_the_previous_frame() {
        let refs = run(1, &[0], 5);
        assert!(refs[1..].iter().all(|r| r.link() == FrameLink::PREVIOUS));
        assert_eq!(TemporalStructure::new(1).slot_count(), 1);
    }

    #[test]
    fn three_layers_follow_the_dyadic_pattern() {
        let refs = run(3, &[0], 9);
        let layers: Vec<u8> = refs.iter().map(|r| r.position.layer).collect();
        assert_eq!(layers, [0, 2, 1, 2, 0, 2, 1, 2, 0]);
        let distances: Vec<u32> = refs[1..].iter().map(|r| r.reference.distance).collect();
        assert_eq!(distances, [1, 2, 1, 4, 1, 2, 1, 4]);
        assert_eq!(refs[3].reference.slot, 1);
        assert!(refs[1].refresh.is_empty() && refs[3].refresh.is_empty());
        assert!(refs[3].position.is_top_layer() && !refs[2].position.is_top_layer());
        assert_eq!(TemporalStructure::new(3).slot_count(), 2);
    }

    #[test]
    fn base_layer_references_only_base_layer() {
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let refs = run(layers, &[0, 7], 20);
            let mut slot_layer = [0u8; MAX_REFERENCE_SLOTS];
            for r in &refs {
                if r.position.layer == 0 && r.refresh != SlotMask::ALL {
                    assert_eq!(slot_layer[r.reference.slot], 0);
                }
                assert!(
                    slot_layer[r.reference.slot] <= r.position.layer || r.refresh == SlotMask::ALL
                );
                for (slot, layer) in slot_layer.iter_mut().enumerate() {
                    if r.refresh.contains(slot) {
                        *layer = r.position.layer;
                    }
                }
            }
        }
    }

    #[test]
    fn patterns_match_the_shared_layer_cycle() {
        for layers in 1..=MAX_TEMPORAL_LAYERS {
            let refs = run(layers, &[0], 8);
            let cycle = refs[0].position.cycle();
            for r in &refs {
                assert_eq!(r.position, cycle[usize::from(r.position.position)]);
            }
        }
    }

    #[test]
    fn key_frames_restart_the_pattern() {
        let refs = run(2, &[0, 3], 6);
        let positions: Vec<u8> = refs.iter().map(|r| r.position.position).collect();
        assert_eq!(positions, [0, 1, 0, 0, 1, 0]);
        assert_eq!(refs[3].refresh, SlotMask::ALL);
        assert_eq!(refs[5].reference.distance, 2);
    }
}
