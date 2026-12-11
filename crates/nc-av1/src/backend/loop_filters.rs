//! The frame's in-loop filters: the deblocking level, loop restoration and CDEF
//! (the strength search, its frame choice and the per-block `cdef_idx` syntax),
//! and the stages that run them behind coding.
//!
//! Filtering superblock row `r` (one row behind coding) deblocks it, then
//! runs CDEF on row `r - 1`, whose rows below it are now deblocked; CDEF's
//! band driver keeps the line buffers of the unfiltered rows around the
//! band (dav1d's `cdef_brow` order). CDEF runs per row whenever its
//! strengths are known before the picture is filtered: every inter frame's
//! (a cached per-superblock selection, the per-superblock search, which
//! decides each 64x64 filter block on its own, or one fixed strength). A
//! choice that needs the whole deblocked picture runs at frame end, after
//! the last row is deblocked: a key frame's strength searches, the chroma
//! strength search, the stress test's random strengths, and frames with
//! loop restoration, whose stripe edges keep deblocked rows from before
//! CDEF. Restoration, superres, the replication beyond the frame size and
//! the film-grain plan always run at frame end.

use super::{Av1Backend, Av1Params, SUPERBLOCK_LOG2, coded_picture_size};
use crate::cdef::{BandCdef, BandLuma, CdefParams, CdefStrengthSets, FilteredPlanes, LumaChoice};
use crate::cdef_map::CdefMap;
use crate::loopfilter::LoopFilterParams;
use crate::modeinfo::MI_LOG2;
use crate::obu::FrameKind;
use crate::range_coder::{LiteralSlot, SpanSlot};
use crate::restoration::{FrameRestoration, SearchSettings, WienerReferences};
use crate::tables::AC_QLOOKUP;
use crate::{cdef, loopfilter, restoration};
use nc_common::{Picture, SourceFetch};
use nc_encoder::{Block, CdefEffort, CodecBackend, FilterWork, FramePlan};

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
    /// `enable_restoration` (sequence header): `av1.restoration` on some
    /// frame of the stream (`nc_encoder::on_in_any_frame`), without superres
    /// or spatial layers (whose unit grids the search does not map).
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
    /// Luma candidate of the last per-superblock frame of each temporal
    /// layer that chose one. The candidate follows the frame's quantizer,
    /// which layers alternate, so one memory for the stream saw a new
    /// candidate on nearly every layered frame and searched them all
    /// whatever `cdef_local_search_period` (AV1 veryfast forced L1T2, crowd
    /// 720p: the search's `filter_band` on T1 184 K -> 17 K Ir a frame per
    /// layer; fast loop, per layer against one: veryfast dJ +0.39 %,
    /// instructions -1.09 %, faster +0.21 % / -0.32 %, docs/handoff/engine-cpu.md
    /// "Disposable frames 2026-12-02"; adopted on veryfast 2026-12-03 as
    /// `av1.cdef_candidate_per_layer`, now the rule). A flat stream has one
    /// layer: unchanged.
    previous_candidate: [Option<(u8, u8)>; nc_encoder::MAX_TEMPORAL_LAYERS as usize],
    /// Chroma strength chosen on the last searched frame (`cdef_uv_search_primary`).
    uv_choice: Option<(u8, u8)>,
    /// Luma CDEF strength chosen on the last searched frame, reused until
    /// the next (SVT level 9).
    luma: (u8, u8),
}

/// Luma lines above a superblock row's first line that filtering it can
/// change when a stage runs at frame end: all of them.
const WHOLE_PICTURE: usize = usize::MAX;

/// A frame's CDEF running band by band ([`Av1Backend::band_cdef`]), and the
/// luma candidate its end records for the next frame.
#[derive(Debug)]
pub(super) struct CdefPass {
    bands: BandCdef,
    /// The per-superblock luma candidate, recorded once the frame is
    /// filtered (a re-code may start the frame again before).
    candidate: Option<(u8, u8)>,
}

