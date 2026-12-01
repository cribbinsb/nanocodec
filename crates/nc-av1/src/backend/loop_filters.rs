//! The frame's in-loop filters: the deblocking level, loop restoration and CDEF
//! (the strength search, its frame choice and the per-block `cdef_idx` syntax).

use super::Av1Backend;
use crate::cdef::{CdefParams, CdefStrengthSets};
use crate::loopfilter::LoopFilterParams;
use crate::modeinfo::MI_LOG2;
use crate::obu::FrameKind;
use crate::range_coder::{LiteralSlot, SpanSlot};
use crate::restoration::{FrameRestoration, SearchSettings, WienerReferences};
use crate::tables::AC_QLOOKUP;
use crate::{cdef, loopfilter, restoration};
use nc_common::{Picture, PlaneIndex};
use nc_encoder::{Block, CdefEffort, CodecBackend, FramePlan};

/// `av1.restoration` value that restores key frames only: the key's bits
/// are the scarcest and every later frame inherits its quality, while inter
/// frames would pay the search on every frame.
const RESTORATION_KEYS_ONLY: f32 = 2.0;

/// The deferred `cdef_idx` literals of one 64x64 filter block, most
/// significant first: as many as the frame may code (`CdefFrameChoice`).
pub(super) type CdefIndexSlots = [Option<LiteralSlot>; cdef::MAX_CDEF_BITS];

/// One CDEF syntax slot per 64x64 filter block of a coded picture.
pub(super) fn cdef_slots(coded_width: usize, coded_height: usize) -> Vec<Option<CdefIndexSlots>> {
    vec![None; coded_width.div_ceil(64) * coded_height.div_ceil(64)]
}

/// Loop restoration state of the stream and of the frame being coded.
#[derive(Debug, Default)]
pub(super) struct RestorationState {
    /// `enable_restoration` (sequence header): `av1.restoration` at
    /// configuration, without superres or spatial layers (whose unit grids
    /// the search does not map).
    pub(super) sequence: bool,
    /// This frame searches restoration (and so reserves unit syntax).
    pub(super) frame: bool,
    /// Each superblock's reserved unit syntax and its luma position.
    pub(super) spans: Vec<(SpanSlot, (usize, usize))>,
    /// The frame's restoration, when any plane uses it.
    pub(super) chosen: Option<FrameRestoration>,
    /// The filter's working buffers, kept across frames.
    pub(super) scratch: nc_dsp::av1_restoration::Av1LrScratch,
}

/// The CDEF choices made once per frame (`Av1Backend::cdef_frame_choice`).
#[derive(Debug, Clone, Copy)]
pub(super) struct CdefFrameChoice {
    /// Strengths are chosen per superblock (deferred `cdef_idx` slots).
    pub(super) per_superblock: bool,
    /// The per-superblock search runs in full instead of reusing earlier
    /// frames' selection.
    pub(super) search: bool,
    /// `cdef_idx` literals reserved per filter block: 1 for the off/model
    /// choice, `MAX_CDEF_BITS` for a multi-set key search.
    pub(super) index_bits: usize,
}

/// CDEF choices carried from frame to frame: the per-superblock selection
/// and strengths of the last searched frame, reused until the next search.
#[derive(Debug, Clone, Default)]
pub(super) struct CdefMemory {
    /// Per-filter-block on/off of the last per-superblock search.
    cached_selection: Vec<bool>,
    /// Luma candidate of the previous per-superblock frame.
    previous_candidate: Option<(u8, u8)>,
    /// Chroma strength chosen on the last searched frame (`cdef_uv_search_primary`).
    uv_choice: Option<(u8, u8)>,
    /// Luma CDEF strength chosen on the last searched frame, reused until
    /// the next (SVT level 9).
    luma: (u8, u8),
}

