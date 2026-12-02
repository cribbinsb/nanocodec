//! Pre-analysis parameters: motion analysis (`analysis.*`), stillness
//! (`still.*`) and persistence (`persist.*`).

use nc_analysis::linear_threshold::{LinearThreshold, flag_feature, log_lambda_feature};

param_group! {
    /// Source motion search (`nc_analysis::motion`, SVT M12's HME + full-pel
    /// window). The defaults are SVT's search; codecs that only use small
    /// block vectors may run a lighter one (`CodecBackend::DEFAULT_PARAMS`).
    pub struct AnalysisParams ("analysis") {
        window_half_width: 4.0, [1.0, 4.0],
            "full-pel window half-width (x in -w..=w-1 around the HME result): lower is faster, worse vectors",
        window_half_height: 1.0, [0.0, 1.0],
            "full-pel window half-height (y in -h..=h): lower is faster, worse vectors",
        hme_level1: 1.0, [0.0, 1.0],
            "1 refines the quarter-resolution HME vector at half resolution before the full-pel window; 0 is faster",
        mixed_motion: 1.0, [0.0, 1.0],
            "1 adds full-pel positions for superblocks with mixed motion (crowds); 0 is faster",
        // On from each codec's medium to its slow end; the fast rungs pin 0
        // (docs/handoff/hierarchical-p.md "Quadrant search"). Local screens
        // (draw 2026-12-02, 62 clips, PC timed; HEVC, VP9 and AV2 with the
        // analysis on the reconstruction on both sides), score = dJ + k dCPU:
        // H.264 medium -0.48 [-0.72, -0.24] (dJ -0.83 %, CPU +1.60 %), slower
        // -0.47; AV1 medium -0.46, slower -0.41; VP9 medium -0.23, slower
        // -0.42; AV2 medium -0.37, slower -0.41; HEVC medium -0.31 [-0.50,
        // -0.13], veryslow -0.32 [-0.46, -0.18]: all IMPROVE. H.264 fast does
        // not (+0.06 [-0.38, +0.48]: dJ -0.83 % for CPU +3.22 %), nor
        // veryfast (-0.24 [-0.79, +0.36]). VVC keeps 0 (its DEFAULT_PARAMS).
        quadrant_min_sad_per_pixel: 4.0, [0.0, 64.0],
            "each 32x32 quadrant of a searched superblock whose best SAD per pixel after the full-pel window is at least this searches its own vector at half resolution (±16 x ±8 luma), tried as an extra full-pel position (0 = off; needs `hme_level1`): finds movers over part of a superblock, at more motion search",
        // Speed levers for the Fast preset search (engine-cpu, 2026-11-09);
        // defaults are the unchanged search. Measured P-frame instructions
        // (callgrind, crowd_mot17_09 720p, AV1 q180, analysis 8.76M of 104.3M):
        // HME range 8x2 -0.98% (analysis -0.82M); window exit 3 -0.36%;
        // zz gates 2/3/4 -1.11%; level-1 variance gate 1000: no change on
        // crowd (its mean variance is below 1000). For comparison, the
        // existing levers (HEVC QP 36): window 8x3 -> 2x1 -2.3%, level 1 off
        // -0.13%, mixed motion off -0.23%. Quality: docs/handoff/engine-cpu.md.
        window_exit_sad_per_pixel: 0.0, [0.0, 8.0],
            "full-pel window stops after its centre when the 64x64 SAD per pixel there is below this (0 = never): higher is faster, worse vectors",
        window_exit_shift_bias: 0.0, [-4.0, 4.0],
            "linear shift added to `window_exit_sad_per_pixel` (all 0 is the fixed exit)",
        window_exit_shift_nonbase: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` for non-base frames (frame role)",
        window_exit_shift_lambda: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` per (ln(λ) - 3.5) / 4",
        window_exit_shift_noise: 0.0, [-4.0, 4.0],
            "linear shift on `window_exit_sad_per_pixel` per `noise_sigma` / 5",
        hme_range_x: 16.0, [1.0, 16.0],
            "HME window half-width in quarter-resolution samples (x4 luma): lower is faster, misses fast motion until it is seeded",
        hme_range_y: 4.0, [0.0, 4.0],
            "HME window half-height in quarter-resolution samples (x4 luma): lower is faster, misses vertical motion until it is seeded",
        hme_level1_max_variance: 0.0, [0.0, 10000.0],
            "HME level 1 only on frames whose mean 8x8 luma variance is below this (0 = every frame; SVT M12 uses 1000): lower is faster",
        static_sad_per_pixel: nc_analysis::motion::STATIC_SAD_PER_PIXEL, [0.0, 4.0],
            "superblocks whose zero-vector SAD per pixel is below this are static (no search): higher is faster",
        one_position_sad_per_pixel: nc_analysis::motion::ONE_POSITION_SAD_PER_PIXEL, [0.0, 6.0],
            "below this zero-vector SAD per pixel the full-pel search is the zero vector alone: higher is faster",
        skip_hme_sad_per_pixel: nc_analysis::motion::SKIP_HME_SAD_PER_PIXEL, [0.0, 8.0],
            "below this zero-vector SAD per pixel HME is skipped and the window centres on zero: higher is faster",
        zero_gate_shift_bias: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates (`scale = (1 + shift).max(0)`; all 0 is the fixed gates)",
        zero_gate_shift_nonbase: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates for non-base frames (frame role)",
        zero_gate_shift_lambda: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per (ln(λ) - 3.5) / 4",
        zero_gate_shift_noise: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per `noise_sigma` / 5",
        zero_gate_shift_neighbour_mv: 0.0, [-1.0, 2.0],
            "linear scale shift on the three zero-vector motion gates per moving-neighbour SB fraction [0, 1]",
        /// The zero-gate network's terms (`nc_analysis::gate_net`), added to
        /// the zero gates' scale shift: `Σ net_h{j} · h_j − net_weight · value`,
        /// its last hidden activations (in [0, 1]) and its predicted log gain of
        /// the full search per pixel. All 0: the network is not run. Tuned on
        /// encodes; the hidden layers are fitted offline.
        zero_gate_net_weight: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of minus the zero-gate network's predicted log gain of the full search (all net terms 0: the network is off)",
        zero_gate_net_h0: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 0 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h1: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 1 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h2: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 2 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h3: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 3 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h4: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 4 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h5: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 5 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h6: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 6 (in [0, 1]; all net terms 0: the network is off)",
        zero_gate_net_h7: 0.0, [-4.0, 4.0],
            "scale shift on the three zero-vector motion gates per unit of the zero-gate network's last hidden activation 7 (in [0, 1]; all net terms 0: the network is off)",
        // Below 8: the noise-relative cells (worst moving 8x8 block, scene-sanity
        // 2026-11-22). nceval.train against 64 (base 05225aed19dd, draw 2026-11-22),
        // L3 / final check J: HEVC medium -0.06 / -0.36, slower -0.24 / -0.01;
        // VVC medium -0.27 / -0.10, slow -0.10 / +0.20, slower -0.08 / -0.50;
        // AV1 medium -0.41 / -0.40, slow -0.11 / -0.48, slower -0.42 / -0.49;
        // VP9 medium -0.10 / -0.73, slow -0.09 / +0.07; AV2 medium +0.06 / -0.53,
        // slow -0.41 / -0.31, slower -0.36 / +0.12 %. Cycles +0.5..+3.0 %. The
        // demo's small-movers scene: BD-J -7.5 (HEVC, VVC) to -10.5 % (AV1).
        // Rungs not screened (and HEVC slow, L3 +0.33 %) pin 64.
        zero_gate_cell: 0.0, [0.0, 64.0],
            "what the three zero-vector gates judge (`motion.rs` step 1): 64 the superblock's average zero-vector SAD per pixel, 8 or 16 its worst cell of that side, below 8 its worst 8x8 block among those pre-analysis' noise-relative test finds moving: the cells see a small mover the superblock average hides, at more motion search",
        // A disposable-frame lever (`nonbase.analysis.hme_from_seed` with
        // `decision.nonbase_disposable_only`): such a frame then builds no
        // pyramid either. Measured in docs/handoff/h264-faster.md.
        hme_from_seed: 0.0, [0.0, 1.0],
            "1 centres the full-pel window on the previous frame's HME vectors rescaled to this frame's distance instead of a new HME search (frames nothing references then build no pyramid): faster, misses changes of motion",
        // Speed lever (`nc_analysis::motion::ZeroSads`):
        // skips re-reading both frames for the zero-vector SADs, whose
        // values become exact instead of even-row estimates. Measured in
        // docs/handoff/lean-preanalysis.md.
        // Speed levers (`nc_analysis::preanalysis` "Even rows",
        // `nc_analysis::pyramid::Downsample`): each halves the luma rows its
        // pass reads; the pre-analysis pass is memory-bound on the
        // Cortex-A78. Measured in docs/handoff/lean-preanalysis.md.
        // The frame-level scalars read before coding (scene cut, rate
        // complexity, noise estimate, global motion, motion shares, still and
        // static shares, hold/repeat detection, skip-intra mean distance)
        // read every n-th superblock row (`nc_analysis::RowSample`), the
        // up-front pass a row-pipelined analysis would run.
        frame_sample_rows: 1.0, [1.0, 8.0],
            "frame-level scalars read every n-th superblock row (1 = whole frame): fewer rows is a smaller up-front pass, noisier scalars",
        preanalysis_rows: 0.0, [0.0, 1.0],
            "1 takes pre-analysis' statistics (moments, change against the previous frame, chroma) from even rows only, scaled: faster, noisier statistics",
        pyramid_downsample: 0.0, [0.0, 2.0],
            "half-resolution search level: 0 2x2 box means, 1 even rows with horizontal pair means, 2 even rows and columns (decimated): higher reads fewer rows, aliases more",
        // The analysis-on-reconstruction programme
        // (`feature/recon-simple`): off until measured. Its two steps are on
        // by default, at the values AV1 medium adopted it with, so no codec
        // runs `recon_reference` without them: without the reference error,
        // layer propagation and the first-key refinement read every still
        // block's coding error as motion (fast loop, 12 DEV clips, medium,
        // 2026-12-02: VVC dJ +6.2 % with both steps 0, +0.39 % with them;
        // AV2 +5.2 % against +0.75 %).
        recon_reference: 0.0, [0.0, 1.0],
            "1 matches pre-analysis and motion search against the encoder's reconstructed reference instead of the previous source frame (`nc_analysis::ReferenceSource`): no source ring; the noise estimates read the source's own change, sampled rows against the input before",
        recon_error_step: 0.10, [0.0, 1.0],
            "with `recon_reference`: the coding error a reference is expected to carry, per sample, as this times the last key or high-quality frame's quantizer step: the per-block readers fitted on source matches (first-key refinement, base MC concentration, persistence) read best-match SADs against the reconstruction less it (0 = none)",
        recon_static_step: 0.15, [0.0, 2.0],
            "with `recon_reference`: a block whose change against the reconstruction is under this times the last frame's quantizer step (SAD per pixel) counts as static (0 = the noise-relative limit alone)",
        zero_sads_from_pre: 0.0, [0.0, 1.0],
            "1 takes the motion search's zero-vector SADs (zz gates, static and one-position SB grids) from pre-analysis' exact 8x8 SADs instead of measuring them again: faster",
    }
}