impl CdefPass {
    /// Whether the pass measures the filtered picture: a per-superblock
    /// luma search compares filtered and unfiltered samples with the source.
    fn searches(&self) -> bool {
        self.bands.searches()
    }

    /// CDEF of band `band` of `recon` ([`BandCdef::filter_band`]).
    pub(super) fn filter_band(
        &mut self,
        dsp: &nc_dsp::Dsp,
        pictures: (&mut SourceFetch<'_>, &mut Picture),
        map: &CdefMap,
        band: usize,
        scratch: &mut crate::cdef_map::CdefScratch<u8>,
    ) {
        self.bands.filter_band(dsp, pictures, map, band, scratch);
    }
}

impl Av1Backend {
    /// The frame's own settings, which every filter decision reads: the
    /// regular ones even while a light superblock is coded (the first rows
    /// are filtered while later rows are still being coded).
    fn frame_params(&self) -> &Av1Params {
        match &self.alternate {
            Some(alternate) if alternate.light_in_use => &alternate.settings.params,
            _ => &self.params,
        }
    }

    /// Luma lines above a superblock row's first line its filtering can
    /// change, chroma lines counted as two: the row above, which its CDEF
    /// filters (64 luma, 32 chroma lines; deblocking reaches 6 luma and 2
    /// chroma lines), or the whole picture when a stage changes it at
    /// frame end.
    pub(super) fn filter_reach_above(&self) -> usize {
        let (width, height) = (self.grids.width, self.grids.height);
        let frame_end_stage = !self.cdef_in_rows()
            || self.restoration.frame
            || self.superres.is_some()
            || coded_picture_size(width, height) != (width, height);
        if frame_end_stage {
            WHOLE_PICTURE
        } else {
            1 << SUPERBLOCK_LOG2
        }
    }

    /// Whether this frame's CDEF runs band by band behind coding: its
    /// strengths are known before the picture is filtered and no loop
    /// restoration needs the deblocked rows CDEF changes.
    pub(super) fn cdef_in_rows(&self) -> bool {
        let chroma_search = self.cdef_frame.per_superblock
            && self.frame_params().cdef_uv_search_primary.round() as u8 != 0;
        self.random.is_none()
            && !self.restoration.frame
            && !chroma_search
            && !self.cdef_needs_frame_search()
    }

    /// Whether this frame's luma/chroma error ratio is measured on its
    /// filtered picture, for the chroma controls of the frames after it:
    /// a control reads the ratio and the engine counts this frame among
    /// those that feed later frames (`PictureUse::feeds_later_frames`).
    fn measures_chroma_error_ratio(&self) -> bool {
        self.picture_use.feeds_later_frames
            && self.chroma_policy.is_some_and(|p| p.reads_error_ratio())
    }

    /// Whether nothing reads this frame's filtered picture: the engine
    /// reads none of it (`PictureUse::read`) and no frame-end stage of the
    /// backend measures it (loop restoration, superres, the chroma error
    /// ratio, the film-grain plan).
    fn filtered_picture_unread(&self) -> bool {
        !self.picture_use.read
            && !self.restoration.frame
            && self.superres.is_none()
            && !self.measures_chroma_error_ratio()
            && self.grain.is_none()
    }

    /// The planes this frame's band-by-band CDEF filters: luma alone where
    /// nothing reads the filtered picture, as only the luma search (if the
    /// frame runs one) measures filtered samples; the chroma strength
    /// search measures its own trial filtering of the deblocked picture.
    pub(super) fn cdef_planes(&self) -> FilteredPlanes {
        if self.filtered_picture_unread() {
            FilteredPlanes::LumaOnly
        } else {
            FilteredPlanes::All
        }
    }