impl Av1Backend {
    /// The strong luma CDEF candidate: the configured primary (optionally
    /// capped by the model, `cdef_local_strong_model_scale`) and secondary.
    fn strong_luma_candidate(&self, model: (u8, u8)) -> (u8, u8) {
        (
            strong_luma_primary(
                self.params.cdef_local_strong_primary,
                model.0,
                self.params.cdef_local_strong_model_scale,
            ),
            self.params.cdef_local_strong_secondary.round() as u8,
        )
    }

    /// This frame's deblocking levels: off, or libaom's pick-from-Q level
    /// for every plane and direction (`av1.loop_filter`). The syntax stress
    /// test picks random levels where the filter is on, so
    /// `av1.loop_filter = 0` keeps testing streams without it.
    pub(super) fn frame_loop_filter(&mut self) -> LoopFilterParams {
        let skipped = self.kind == FrameKind::Inter && !self.filter_effort.deblock;
        if self.params.loop_filter < 0.5 || (skipped && self.random.is_none()) {
            return LoopFilterParams::OFF;
        }
        if let Some(random) = self.random.as_mut() {
            return random.loop_filter();
        }
        let ac_q = i32::from(AC_QLOOKUP[self.frame_q_idx as usize]);
        let fitted = loopfilter::level_from_q(ac_q, self.kind == FrameKind::Key);
        let level = (f32::from(fitted) * self.params.loop_filter_level_scale).round();
        LoopFilterParams {
            level: [level.clamp(0.0, f32::from(loopfilter::MAX_LOOP_FILTER)) as u8; 4],
            sharpness: self.params.loop_filter_sharpness.round() as u8,
        }
    }

    /// Whether this frame searches loop restoration. SVT-AV1 (non-RTC
    /// presets) restores only frames other frames predict from; with
    /// `restoration_top_layer` 0 the top temporal layer of a layered
    /// stream skips the search (and its cost) likewise.
    pub(super) fn restoration_frame(&self, plan: &FramePlan) -> bool {
        let position = plan.references.position;
        let top_layer = self.temporal_layers > 1 && position.layer + 1 == self.temporal_layers;
        self.restoration.sequence
            && self.random.is_none()
            && self.params.restoration >= 0.5
            && (self.params.restoration_top_layer >= 0.5 || !top_layer)
            && (self.params.restoration.round() < RESTORATION_KEYS_ONLY
                || self.kind == FrameKind::Key)
    }

    /// Choose this frame's restoration on `recon` (after CDEF), filter
    /// `recon` with it, and code each superblock's units into its place.
    pub(super) fn restore(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        boundaries: &[nc_dsp::av1_restoration::Av1StripeBoundaries; 3],
    ) {
        let unit_size = self.params.restoration_unit_size.round() as usize;
        let settings = SearchSettings {
            luma_reach: (self.params.restoration_luma_taps.round() as usize).saturating_sub(1) / 2,
            chroma: self.params.restoration_chroma >= 0.5,
            unit_size: restoration::UNIT_SIZES
                .iter()
                .copied()
                .find(|&size| size == unit_size),
            row_step: (self.params.restoration_row_step.round() as usize).max(1),
            refine_passes: self.params.restoration_refine.round() as usize,
            lambda: f64::from(self.lambda() * self.params.restoration_lambda_scale),
        };
        let size = (self.grids.width, self.grids.height);
        let Some(chosen) = restoration::search(
            &self.dsp,
            &settings,
            (source, recon),
            size,
            &self.cdfs.use_wiener,
        ) else {
            return;
        };
        chosen.apply(
            (&self.dsp, &mut self.restoration.scratch),
            recon,
            boundaries,
            size,
        );
        let mut references = WienerReferences::default();
        for &(slot, position) in &self.restoration.spans {
            chosen.write_superblock(
                &mut self.writer.span(slot),
                &mut self.cdfs.use_wiener,
                &mut references,
                position,
            );
        }
        self.restoration.chosen = Some(chosen);
    }