param_group! {
    /// The stillness detector (`nc_analysis::still`) the static-content
    /// levers read (`decision.static_zero_vector`,
    /// `layers.adaptive_min_still`). It changes nothing on its own.
    /// Classifier measurements against a long-horizon oracle (TRAIN, 150
    /// frames; `docs/handoff/static-detect.md`): per-frame pre-analysis
    /// static (run 1, guard 0) has precision 0.45 (crowd 0.31), run 8 with
    /// guard 1 0.82 (crowd 0.56, static 0.97) at recall 0.80.
    pub struct StillParams ("still") {
        min_run: nc_analysis::still::DEFAULT_MIN_RUN as f32, [1.0, 32.0],
            "consecutive static frames before a block counts as still: higher is stricter",
        guard: nc_analysis::still::DEFAULT_GUARD as f32, [0.0, 3.0],
            "radius in 8x8 blocks that must also be static this frame: higher keeps further from motion",
    }
}

impl StillParams {
    /// The analysis crate's stillness configuration for these values.
    #[must_use]
    pub fn still_config(&self) -> nc_analysis::still::StillConfig {
        nc_analysis::still::StillConfig {
            min_run: self.min_run.round().clamp(1.0, f32::from(u8::MAX)) as u8,
            guard: self.guard.round().clamp(0.0, f32::from(u8::MAX)) as u8,
        }
    }
}