    /// The planes this frame's deblocking filters: luma alone where its
    /// CDEF runs band by band on luma alone ([`Self::cdef_planes`]), as
    /// nothing then reads the deblocked chroma: the in-row chroma strength
    /// is the model's (`cdef_in_rows` excludes the chroma search) and no
    /// frame-end stage measures the picture ([`Self::filtered_picture_unread`]).
    /// The luma search still measures deblocked luma. A frame whose CDEF
    /// runs at frame end deblocks every plane, as its strength searches may
    /// read deblocked chroma. Exact: streams identical (the frame header's
    /// chroma levels are written as before); only the encoder's unread copy
    /// keeps unfiltered chroma.
    pub(super) fn deblocked_planes(&self) -> FilteredPlanes {
        if self.cdef_pass.is_some() {
            self.cdef_planes()
        } else {
            FilteredPlanes::All
        }
    }

    /// What this frame's filters do to the picture. A picture nothing
    /// reads ([`Self::filtered_picture_unread`]) can stay unfiltered:
    /// the frame header's deblocking levels (from the quantizer, §5.9.11)
    /// and CDEF strengths (the quantizer model's or the last search's,
    /// §5.9.19) and each filter block's `cdef_idx` are written exactly as
    /// on a read frame, a decoder filters from them, and only the
    /// encoder's unread copy differs from its output
    /// (`CodecBackend::set_picture_use`). AV1 cannot promise that for
    /// every frame before coding it, because a
    /// luma search measures the deblocked and filtered luma; so it holds
    /// only when this frame's in-row CDEF reuses its strengths. A searched
    /// frame still drops the chroma filtering ([`Self::cdef_planes`]), and
    /// so does a frame whose CDEF runs at frame end ([`Self::apply_cdef`]),
    /// which filters no band at all when it reuses its strengths. Exact: streams identical
    /// (`preset_identity`, read against unread). Measured:
    /// `docs/handoff/engine-cpu.md`, "Disposable frames 2026-12-02".
    pub(super) fn frame_filter_work(&self) -> FilterWork {
        let reused = self.cdef_pass.as_ref().is_some_and(|pass| !pass.searches());
        if self.filtered_picture_unread() && reused {
            FilterWork::SignalledOnly
        } else {
            FilterWork::Samples
        }
    }

    /// Whether this frame's CDEF searches its strengths on the whole
    /// picture: a key frame's one strength, or its strength sets.
    fn cdef_needs_frame_search(&self) -> bool {
        if self.cdef_frame.per_superblock {
            self.key_cdef_sets().is_some()
        } else {
            self.kind == FrameKind::Key
        }
    }

    /// The filters' frame-end stages, once the last superblock row is
    /// deblocked (and its CDEF run, for a frame filtered band by band).
    pub(super) fn finish_filters(&mut self, source: &mut SourceFetch<'_>, recon: &mut Picture) {
        let size = (self.grids.width, self.grids.height);
        if let Some(pass) = self.cdef_pass.take() {
            self.finish_band_cdef(pass);
        } else {
            let boundaries = self
                .restoration
                .frame
                .then(|| restoration::stripe_boundaries(recon, size));
            if self.random.is_some() {
                self.random_cdef(recon);
            } else {
                self.apply_cdef(source, recon);
            }
            if let Some(boundaries) = boundaries {
                self.restore(source, recon, &boundaries);
            }
        }
        // Superres upscales the CDEF output, reading the coded area past
        // the frame width as the decoder reconstructed it (§7.16).
        if let Some(superres) = &mut self.superres {
            superres.upscale(recon, self.grids.width, &self.dsp);
        }
        // Motion compensation clamps reference positions to the frame size
        // (§7.11.3.3), not to the 8x8-aligned area coded beyond it.
        if (recon.width(), recon.height()) != size {
            recon.replicate_beyond(size.0, size.1);
        }
        if self.measures_chroma_error_ratio() {
            self.grids.frame_chroma_error_ratio =
                nc_encoder::plane_error_ratio(&self.dsp, source, recon);
        }
        let key = self.kind == FrameKind::Key;
        let reusable = !key && !self.past_independent();
        let reference = reusable.then_some(self.references.reference.slot as u8);
        if let Some(grain) = &mut self.grain {
            grain.plan(source, recon, (size, key), reference);
        }
    }