    /// Choose and apply this frame's CDEF strengths (the in-loop filter).
    pub(super) fn apply_cdef(&mut self, source: &Picture, recon: &mut Picture) {
        let q = AC_QLOOKUP[self.frame_q_idx as usize];
        let (luma_model, chroma) =
            cdef::strengths_from_q(f32::from(q), self.kind == FrameKind::Key);
        let mut params = CdefParams {
            damping_minus_3: (self.frame_q_idx >> 6) as u8,
            y_pri: self.grids.cdef_memory.luma.0,
            y_sec: self.grids.cdef_memory.luma.1,
            uv_pri: chroma.0,
            uv_sec: chroma.1,
        };
        if self.cdef_frame.per_superblock {
            let strong_enabled = self.params.cdef_local_strong_luma >= 0.5;
            let noise_limit = self.params.cdef_local_noise_full_search_sigma;
            // A variance minimum of 0 or less admits every frame, so the
            // picture variance (a pass over the source luma) is only
            // measured when it can decide.
            let variance_min = self.params.cdef_local_strong_variance_min;
            let strong = strong_enabled
                && self.kind == FrameKind::Inter
                && (noise_limit <= 0.0 || self.noise_sigma < noise_limit)
                && (variance_min <= 0.0
                    || cdef::picture_variance(&self.dsp, &source.plane(PlaneIndex::Y).view())
                        as f32
                        >= variance_min);
            let candidate = if strong {
                self.strong_luma_candidate(luma_model)
            } else {
                luma_model
            };
            (params.y_pri, params.y_sec) = candidate;
            if let Some(max_sets) = self.key_cdef_sets() {
                self.key_cdef(source, recon, params, max_sets);
                return;
            }
            let must_search = self.cdef_frame.search
                || (strong_enabled && !strong)
                || self.grids.cdef_memory.previous_candidate != Some(candidate);
            self.grids.cdef_memory.previous_candidate = Some(candidate);
            (params.uv_pri, params.uv_sec) =
                self.chroma_strength(source, recon, params, chroma, must_search);
            let selected = if must_search {
                let choices = cdef::choose_superblocks(
                    &self.dsp,
                    source,
                    recon,
                    &self.grids.cdef_map,
                    params,
                    self.params.cdef_search_row_step.round() as usize,
                    &mut self.cdef_input,
                );
                self.cdef_search_evidence =
                    choices.evidence_against(&self.grids.cdef_memory.cached_selection);
                choices.selected
            } else {
                cdef::apply_selected(
                    &self.dsp,
                    recon,
                    &mut self.grids.cdef_map,
                    params,
                    &self.grids.cdef_memory.cached_selection,
                    &mut self.cdef_scratch,
                );
                self.grids.cdef_memory.cached_selection.clone()
            };
            self.record_cdef_selection(&selected, must_search);
            self.finish_cdef_indices(params, &selected);
            return;
        }
        let mut search = None;
        if self.kind == FrameKind::Key {
            let candidate = luma_model;
            let found = cdef::choose_luma(
                &self.dsp,
                source,
                recon,
                &self.grids.cdef_map,
                params,
                candidate,
                self.params.cdef_search_row_step.round() as usize,
                &mut self.cdef_input,
            );
            self.grids.cdef_memory.luma = found.strength;
            (params.y_pri, params.y_sec) = found.strength;
            search = Some(found);
        }
        cdef::apply_with_source(
            &self.dsp,
            recon,
            &self.grids.cdef_map,
            params,
            search.as_ref(),
            &mut self.cdef_input,
        );
        self.cdef = CdefStrengthSets::one(params);
    }

    /// Note a per-superblock frame's luma choices (`selected`, per filter
    /// block) for the filter-effort outcome and for later frames to reuse.
    /// A filter block with no coded unit costs the search nothing: it is not
    /// counted as searched.
    fn record_cdef_selection(&mut self, selected: &[bool], searched: bool) {
        let coded = self.grids.cdef_map.block_coded_shares();
        self.cdef_outcome.observe(
            selected.to_vec(),
            |block| searched && coded.get(block).is_some_and(|&share| share > 0.0),
            |&on| on,
            |block| 1.0 - coded.get(block).copied().unwrap_or(0.0),
        );
        self.grids.cdef_memory.cached_selection.clear();
        self.grids
            .cdef_memory
            .cached_selection
            .extend_from_slice(selected);
    }