param_group! {
    /// The persistence term of block AQ (`persistence.rs`, `aq.rs`): finer
    /// quantizers where past frames predict a block well, so it is coded
    /// well once and then copied, coarser where nothing predicts it. Only
    /// backends with block-level QP use it; rate control budgets the
    /// offsets with the variance term's.
    pub struct PersistParams ("persist") {
        strength: 0.0, [0.0, 3.0],
            "QP units per octave of a block's average motion-search error away from the frame's mean (0 = off): higher moves more bits from unpredictable to predictable blocks",
        reuse: 1.0, [0.0, 1.0],
            "1 quantizes still blocks at the step their measured reuse warrants (lambda / (1 + reuse)) whenever their reconstruction is worse than that step delivers (`reuse.rs`): 0 is off",
        // Found by `static_recovery` with a stronger cadence
        // (`structure.inherited_depth`): the frame after a key is a cadence
        // leaf, and the one refinement of a starved key's still half landed
        // coarser by the leaf's offset (AV1: recovered 46.9 dB against an
        // undisturbed 49.0; 48.4 with the static-scaled cadence).
        /// 2 since rc-key-budget (2026-11-21; final-check per codec and preset
        /// in docs/handoff/rate-control.md "Reuse offsets on keys"); the SVC
        /// presets pin 1: `ReuseTerm::key_cells`.
        /// H.264, HEVC, AV1 and VP9 Default set 0 (2026-11-27, their
        /// `DEFAULT_PARAMS`); AV2 and VVC keep 2: the same final check read
        /// AV2 +0.20% [+0.02, +0.39] and VVC +0.32% [+0.14, +0.53] with 0.
        reuse_keys: 2.0, [0.0, 2.0],
            "the reuse term on keys: 1 codes each still block at the step that keeps its quality (planned against the inter level), 0 codes keys at their own quantizer, 2 does the first unless rate control's allowance bounds the key (its bits are fixed, so the offsets would coarsen the rest)",
        reuse_level_price: 0.0, [0.0, 1.0],
            "1 prices a still block's refinement against the inter level on every frame: on a frame the QP cadence codes coarser (a leaf) the block gets that much more offset, so a recovery does not depend on the role of the frame it falls on; 0 prices it against the frame's own quantizer",
        memory: 0.75, [0.0, 0.95],
            "weight of the history in each block's moving-average motion error, per frame: higher reacts slower and flickers less",
    }
}