    /// The strong luma CDEF candidate: the configured primary (optionally
    /// capped by the model, `cdef_local_strong_model_scale`) and secondary.
    fn strong_luma_candidate(&self, model: (u8, u8)) -> (u8, u8) {
        (
            strong_luma_primary(
                self.frame_params().cdef_local_strong_primary,
                model.0,
                self.frame_params().cdef_local_strong_model_scale,
            ),
            self.frame_params().cdef_local_strong_secondary.round() as u8,
        )
    }

    /// This frame's deblocking levels: off, or libaom's pick-from-Q level
    /// for every plane and direction (`av1.loop_filter`). The syntax stress
    /// test picks random levels where the filter is on, so
    /// `av1.loop_filter = 0` keeps testing streams without it.
    pub(super) fn frame_loop_filter(&mut self) -> LoopFilterParams {
        let skipped = self.kind == FrameKind::Inter && !self.filter_effort.deblock;
        if self.frame_params().loop_filter < 0.5 || (skipped && self.random.is_none()) {
            return LoopFilterParams::OFF;
        }
        if let Some(random) = self.random.as_mut() {
            return random.loop_filter();
        }
        let ac_q = i32::from(AC_QLOOKUP[self.frame_q_idx as usize]);
        let fitted = loopfilter::level_from_q(ac_q, self.kind == FrameKind::Key);
        let level = (f32::from(fitted) * self.frame_params().loop_filter_level_scale).round();
        LoopFilterParams {
            level: [level.clamp(0.0, f32::from(loopfilter::MAX_LOOP_FILTER)) as u8; 4],
            // loop_filter_sharpness (§5.9.11): the standard 0.
            sharpness: 0,
        }
    }

    /// Whether this frame searches loop restoration: never on a repeat
    /// frame (`FilterEffort::sample_filters`). SVT-AV1 (non-RTC
    /// presets) restores only frames other frames predict from; with
    /// `restoration_top_layer` 0 the top temporal layer of a layered
    /// stream skips the search (and its cost) likewise.
    pub(super) fn restoration_frame(&self, plan: &FramePlan) -> bool {
        let position = plan.references.position;
        let top_layer = self.temporal_layers > 1 && position.layer + 1 == self.temporal_layers;
        self.restoration.sequence
            && self.filter_effort.sample_filters
            && self.random.is_none()
            && self.frame_params().restoration >= 0.5
            && (self.frame_params().restoration_top_layer >= 0.5 || !top_layer)
            && (self.frame_params().restoration.round() < RESTORATION_KEYS_ONLY
                || self.kind == FrameKind::Key)
    }