    /// The most strength sets this key frame's CDEF searches
    /// (`av1.cdef_key_sets`), if it runs the multi-set search.
    fn key_cdef_sets(&self) -> Option<usize> {
        let sets = self.params.cdef_key_sets.round() as usize;
        (self.kind == FrameKind::Key && self.random.is_none() && sets >= 2).then_some(sets)
    }

    /// The multi-set CDEF search of a key frame ([`cdef::search_sets`]),
    /// from the quantiser model's strengths in `params`; its luma choices
    /// (luma filtered or not, per filter block) are what the next frames
    /// may reuse.
    fn key_cdef(
        &mut self,
        source: &Picture,
        recon: &mut Picture,
        params: CdefParams,
        max_sets: usize,
    ) {
        let search = cdef::SetSearch {
            max_sets,
            row_period: self.params.cdef_search_row_step.round() as usize,
            lambda: f64::from(self.lambda()),
        };
        let blocks = self.grids.cdef_slots.len();
        let choice = cdef::search_sets(
            &self.dsp,
            (source, recon),
            &mut self.grids.cdef_map,
            (
                params.damping_minus_3,
                (params.y_pri, params.y_sec),
                (params.uv_pri, params.uv_sec),
            ),
            search,
            (&mut self.cdef_input, &mut self.cdef_scratch),
        );
        let (sets, indices) = match choice {
            Some(choice) => (choice.sets, choice.indices),
            None => (CdefStrengthSets::one(params), vec![0; blocks]),
        };
        let selected: Vec<bool> = indices
            .iter()
            .map(|&index| {
                let set = sets.sets()[usize::from(index)];
                set.y_pri != 0 || set.y_sec != 0
            })
            .collect();
        self.cdef_search_evidence = None;
        self.record_cdef_selection(&selected, true);
        for (slot, &index) in self.grids.cdef_slots.iter().zip(&indices) {
            for (bit, literal) in slot.iter().flatten().enumerate() {
                let Some(literal) = literal else { continue };
                let coded = usize::from(sets.bits());
                if bit < coded {
                    self.writer
                        .set_literal(*literal, (index >> (coded - 1 - bit)) & 1 == 1);
                } else {
                    self.writer.omit_literal(*literal);
                }
            }
        }
        self.cdef = sets;
    }

    /// The chroma CDEF strength of a per-superblock frame: the QP model, or
    /// with `cdef_uv_search_primary` the best of off / model / that primary,
    /// searched with the luma choices and reused between searched frames.
    fn chroma_strength(
        &mut self,
        source: &Picture,
        recon: &Picture,
        params: CdefParams,
        model: (u8, u8),
        searched_frame: bool,
    ) -> (u8, u8) {
        let primary = self.params.cdef_uv_search_primary.round() as u8;
        if primary == 0 {
            return model;
        }
        if searched_frame || self.grids.cdef_memory.uv_choice.is_none() {
            self.grids.cdef_memory.uv_choice = Some(cdef::choose_chroma(
                &self.dsp,
                source,
                recon,
                &self.grids.cdef_map,
                params,
                &[model, (primary, model.1)],
                self.params.cdef_search_row_step.round() as usize,
                &mut self.cdef_input,
            ));
        }
        self.grids.cdef_memory.uv_choice.unwrap_or(model)
    }