impl AnalysisParams {
    /// Which superblock rows the frame-level scalars read.
    #[must_use]
    pub fn frame_sample(&self) -> nc_analysis::RowSample {
        nc_analysis::RowSample::every(self.frame_sample_rows.round() as usize)
    }

    /// Which rows pre-analysis' statistics read.
    #[must_use]
    pub fn stat_rows(&self) -> nc_analysis::preanalysis::StatRows {
        if self.preanalysis_rows >= 0.5 {
            nc_analysis::preanalysis::StatRows::Even
        } else {
            nc_analysis::preanalysis::StatRows::All
        }
    }

    /// What the analysis matches each frame against.
    #[must_use]
    pub fn reference_source(&self) -> nc_analysis::ReferenceSource {
        if self.recon_reference >= 0.5 {
            nc_analysis::ReferenceSource::Reconstruction
        } else {
            nc_analysis::ReferenceSource::Source
        }
    }

    /// How the pyramid's half level is made.
    #[must_use]
    pub fn downsample(&self) -> nc_analysis::pyramid::Downsample {
        match self.pyramid_downsample.round() as u8 {
            0 => nc_analysis::pyramid::Downsample::Filtered,
            1 => nc_analysis::pyramid::Downsample::EvenRowsMean,
            _ => nc_analysis::pyramid::Downsample::Decimated,
        }
    }