    /// Choose this frame's restoration on `recon` (after CDEF), filter
    /// `recon` with it, and code each superblock's units into its place.
    pub(super) fn restore(
        &mut self,
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
        boundaries: &[nc_dsp::av1_restoration::Av1StripeBoundaries; 3],
    ) {
        let settings = SearchSettings {
            luma_reach: (self.frame_params().restoration_luma_taps.round() as usize)
                .saturating_sub(1)
                / 2,
            chroma: self.frame_params().restoration_chroma >= 0.5,
            row_step: (self.frame_params().restoration_row_step.round() as usize).max(1),
            refine_passes: self.frame_params().restoration_refine.round() as usize,
            lambda: f64::from(self.lambda() * self.frame_params().restoration_lambda_scale),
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

    /// The quantiser model's CDEF strengths for this frame (luma: the
    /// strength last searched), and the model's luma strength.
    fn cdef_model(&self) -> (CdefParams, (u8, u8)) {
        let q = AC_QLOOKUP[self.frame_q_idx as usize];
        let (luma_model, chroma) =
            cdef::strengths_from_q(f32::from(q), self.kind == FrameKind::Key);
        let params = CdefParams {
            damping_minus_3: (self.frame_q_idx >> 6) as u8,
            y_pri: self.grids.cdef_memory.luma.0,
            y_sec: self.grids.cdef_memory.luma.1,
            uv_pri: chroma.0,
            uv_sec: chroma.1,
        };
        (params, luma_model)
    }

    /// The memory this frame's luma candidate is compared with
    /// ([`CdefMemory::previous_candidate`]): its temporal layer's.
    fn cdef_memory_layer(&self) -> usize {
        usize::from(self.references.position.layer)
    }

    /// Begin this frame's CDEF band by band when its strengths need no
    /// search of the whole picture ([`Self::cdef_needs_frame_search`]):
    /// a per-superblock frame's luma search or cached selection, or one
    /// fixed strength. `recon` is read only for the chroma strength search,
    /// which runs at frame end. `planes`: the planes the pass filters.
    pub(super) fn band_cdef(
        &mut self,
        source: &mut SourceFetch<'_>,
        recon: &Picture,
        planes: FilteredPlanes,
    ) -> Option<CdefPass> {
        if self.cdef_needs_frame_search() {
            return None;
        }
        let (mut params, luma_model) = self.cdef_model();
        let chroma = (params.uv_pri, params.uv_sec);
        let row_step = self.frame_params().cdef_search_row_step.round() as usize;
        if !self.cdef_frame.per_superblock {
            let bands = BandCdef::new(
                recon,
                &mut self.grids.cdef_map,
                (params, planes),
                LumaChoice::Fixed,
                &mut self.cdef_scratch,
            );
            return Some(CdefPass {
                bands,
                candidate: None,
            });
        }
        let strong_enabled = self.frame_params().cdef_local_strong_luma >= 0.5;
        let noise_limit = self.frame_params().cdef_local_noise_full_search_sigma;
        let strong = strong_enabled
            && self.kind == FrameKind::Inter
            && (noise_limit <= 0.0 || self.noise_sigma < noise_limit);
        let candidate = if strong {
            self.strong_luma_candidate(luma_model)
        } else {
            luma_model
        };
        (params.y_pri, params.y_sec) = candidate;
        // A frame that reuses (`CdefEffort::Reuse`: a disposable or repeat
        // frame) takes the cached selection with its own candidate, even
        // where the candidate moved with its quantizer; it searches only
        // where nothing is cached yet (`cdef_frame_choice`).
        let reuse = self.filter_effort.cdef == CdefEffort::Reuse;
        let must_search = self.cdef_frame.search
            || (!reuse
                && ((strong_enabled && !strong)
                    || self.grids.cdef_memory.previous_candidate[self.cdef_memory_layer()]
                        != Some(candidate)));
        (params.uv_pri, params.uv_sec) =
            self.chroma_strength(source, recon, params, chroma, must_search);
        let luma = if must_search {
            LumaChoice::Search { row_step }
        } else {
            LumaChoice::Selected(self.grids.cdef_memory.cached_selection.clone())
        };
        let bands = BandCdef::new(
            recon,
            &mut self.grids.cdef_map,
            (params, planes),
            luma,
            &mut self.cdef_scratch,
        );
        Some(CdefPass {
            bands,
            candidate: Some(candidate),
        })
    }

    /// Record a band-by-band CDEF once its last band is filtered: the
    /// frame's strength sets and `cdef_idx` syntax, and what later frames
    /// reuse.
    /// A reusing frame (`CdefEffort::Reuse`) chose nothing new: it leaves
    /// the memory (candidate and selection) as the last search left it.
    fn finish_band_cdef(&mut self, pass: CdefPass) {
        let reuse = self.filter_effort.cdef == CdefEffort::Reuse;
        if let Some(candidate) = pass.candidate.filter(|_| !reuse) {
            let layer = self.cdef_memory_layer();
            self.grids.cdef_memory.previous_candidate[layer] = Some(candidate);
        }
        let params = pass.bands.params();
        match pass.bands.finish() {
            BandLuma::Fixed => self.cdef = CdefStrengthSets::one(params),
            BandLuma::Selected(selected) => {
                if !reuse {
                    self.record_cdef_selection(&selected, false);
                }
                self.finish_cdef_indices(params, &selected);
            }
            BandLuma::Searched(choices) => {
                self.record_cdef_selection(&choices.selected, true);
                self.finish_cdef_indices(params, &choices.selected);
            }
        }
    }

    /// Choose and apply this frame's CDEF strengths on the whole deblocked
    /// picture (the in-loop filter), at frame end.
    pub(super) fn apply_cdef(&mut self, source: &mut SourceFetch<'_>, recon: &mut Picture) {
        let planes = self.cdef_planes();
        if let Some(mut pass) = self.band_cdef(source, recon, planes) {
            // A picture nothing reads is filtered only for the luma search.
            let bands = if planes == FilteredPlanes::LumaOnly && !pass.searches() {
                0
            } else {
                self.grids.cdef_map.bands()
            };
            for band in 0..bands {
                pass.filter_band(
                    &self.dsp,
                    (&mut *source, recon),
                    &self.grids.cdef_map,
                    band,
                    &mut self.cdef_scratch,
                );
            }
            self.finish_band_cdef(pass);
            return;
        }
        let (mut params, luma_model) = self.cdef_model();
        let key_sets = self
            .key_cdef_sets()
            .filter(|_| self.cdef_frame.per_superblock);
        if let Some(max_sets) = key_sets {
            // A key frame takes the model's luma strength (no strong
            // candidate) as the search's start.
            (params.y_pri, params.y_sec) = luma_model;
            self.key_cdef(source, recon, params, max_sets);
            return;
        }
        let found = cdef::choose_luma(
            &self.dsp,
            source,
            recon,
            &self.grids.cdef_map,
            params,
            luma_model,
            self.frame_params().cdef_search_row_step.round() as usize,
            &mut self.cdef_input,
        );
        self.grids.cdef_memory.luma = found.strength;
        (params.y_pri, params.y_sec) = found.strength;
        cdef::apply_with_source(
            &self.dsp,
            recon,
            &self.grids.cdef_map,
            params,
            Some(&found),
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
        let sets = self.frame_params().cdef_key_sets.round() as usize;
        (self.kind == FrameKind::Key && self.random.is_none() && sets >= 2).then_some(sets)
    }

    /// The multi-set CDEF search of a key frame ([`cdef::search_sets`]),
    /// from the quantiser model's strengths in `params`; its luma choices
    /// (luma filtered or not, per filter block) are what the next frames
    /// may reuse.
    fn key_cdef(
        &mut self,
        source: &mut SourceFetch<'_>,
        recon: &mut Picture,
        params: CdefParams,
        max_sets: usize,
    ) {
        let search = cdef::SetSearch {
            max_sets,
            row_period: self.frame_params().cdef_search_row_step.round() as usize,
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
        source: &mut SourceFetch<'_>,
        recon: &Picture,
        params: CdefParams,
        model: (u8, u8),
        searched_frame: bool,
    ) -> (u8, u8) {
        let primary = self.frame_params().cdef_uv_search_primary.round() as u8;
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
                self.frame_params().cdef_search_row_step.round() as usize,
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
            || (self.frame_params().cdef_per_superblock >= 0.5
                && (model != (0, 0)
                    || (self.frame_params().cdef_local_strong_luma >= 0.5
                        && self.kind == FrameKind::Inter)));
        let local_period = self.frame_params().cdef_local_search_period.round() as u64;
        let noise_limit = self.frame_params().cdef_local_noise_full_search_sigma;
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