    /// Uniform choices need no per-block syntax: discard the reserved bits
    /// and use their common strength as the only frame-header strength set.
    pub(super) fn finish_cdef_indices(&mut self, model: CdefParams, selected: &[bool]) {
        debug_assert_eq!(self.grids.cdef_slots.len(), selected.len());
        let choices = || {
            self.grids
                .cdef_slots
                .iter()
                .zip(selected)
                .filter_map(|(slot, &choice)| slot.map(|_| choice))
        };
        let first = choices().next().unwrap_or(false);
        let uniform = choices().all(|choice| choice == first);
        for (slot, &choice) in self.grids.cdef_slots.iter().zip(selected) {
            if let Some([Some(literal), ..]) = slot {
                if uniform {
                    self.writer.omit_literal(*literal);
                } else {
                    self.writer.set_literal(*literal, choice);
                }
            }
        }
        let off = CdefParams {
            y_pri: 0,
            y_sec: 0,
            ..model
        };
        self.cdef = match (uniform, first) {
            (true, true) => CdefStrengthSets::one(model),
            (true, false) => CdefStrengthSets::one(off),
            (false, _) => CdefStrengthSets::of(&[off, model]),
        };
    }

    /// Reserve the filter index immediately after `skip_txfm` (AV1
    /// `read_cdef`), and record a block with a residual as CDEF's to filter.
    pub(super) fn write_cdef_index(&mut self, block: &Block, skip: bool) {
        if !skip {
            let units = (block.width() >> MI_LOG2, block.height() >> MI_LOG2);
            let position = (block.x >> MI_LOG2, block.y >> MI_LOG2);
            (self.grids.cdef_map).coded_block::<u8>(position, units);
        }
        if self.cdef_frame.per_superblock && !skip {
            let index = block.y / 64 * self.grids.width.div_ceil(64) + block.x / 64;
            if self.grids.cdef_slots[index].is_none() {
                let bits = self.cdef_frame.index_bits;
                self.grids.cdef_slots[index] = Some(std::array::from_fn(|bit| {
                    (bit < bits).then(|| self.writer.reserve_literal())
                }));
            }
        }
    }

    /// This frame's CDEF choices, once its kind and qindex are set: strengths
    /// per superblock when the model's strength is not zero (or strong luma
    /// may apply), and a full search on keys, every local search period,
    /// after a key, on noisy frames, or with nothing to reuse.
    pub(super) fn cdef_frame_choice(&self, index: u64, previous_was_key: bool) -> CdefFrameChoice {
        let model = cdef::strengths_from_q(
            f32::from(AC_QLOOKUP[self.frame_q_idx as usize]),
            self.kind == FrameKind::Key,
        )
        .0;
        let per_superblock = self.random.is_some()
            || (self.params.cdef_per_superblock >= 0.5
                && (model != (0, 0)
                    || (self.params.cdef_local_strong_luma >= 0.5
                        && self.kind == FrameKind::Inter)));
        let local_period = self.params.cdef_local_search_period.round() as u64;
        let noise_limit = self.params.cdef_local_noise_full_search_sigma;
        // The engine's filter effort may keep the strengths chosen last
        // instead of the periodic search (`filter_effort.rs`).
        let reuse = self.filter_effort.cdef == CdefEffort::Reuse;
        let search = self.kind == FrameKind::Key
            || (index.is_multiple_of(local_period.max(1)) && !reuse)
            || previous_was_key
            || (noise_limit > 0.0 && self.noise_sigma >= noise_limit)
            || self.grids.cdef_memory.cached_selection.is_empty();
        CdefFrameChoice {
            per_superblock,
            search,
            index_bits: if self.key_cdef_sets().is_some() {
                cdef::MAX_CDEF_BITS
            } else {
                1
            },
        }
    }
}

/// A cap only: preserve the configured candidate when the optional scale is0.
/// Applied only after the existing strong-P-frame content guards have passed.
pub(super) fn strong_luma_primary(configured: f32, modeled: u8, scale: f32) -> u8 {
    let configured = configured.round() as u8;
    if scale > 0.0 {
        configured.min((f32::from(modeled) * scale).round() as u8)
    } else {
        configured
    }
}