    /// The analysis crate's search configuration for these values.
    #[must_use]
    pub fn search_config(&self) -> nc_analysis::motion::SearchConfig {
        nc_analysis::motion::SearchConfig {
            window_half_width: self.window_half_width.round() as i16,
            window_half_height: self.window_half_height.round() as i16,
            window_exit_sad_per_pixel: self.window_exit_sad_per_pixel,
            hme_range_x: self.hme_range_x.round() as i16,
            hme_range_y: self.hme_range_y.round() as i16,
            hme_level1: self.hme_level1 >= 0.5,
            hme_level1_max_variance: if self.hme_level1_max_variance > 0.0 {
                self.hme_level1_max_variance
            } else {
                f32::INFINITY
            },
            mixed_motion: self.mixed_motion >= 0.5,
            quadrant_min_sad_per_pixel: if self.quadrant_min_sad_per_pixel > 0.0 {
                self.quadrant_min_sad_per_pixel
            } else {
                f32::INFINITY
            },
            hme_from_seed: self.hme_from_seed >= 0.5,
            zero_sads: if self.zero_sads_from_pre >= 0.5 {
                nc_analysis::motion::ZeroSads::PreAnalysis
            } else {
                nc_analysis::motion::ZeroSads::Measured
            },
            gates: nc_analysis::motion::ZeroVectorGates {
                static_per_pixel: self.static_sad_per_pixel,
                one_position_per_pixel: self.one_position_sad_per_pixel,
                skip_hme_per_pixel: self.skip_hme_sad_per_pixel,
                cell: nc_analysis::motion::GateCell::from_side(self.zero_gate_cell),
            },
            // Frame-dependent: set per frame by `with_motion_shifts`.
            zero_gate_shift: None,
            window_exit_shift: None,
            gate_net: nc_analysis::gate_net::GateNetConfig::default(),
        }
        .clamped()
    }

    /// Whether the motion exits carry linear shifts
    /// (`analysis.{zero_gate,window_exit}_shift_*`), which make the search
    /// settings differ from frame to frame.
    #[must_use]
    pub fn has_motion_shifts(&self) -> bool {
        [
            self.zero_gate_shift_bias,
            self.zero_gate_shift_nonbase,
            self.zero_gate_shift_lambda,
            self.zero_gate_shift_noise,
            self.zero_gate_shift_neighbour_mv,
            self.window_exit_shift_bias,
            self.window_exit_shift_nonbase,
            self.window_exit_shift_lambda,
            self.window_exit_shift_noise,
        ]
        .iter()
        .any(|&term| term != 0.0)
            || self.zero_gate_network().is_some()
    }

    /// The zero-gate network's terms (`analysis.zero_gate_net_*`), `None`
    /// while all are 0.
    #[must_use]
    pub fn zero_gate_network(&self) -> Option<nc_analysis::gate_net::ZeroGateNetwork> {
        nc_analysis::gate_net::ZeroGateNetwork::new(
            self.zero_gate_net_weight,
            [
                self.zero_gate_net_h0,
                self.zero_gate_net_h1,
                self.zero_gate_net_h2,
                self.zero_gate_net_h3,
                self.zero_gate_net_h4,
                self.zero_gate_net_h5,
                self.zero_gate_net_h6,
                self.zero_gate_net_h7,
            ],
        )
    }

    /// `search` with the motion exits' linear shifts of a frame: its
    /// constant terms (whether it is a `nonbase` frame, its λ) folded into
    /// each shift's bias, leaving the per-SB features to the search.
    pub fn with_motion_shifts(
        &self,
        search: &mut nc_analysis::motion::SearchConfig,
        nonbase: bool,
        lambda: f32,
    ) {
        let frame = [flag_feature(nonbase), log_lambda_feature(lambda)];
        let frame_bias = |bias: f32, weights: [f32; 2]| {
            LinearThreshold::new(bias, weights).map_or(bias, |shift| shift.at(&frame))
        };
        search.zero_gate_shift = LinearThreshold::new(
            frame_bias(
                self.zero_gate_shift_bias,
                [self.zero_gate_shift_nonbase, self.zero_gate_shift_lambda],
            ),
            [
                self.zero_gate_shift_noise,
                self.zero_gate_shift_neighbour_mv,
            ],
        );
        search.window_exit_shift = LinearThreshold::new(
            frame_bias(
                self.window_exit_shift_bias,
                [
                    self.window_exit_shift_nonbase,
                    self.window_exit_shift_lambda,
                ],
            ),
            [self.window_exit_shift_noise],
        );
        search.gate_net.network = self.zero_gate_network();
        search.gate_net.frame = nc_analysis::gate_net::GateFrame { lambda, nonbase };
    }
}
