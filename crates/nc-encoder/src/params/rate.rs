//! Rate control's parameters (`rate.*`).

param_group! {
    /// Frame-level quantizer policy shared by fixed QP and rate control
    /// (`qp_cadence.rs`, `rate_control.rs`).
    pub struct RateParams ("rate") {
        cadence_period: 4.0, [1.0, 16.0],
            "pseudo-layer period (SVT flat IPP uses 4); 1 codes every P frame at the same quantizer",
        cadence_base_boost: 3.0, [0.0, 12.0],
            "QP units finer on every period-th P frame: higher refines inherited background more but spends more there",
        cadence_startup_period: 0.0, [0.0, 16.0],
            "pseudo-layer period of the first `rate.cadence_startup_frames` after a key (0 = `rate.cadence_period` throughout): a deeper start-up cadence refines what the frames after a key inherit, the ordinary period keeps long static scenes from spending most bits on rare base frames",
        cadence_startup_base_boost: 0.0, [0.0, 12.0],
            "with `rate.cadence_startup_period`, QP units finer on its base frames (0 = `rate.cadence_base_boost`)",
        cadence_startup_frames: 100.0, [0.0, 3600.0],
            "with `rate.cadence_startup_period`, frames after a key it covers (rounded up to its next base frame)",
        cadence_motion_gate: 0.0, [0.0, 1.0],
            "1 also gives the full cadence to frames with little camera motion and a low compensable share (clean low-motion scenes whose still-block share is low, e.g. conference); 0 scales it by the still share alone",
        cadence_max_camera_motion: 2.0, [0.0, 16.0],
            "motion gate: camera motion (luma samples per frame) at which it stops adding strength (full below 75% of it): higher keeps the cadence under more camera motion",
        cadence_max_compensable: 0.68, [0.0, 1.0],
            "motion gate: compensable share of the frame difference at which it stops adding strength (full below 75% of it): higher keeps the cadence on more compensable motion",
        cadence_leaf_penalty: 1.0, [0.0, 6.0],
            "QP units coarser on odd-position P frames: higher saves bits on frames nothing at base level refers back to",
        first_key_boost_scale: 2.5, [1.0, 8.0],
            "rate control: first key budget multiple of the normal key budget: higher codes the picture every later frame inherits finer, at more start-up debt",
        first_key_lookahead: 0.0, [0.0, 2.0],
            "rate control: when the caller hands over the second frame before the first (`Encoder::look_ahead`) and it shows camera motion, the first key takes at most this many buffers of bits (0 = the backend's value): lower starts moving scenes coarser and spends the bits on the frames that follow",
        first_key_lookahead_off: 0.0, [0.0, 1.0],
            "1 turns the start-up lookahead's first-key cap off whatever the backend's value",
        first_key_full_motion: 0.0, [0.0, 16.0],
            "camera motion (luma samples per frame) at which the start-up lookahead's first-key cap takes its whole value: from 1 sample per frame up to it the cap eases down from `rate.key_cap_buffer` (one buffer when that is off); at most 1 (0 = today) switches the whole cap on at 1 sample per frame",
        first_key_fixed_camera: 0.0, [0.0, 1.0],
            "how far a fixed camera (the start-up lookahead's share of unchanged blocks above 0.8) lifts the first-key cap back towards `rate.key_cap_buffer`, whatever the motion fit reads: 1 lifts it wholly on a fully unchanged picture, 0 ignores the share",
        first_key_model: 0.0, [0.0, 2.0],
            "1 predicts the first key frame's bits from frame-0 luma energy histograms (deadzone survival curve, calibrated per codec) instead of `bootstrap_step` and clamps to `rate.first_key_room_aim` of `strict_room`; 2 keeps `bootstrap_step` and clamps only first keys predicted to pass `rate.first_key_trigger` of `strict_room` (overflow guard; 0 = off)",
        first_key_room_aim: 0.92, [0.5, 1.0],
            "with `rate.first_key_model`, share of the first key's strict buffer room (`strict_room`) the predicted size aims at when clamping on the first coding",
        first_key_trigger: 1.10, [0.5, 2.0],
            "with `rate.first_key_model=2`, multiple of `strict_room` the predicted first-key size must exceed before the overflow guard clamps the quantizer (avoids false positives on keys that already fit)",
        startup_lookahead: 1.0, [0.0, 1.0],
            "1 lets the encoder ask for the second source frame before coding the first (`Encoder::wants_look_ahead`: the first key's rate-control cap and the fixed-QP moving-camera offset read it); 0 asks for none in any codec or rate mode, so the first frame is coded as soon as it arrives (benchmarks against encoders run without lookahead)",
        // 0.8, chosen under the 1.0 re-code ceiling (`rate.recode_overflow`,
        // now 1.15; 1.0 is `RateControlConfig::strict_buffer`): the key's
        // share of the buffer is ours. rc_oracle, medium, draw 2026-11-21 quick (24 clips
        // x 4 rungs, 150 f), J against 0.6.0 (cap off, ceiling 1.4) for cap
        // 0.30 / 0.60 / 0.80 / 1.0 / off: AV1 +4.35 / +1.74 / +1.53 / +1.52
        // / +1.61 %, HEVC +5.03 / +1.75 / +1.39 / +1.36 / +1.45, H.264 +4.71
        // / +2.17 / +1.90 / +1.92 / +1.93. Past 0.8 nothing gains and AV1
        // passes one buffer (peak 1.02; 0.8: 1.00, 0 of 94 points over;
        // H.264's peak 1.04 is one 10 fps 720p clip at 66-132 kbps whose
        // frames sit at QP 51). docs/handoff/rate-control.md "Buffer as a
        // hard bound (0.6.1)".
        // 1.0 since 2026-11-22 (under the 1.15 ceiling; docs/handoff/
        // rate-control.md "Key distance"): with periodic keys the static,
        // crowd and drone keys sat at the 0.8 cap. nceval.train at both key
        // shares (base df1506a5, each rung's front k), L3 150 f / final check
        // 600-900 f at 1/150 and 1/300: H.264 medium -0.14 / -0.77 %, fast
        // -0.37 / -0.87, faster -0.25 / -0.93; HEVC medium -0.53 / -1.14;
        // VVC medium -0.43 / -0.78, fast -0.07 / -0.97, faster -0.12 / -0.73;
        // AV1 medium -0.15 / -0.72, fast -0.13 / -0.65; VP9 fast -0.25 /
        // -1.14. Ejected on L3 (the first key's cost at 150 f with one key;
        // the final check BETTER on every one, -0.58..-0.79 %) and pinned
        // 0.8 there: HEVC fast and faster, AV1 faster, VP9 medium and
        // faster, AV2 medium, fast and faster; unscreened rungs pinned 0.8;
        // H.264 medium held at 0.8 for `static_recovery` (nc-h264
        // DEFAULT_PARAMS).
        // Long single-key runs (1200 f, 3 clips x 4 rungs): AV1 J -1.10 %,
        // H.264 -1.44 %, peak <= 1.15 buffers, no drift.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_cap_buffer: 1.0, [0.0, 4.0],
            "rate control: most bits any periodic key may take, as a multiple of the buffer (0 = none): lower keeps mid-stream keys from filling the receiver's buffer",
        /// The first key apart (1.0 by default; 0 falls back to `key_cap_buffer`).
        /// Why the first key and not a key-distance term: the first key has no
        /// inter level to plan against, takes the start-up boost
        /// (`rate.first_key_boost_scale`) and `rate.key_cap_frames_first` plus
        /// causal R2 refinement; keeping `key_cap_buffer_first = 1.0` leaves
        /// single-key 150-frame streams unchanged while periodic keys use the
        /// tighter `key_cap_buffer` -> `key_cap_buffer_still` schedule.
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        key_cap_buffer_first: 0.8, [0.0, 4.0],
            "rate control: most bits the stream's first key may take, as a multiple of the buffer (0 = `rate.key_cap_buffer`): lower starts coarser and quicker, apart from the periodic keys' cap",
        // Stillness-adaptive periodic-key cap (600f 1/150+1/300, n=24, --strict-buffer, 2026-11-27):
        // 0.40 -> 1.00 via fixed_camera(still_share) vs flat 1.0: AV1 J -0.29% [-0.76, +0.13],
        // AV2 -0.12% [-0.32, +0.09], HEVC +0.02% [-0.40, +0.43], H.264 +0.15% [-0.25, +0.64],
        // VVC +0.35% [-0.09, +0.78], VP9 +0.42% [+0.12, +0.75] (0 guards on all 6 codecs).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_cap_buffer_still: 0.0, [0.0, 4.0],
            "rate control: periodic-key buffer cap lifted linearly toward this multiple on fixed-camera scenes (`still_share > 0.8`, via `fixed_camera(still_share)`) so static GOPs avoid the two-stage re-quantization tax while moving/talking-head scenes keep the tighter `rate.key_cap_buffer` (0 = off)",
        // Causal R2 first-key refinement (L3 n=98, 150f, --strict-buffer, 2026-11-26):
        // H.264 J -1.15% [-1.40, -0.33], VVC -0.83% [-1.15, -0.27], AV1 -0.50% [-0.84, -0.10]
        // (0 guards); HEVC -0.97% [-1.37, -0.28] (1-clip 10s pulse f=450 1-QP boundary flip).
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        key_cap_frames_first: 12.0, [0.0, 60.0],
            "rate control: most bits the stream's first key may take, in mean frames (0 = off)",
        // The layer ladder anchors the inter level at T0, so a layered
        // stream's key was planned against its finest frame. 1 plans it
        // against the mini-GOP's mean step instead (`level_mean_offset`).
        // AV1 Veryfast + fixed L1T3, final-check vs shipped Veryfast (2026-11-16,
        // 27 clips, keys every 10 s): J +0.67% [+0.26, +1.11], periodic-key
        // pulse -0.86 dB; `pool_crowd_mot_mot17_04` 97k pulse 2.83 -> 0.64 dB.
        // As an engine default it cost Faster (adaptive layers) AV1 J +1.13%
        // [+0.59, +1.72] (worst-1% VMAF +2.64%), H.264 +0.36% [+0.12, +0.64]:
        // over 10 s GOPs their finer keys pay back, so 0 stays the default.
        key_level_mean: 0.0, [0.0, 1.0],
            "rate control: share of the layer ladder's mean offset a layered stream's key is planned against (0: T0's level, its finest frame; 1: the mini-GOP's mean step): higher codes layered keys coarser, closer to their P frames",
        // A key planned at the inter level's quantizer is only as good as
        // the inter frames where both code alike. Where the inter frames
        // reach more at that quantizer (finer-coded base frames, a still
        // scene refining past the last key), the key lands below them. AV1
        // Faster base-only, `pool_static_london_bus_540p` 389k: level 153
        // against Faster's 146, key 0.73 dB below Faster's; with 1, q141 and
        // 0.59 dB above Faster's. Default 1, final-check against 0 (draw
        // 2026-11-16, 600 f, keys every 10 s): AV1 Faster J -0.00% [-0.01,
        // +0.00], london_bus pulse -0.40 dB; H.264 Default +0.00% [+0.00,
        // +0.00]; no guard in either.
        key_quality_match: 1.0, [0.0, 1.0],
            "rate control: share of the way a key's quality requirement moves from the inter level's step toward the step that would bring the last key to the inter frames' running PSNR-Y (6.02 dB per octave of step; in the running unchanged-block share in full, in the rest only finer and bounded by that gain; never coarser than the level) (0 = off); measures the keys' and the last 16 inter frames' distortion where nothing else does; the buffers still bound it",
        // Off by default. Screened with the key RD search's gate
        // (docs/analysis/intra-selection-2026-11-21.md "Rate control"):
        // periodic keys sit at the inter level, so a cheaper-coding key
        // keeps its quantizer and banks nothing.
        key_level_finer: 0.0, [0.0, 6.0],
            "rate control: QP units finer than the quality requirement (the inter level) a key with an inter level is planned at; the buffers still bound it (0 = off): higher invests more in the periodic keys later frames inherit",
        /// `key_level_finer` as a function of the key interval
        /// (`key_interval.rs`): 0 is the constant offset.
        key_level_finer_ln_interval: 0.0, [-4.0, 4.0],
            "rate control: added to `rate.key_level_finer` per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s): positive invests more in keys that more frames predict from (0: constant)",
        /// The key budget as a function of the key interval
        /// (`key_interval.rs`): today's budget repays the key over
        /// `rate.key_repay_seconds` (5 s) whatever the period, so keys every
        /// 150 and every 300 frames get the same budget. 0 is that.
        key_boost_ln_interval: 0.0, [-2.0, 2.0],
            "rate control: the key budget's boost (the first key's and the periodic one) multiplied by (key period / 300 frames) to this power (open-ended GOPs count as 10 s), at least 1 and within the key caps: positive gives keys that more frames predict from a larger budget (0: constant)",
        // The key's room is the physical buffer's, so the run-up keeps it
        // rather than the key borrowing: AV1 Fast base-only on
        // `pool_external_meva_admin_720p_536p` (194k, keys every 300) lost
        // its second key to a 125 kbit inter burst four frames before it
        // (allowance 131 kbit against Fast's 207). Engine default since
        // 2026-11-16 (shared first): final-checks (draw 2026-11-16, 600 f,
        // keys every 10 s) AV1 Default J -0.01% [-0.03, -0.00], H.264
        // Default -0.06% [-0.11, -0.02], no guard; AV1 Fast base-only
        // -2.44% (pulse guard +1.86 dB) -> -2.90% [-3.43, -2.41], no guard.
        key_reserve: 1.0, [0.0, 1.0],
            "rate control: share of a periodic key's room with empty buffers (peak and strict buckets, `key_allowance`) that the inter frames before it keep free: an inter frame may take at most what leaves that room once the frames up to the key have drained, and is re-coded coarser past it (0 = off): higher keeps a burst just before a key from starving it",
        key_repay_seconds: 5.0, [0.1, 60.0],
            "rate control: longest time over which a key's extra bits are repaid by the following P frames (the key period if shorter), and the debit term's horizon (`rate.debit`): lower recovers sooner after a key in long or single-key streams",
        // A still scene's key is referenced for its whole period, so it may
        // be repaid more slowly; a moving one's frames after the key need
        // the bits back soon. Tuner, 720-frame long-horizon clips (H.264
        // Default, repay 7.7-8.1 s for every scene): static J -5.1..-8.0%
        // with worst-1% much better, crowd worst-1% VMAF +8.2..+8.3%.
        key_repay_still_seconds: 0.0, [0.0, 60.0],
            "rate control: the key repay horizon of a still scene (0 = `rate.key_repay_seconds`); each key's horizon blends linearly from `rate.key_repay_seconds` to this as the running share of unchanged blocks rises from `rate.key_repay_still_from` to `rate.key_repay_still_full`; the debit term keeps `rate.key_repay_seconds`: higher repays still scenes' keys more slowly, keeping their quality up for longer",
        key_repay_still_from: 0.5, [0.0, 1.0],
            "rate control, with `rate.key_repay_still_seconds`: share of unchanged 8x8 blocks below which a key repays over `rate.key_repay_seconds`",
        key_repay_still_full: 0.9, [0.0, 1.0],
            "rate control, with `rate.key_repay_still_seconds`: share of unchanged 8x8 blocks from which a key repays over the still horizon",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_keep_loan: 1.0, [0.0, 1.0],
            "rate control: share of the uncapped first key's loan kept scheduled when a first-key cap (`rate.key_cap_frames_first` or `rate.key_cap_buffer_first`) binds, so the bits the cap saves flow to the early inter frames (the refinement frame) instead of being repaid",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_qp: 9.0, [0.0, 18.0],
            "rate control: QP units finer than the first key that the refinement frame (`rate.first_key_refine_frame`) codes its well-predicted blocks at, per block by motion-compensation goodness (0 = off): higher re-sends more of the first key's lost detail",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_frame: 2.0, [1.0, 4.0],
            "rate control, with `rate.first_key_refine_qp`: which inter frame refines the first key (1 = frame 1; 2 = frame 2, after an ordinary frame 1; 3 = split: the surest blocks on frame 1, the remaining consistent ones on frame 2)",
        first_key_refine_cap_ref: 0.0, [0.0, 24.0],
            "rate control, with `rate.first_key_refine_qp` and `rate.key_cap_frames_first`: the first-key cap (mean frames) whose key the refinement makes up to: when the cap is smaller, the refinement goes deeper by the octaves of key bits the cap took (one QP octave per octave of bits; 0 = off): a smaller first key at a smaller loss",
        first_key_refine_from: 0.5, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: per-block MC goodness below which refinement weight is 0",
        first_key_refine_full: 0.85, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: per-block MC goodness at which refinement weight reaches 1",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_mv_shoulder: 1.0, [0.0, 16.0],
            "rate control, with `rate.first_key_refine_qp`: per-block `|mv|` (px) below which no displacement decay is applied",
        first_key_refine_mv_scale: 3.0, [0.0, 32.0],
            "rate control, with `rate.first_key_refine_qp`: exponential decay scale (px) for `|mv|` above shoulder (0 = off)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_cam_shoulder: 1.0, [0.0, 16.0],
            "rate control, with `rate.first_key_refine_qp`: `camera_motion` (px/frame) below which no global decay is applied",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_cam_scale: 2.0, [0.0, 32.0],
            "rate control, with `rate.first_key_refine_qp`: exponential decay scale (px/frame) for `camera_motion` above shoulder (0 = off)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_cold_learn_damp: 0.7, [0.0, 1.0],
            "rate control, with `rate.key_cap_frames_first`: damp cold-start inter model `learn()` weight on frames 2..4 when bits overshoot prediction after a capped first key",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_inter_8x8: 1.0, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: when 1, the refinement frame allows 8x8 inter partitions (`planner.inter_min_log2=3`)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_rd_split: 1.0, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: when 1, the refinement frame runs the RD partition search (`planner.rd_split=1`)",
        // The uniform first-key setup (owner, 2026-11-30; docs/handoff/key-frame-size.md).
        first_key_refine_lambda_scale: 0.7, [0.0, 1.0],
            "rate control, with `rate.first_key_refine_qp`: the refinement frame's decision and planner `lambda_scale` are multiplied by this (0 = off)",
        // Upward-only cold-start temporal scaling (L3 n=98, 150f, --strict-buffer, 2026-11-26):
        // H.264 J -0.28% [-0.47, -0.10], AV1 -0.32% [-0.55, -0.13],
        // HEVC -0.24% [-0.43, -0.11], VVC -0.18% [-0.35, -0.03] (0 guards on all 4).
        // Off in every codec (2026-11-29 remediation): the replay's 12-clip dev screens passed it
        // on 32 rungs with 83 % of the gain from one clip (pool_bodycam_knife_drawn_04;
        // docs/analysis/screen-reliability-2026-11-29.md section 8). On 16 fresh dev-pool clips
        // at each codec's medium, taking it out scored (chip mean) AV1 -0.48, AV2 -0.12,
        // H.264 -0.74, VVC -0.53 (HEVC, VP9 below in the remediation doc), the clips within
        // about +-0.6 but one 10 fps dark start at about -12: a heavy-tailed coin flip, not a
        // front gain (docs/analysis/remediation-2026-11-28.md "Wide re-check").
        /// The first key's prior, in bits per pixel at the seed quantizer, in place of the
        /// codec's calibration (`RateModel::bootstrap_bits_per_pixel`, which also seeds
        /// the first inter frame). H.264, HEVC and VVC share one calibration, and capped
        /// HEVC and VVC first keys spend only 72-77 % of their budget against H.264's 88 %
        /// (docs/analysis/key-size-regression-2026-11-30.md): this measures a codec's own.
        first_key_bits_per_pixel: 0.0, [0.0, 1.0],
            "rate control: bits per pixel at the seed quantizer that the first key's plan assumes (0 = the codec's calibration): lower plans the first key finer, closer to its budget where the calibration over-predicts",
        startup_temporal_ref: 0.0, [0.0, 1.0],
            "rate control: when > 0, scale frame-1 inter `bootstrap_step` `reference_bits` upward by `(temporal_hint / spatial_hint / this).clamp(1.0, 4.0)` so high-motion starts do not overshoot",
        // Zero-centered MC-confidence concentration on cadence base frames (L3 n=98,
        // 150f, --strict-buffer, 2026-11-26): HEVC -0.82%, VP9 -0.69%, AV1 -0.45%,
        // AV2 -0.30%, H.264 -0.27%, VVC -0.09% (0 guards on 5/6; HEVC 1-clip 10s pulse).
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        base_mc_aq_qp: 0.0, [0.0, 12.0],
            "rate control: zero-centered per-block MC-confidence QP concentration on cadence base frames (f > 2, 0 = off)",
        // Zero-centered temporal-persistence QP concentration on non-initial keys
        // (2s periodic keys, 180f, --strict-buffer, 2026-11-26): improves quality
        // (+0.004..+0.020 dB) and cuts periodic-key pulse (-0.03..-0.08 dB) across
        // all 6 codecs at ~0% CPU and zero extra key bits.
        // The 11-23 baseline value (2026-11-28): its later adoption is replayed through the front gate.
        key_aq_qp: 0.0, [0.0, 12.0],
            "rate control: zero-centered per-block temporal-persistence QP concentration on non-initial key frames (key && f > 0, 0 = off)",
        loss_aware: 0.0, [0.0, 1.0],
            "rate control: 1 enables loss-aware CBR — tracks packet loss from receiver feedback (or `rate.loss_rate` / `set_packet_loss_rate`), caps key and inter frame sizes for high whole-frame arrival probability, backs off exponentially on consecutive lost keys, and reinvests saved key bits into following inter frames (0 = off)",
        loss_rate: 0.0, [0.0, 0.5],
            "rate control, with `rate.loss_aware`: explicit/initial packet loss fraction (0..0.5; 0 = estimate solely from feedback)",
        loss_key_prob: 0.20, [0.05, 0.95],
            "rate control, with `rate.loss_aware`: target whole-key-frame arrival probability `(1 - p)^N` used to derive the key-frame packet cap",
        loss_inter_prob: 0.10, [0.05, 0.95],
            "rate control, with `rate.loss_aware`: target whole-inter-frame arrival probability `(1 - p)^N` used to derive the inter/recovery frame packet cap",
        loss_min_key_packets: 4.0, [1.0, 16.0],
            "rate control, with `rate.loss_aware`: minimum key-frame packet cap under backoff (1200-byte RTP payloads)",
        loss_refine_frames: 6.0, [0.0, 30.0],
            "rate control, with `rate.loss_aware`: inter frames over which bits saved by loss-capping a key frame are reinvested (0 = off)",
        // The horizon 10 -> 5 s with the debit term: 600-frame long clips
        // (keys every 10 s) AV1 J +0.12% at 5 s, +0.15% at 10 s against
        // the proportional controller; at 150 frames 5 s leaves 3-12 of
        // 50 VAL ladder points over the target, 10 s 40-46.
        debit: 1.0, [0.0, 1.0],
            "rate control: 1 adds the long-term debit term, which repays any spend above the target line (beyond the scheduled key loan) over `rate.key_repay_seconds` and banks at most `rate.debit_credit` of undershoot, so the long-run rate stays at or under the target; 0 corrects the debt proportionally only, as before",
        // 0.25 broke the H.264 layered static_recovery check: a starved
        // key's static half recovers on the undershoot it banks.
        debit_credit: 1.0, [0.0, 2.0],
            "rate control, with `rate.debit`: most buffers of undershoot the debt keeps as credit for later frames: lower holds the rate further under the target after cheap stretches",
        // 600-frame long clips, AV1: 0.01 J +0.12% (static -0.05%),
        // 0.02 J +1.54% (static +4.5%); H.264/HEVC/AV1 points over the
        // target 15-18 -> 3-9 of 20 at 0.01 (worst +1.4%).
        debit_margin: 0.01, [0.0, 0.1],
            "rate control, with `rate.debit`: share of the target the debt line aims under it: higher lands long runs further under the target, at fewer bits",
        window_seconds: 0.0, [0.0, 10.0],
            "rate control: length of the short window no stretch of inter frames may exceed the target over by more than `rate.window_tolerance` (re-coded to fit; 0 = off)",
        window_tolerance: 0.03, [0.0, 2.0],
            "rate control, with `rate.window_seconds`: share of the target a window may exceed it by: lower holds short stretches more accurately, at smaller static refinement bursts",
        window_keys: 0.0, [0.0, 1.0],
            "rate control, with `rate.window_seconds`: 1 also bounds key frames by the window (they then borrow nothing beyond it); 0 exempts a key's window, its excess being a loan repaid on schedule",
        // x264's rate control does the same: its QP may reach 69 for
        // analysis while the coded QP stops at 51, which is how it reaches
        // targets our H.264 overshoots by 70% with every P frame at QP 51.
        // On by default (coordinator, 2026-11-08: a CBR target is a
        // ceiling, landing at 2x it is a rate-control failure whatever BD
        // says); it changes nothing until rate control hits the cap.
        // J_real proxy-4 (H.264, off vs 2): full -0.2%, low +2.4%. 3 octaves:
        // at 2, fast pans still saturated (pan_bdd_00cef86b at 150 kbps:
        // HEVC 191, H.264 172 kbps with every frame at the headroom's end;
        // at 3: 148 and 147).
        lambda_headroom_octaves: 3.0, [0.0, 4.0],
            "rate control may plan this many octaves of step past the codec's largest quantizer: frames stay coded at the largest, the decision lambda grows with the squared step (0 = off): higher reaches lower targets",
        scene_hint_ratio: 1.5, [1.0, 10.0],
            "rate control: a packet far off its prediction resets the rate model only if the frame's complexity hint also changed by this ratio (1 = any miss resets): higher ignores misses on unchanged content",
        // 1.15 (owner, 2026-11-22): about the tighter references' worst
        // points (x265 medium 1.16, SVT-AV1 M12 1.17 buffers at 150 f,
        // docs/analysis/frame-allocation-2026-11-21.md section 5);
        // `RateControlConfig::strict_buffer` (`--strict-buffer`) holds one
        // buffer instead. rc_oracle, medium, draw 2026-11-22 (150 f, 24
        // clips x 4 rungs), J against strict 1.0 at 1.1 / 1.15 / 1.2: AV1
        // -0.92 / -1.08 / -1.36 %, HEVC -0.95 / -1.03 / -0.74, VVC -0.76 /
        // -0.49 / -0.89, VP9 -0.76 / -0.96 / -1.09, AV2 -1.31 / -1.39 /
        // -1.56, H.264 -0.33 / -0.70 / -0.62; 600 f (keys every 10 s, 6
        // clips) at 1.15: -0.26..-1.64. Peak buffer at 1.15: max 1.15,
        // p95 1.11-1.14 (0.6.0's 1.4: p95 1.27-1.39).
        recode_overflow: 1.15, [0.0, 2.0],
            "rate control: codes a frame again, coarser, when it would fill a buffer drained at the target rate (a strict-CBR receiver, 1 s by default) past this multiple of its capacity, for backends that support re-coding (0 = never): 1 keeps the buffer, higher tolerates short overflows and re-codes less",
        // The first exponent: static refinement bursts, which cause most
        // overflows, are steep (VP9 `static_chirla_s000c3_360p` qindex 177 ->
        // 92 took 74 -> 12075 bytes, an exponent near 4); with the model's 1.1
        // the re-code came out 26x smaller than its room (H.264 `static_cam22`
        // frame 4: 52.8 kbit, room 14.9 kbit, QP 44 -> 54, 2.0 kbit).
        recode_fill: 0.9, [0.5, 1.0],
            "rate control: share of the buffer room a re-code aims at, a margin for the slope's error: higher keeps more of a re-coded refinement burst, at more frames re-coded twice",
        recode_first_exponent: 3.0, [1.0, 6.0],
            "rate control: bits-versus-step slope the first re-code of a frame assumes (later ones measure it between the last two codings): higher re-codes less coarse, landing nearer its room on steep static bursts",
        recode_max: 2.0, [1.0, 4.0],
            "rate control: re-codes one frame may spend (rounded): more lands a burst nearer its room, at more codings of it",
        recode_overflow_inter: 0.0, [0.0, 2.0],
            "rate control: the re-code ceiling of inter frames, as a multiple of the buffer (0 = the main re-code ceiling): lower keeps static refinement bursts inside a strict-CBR receiver's buffer, at the refinement they would have bought",
        /// Off by default (`in_frame_rate.rs`).
        in_frame: 0.0, [0.0, 1.0],
            "rate control: steers the block quantizer superblock by superblock while a frame is coded, from its bits so far against a per-row prediction, so a frame that would pass the re-code ceiling lands inside it without a re-code (1 = on; backends with block QP syntax)",
        in_frame_aim: 0.9, [0.5, 1.0],
            "in-frame rate control: share of the re-code room the projected frame must stay under: lower steers earlier, re-codes less, at more frames coded coarser",
        in_frame_max_qp: 12.0, [1.0, 24.0],
            "in-frame rate control: largest block offset it adds, in QP units: higher absorbs larger bursts without a re-code",
        in_frame_step_qp: 1.0, [0.25, 12.0],
            "in-frame rate control: largest change of its offset after one superblock, in QP units: higher reacts faster, at less even quality across the frame",
        in_frame_exponent: 2.0, [1.0, 4.0],
            "in-frame rate control: bits-versus-step slope that turns a projected overshoot into QP units: higher steers more gently",
        in_frame_history: 0.5, [0.0, 1.0],
            "in-frame rate control: weight of the last frame's actual bits per superblock against the analysis' complexity per superblock in the prediction",
        in_frame_windback: 0.0, [0.0, 4.0],
            "in-frame rate control, with `rate.in_frame`: a superblock that takes the projected frame past this multiple of the aim is undone and coded again at the raised offset (0 = never; backends with node trials)",
        /// Off: a key is a planned loan the key cap sizes near its room. With
        /// keys watched, the first screens (AV1 fast, nceval.quick
        /// 2026-11-23) had a 1/300 periodic-key pulse of +0.5..+0.7 dB.
        in_frame_keys: 0.0, [0.0, 1.0],
            "in-frame rate control and early re-codes watch key frames too (1 = on): off leaves keys to the whole-frame re-code",
        in_frame_proactive: 0.0, [0.0, 1.0],
            "in-frame rate control, with `rate.in_frame`: also predicts the frame's size from the last frame of its kind (bits per complexity per superblock) and starts the whole frame evenly coarser where it would pass the aim, superblocks correcting it by at most `rate.in_frame_correct_qp` (1 = on)",
        in_frame_correct_qp: 2.0, [0.0, 12.0],
            "proactive in-frame rate control: how far superblocks may move the frame's starting offset either way, in QP units",
        /// Off by default (`in_frame_rate.rs`).
        recode_early: 0.0, [0.0, 1.0],
            "rate control: stops coding a frame that has spent its re-code room, or projects past `rate.recode_early_margin` rooms, at the end of a superblock and re-codes it whole at once (1 = on; backends that report their bits mid-frame): the re-code's result for less of the discarded coding's time",
        recode_early_share: 0.25, [0.05, 1.0],
            "early re-code: predicted share of the frame coded before a projection may stop it: higher waits for surer projections",
        recode_early_margin: 1.5, [1.0, 4.0],
            "early re-code: multiple of the room a projection must pass to stop the coding: higher stops only clear overflows",
        // On in every codec (2026-11-30, `decision_replay.rs`), with a record room of 32 and an
        // octave limit of 0.5: `--unify` stage 1 at medium (draw 2026-11-30, 15 clips, both
        // chips), mean score [upper bound]: H.264 -0.02 [+0.07], HEVC -0.09 [+0.09], VVC -0.02
        // [+0.14], AV1 +0.05 [+0.20], VP9 -0.09 [+0.04], AV2 -0.14 [+0.01]. VP9 first took it
        // with its uniform first key (IMPROVES, mean -0.41, upper bound +0.17).
        recode_replay: 1.0, [0.0, 1.0],
            "rate control: an overflow re-code keeps the partitions, modes, vectors and references of the frame's previous coding and redoes only the quantizer-dependent coding (1 = on): a re-code for a fraction of a full coding's time",
        // 32: the 164 re-coded frames of 16800 (7 configurations x 16 points, medium) all had
        // room below 21.2 predicted sizes; half the frames record (H.264 log cost +0.57 -> +0.34 %
        // instructions), with the savings and streams of recording every frame.
        recode_replay_record_room: 32.0, [0.0, 1000.0],
            "replayed re-code (`rate.recode_replay`): a frame's first coding records its decisions only when its re-code room is below this many predicted frame sizes (0 = always): lower records fewer frames, and a frame re-coded unrecorded is re-coded in full",
        // 0.5: decisions made for a much finer quantizer cost more at the coarse one (VVC
        // static refinement bursts 7-26 % larger at the same quantizer); static_chirla PSNR BD
        // +1.85 -> -1.06 %, at about half the re-code saving.
        recode_replay_max_octaves: 0.5, [0.0, 4.0],
            "replayed re-code (`rate.recode_replay`): the largest quantizer step jump, in octaves, a re-code replays across; a larger one decides again (0 = any): lower re-decides more re-codes, at their full cost",
        aq_max_offset: 8.0, [1.0, 12.0],
            "variance AQ: largest block offset either way, in QP units: higher allows stronger per-block redistribution",
        aq_strength: 0.0, [0.0, 3.0],
            "variance AQ: QP units per octave of block variance away from the frame mean (0 = off): higher moves more bits from detailed to flat blocks",
        // One codec-independent form: the H.264 QP of the pixel-domain step
        // (0.625 * 2^(QP/6)), mapped per codec by `quality_cap.rs`, so one
        // value is one step in every codec. Equivalents (AV1 and VP9 by
        // their AC quantizer tables): QP 10 = step 2.0 = AV1/VP9 qindex 9;
        // QP 14 = 3.2 = qindex 19; QP 18 = 5.0 = qindex 33; QP 20 = 6.3 =
        // qindex 44; QP 22 = 7.9 = qindex 57; HEVC and VVC QP equal H.264
        // QP. Census of the 2026-11-14 L1 draw (every Default, every rung,
        // 150 f, plus the 600 f long list): no stream reaches QP 10 (42/42
        // sampled points byte-identical with it on); QP 14 binds on one
        // static long-window H.264 point (docs/analysis/static-noise-2026-11-14.md).
        max_quality_qp: 10.0, [0.0, 51.0],
            "rate control quality ceiling: finest quantizer step of any frame, as the H.264 QP of the same pixel-domain step (0 = none): higher stops spending bits sooner on easy content",
        skip_budget: 0.0, [0.0, 1.0],
            "rate control: an inter frame's budget shrinks by this times the share of the picture the noise skip (`decision.noise_skip`) took in the frame before (on a generous stream, see `skip_budget_starved`), and the unspent part is forgiven (0 = off): higher lets still scenes undershoot further",
        skip_budget_starved: 0.3, [0.0, 1.0],
            "the skip-aware budget's strength on a starved stream (0.02 bits per pixel and below; `rate.skip_budget` applies from 0.15 up, log-interpolated between): lower keeps more of a low target",
        skip_budget_floor: 0.1, [0.02, 1.0],
            "the skip-aware budget's smallest scale of an inter frame's budget: higher keeps more bits for the changing part of a mostly still picture",
        noise_floor_scale: 0.0, [0.0, 32.0],
            "rate control quality ceiling: finest pixel-domain quantizer step of any frame, as this multiple of the temporal noise sigma measured on still blocks (0 = none; no floor while too little of the picture is still): higher stops coding sensor noise sooner",
        noise_floor_max_qp: 16.0, [0.0, 51.0],
            "the noise-relative floor's clamp on a generous stream (0.15 bits per pixel and up; log-interpolated to `noise_floor_max_qp_starved`): the coarsest step it may impose, as an H.264 QP: lower keeps more refinement at generous rates",
        noise_floor_max_qp_starved: 30.0, [0.0, 51.0],
            "the noise-relative floor's clamp on a starved stream (0.02 bits per pixel and below), as an H.264 QP",
        quality_floor_cadence: 0.0, [0.0, 1.0],
            "1 lets QP-cadence base frames go finer than the quality floor by their cadence offset (the floor bounds the inter level); 0 clamps every frame at the floor",
        // CBR 240 f single key, PSNR-YUV / VMAF v1 BD vs 0 (lower rate at
        // the same quality wins; the target is a ceiling): static/lowlight
        // set H.264 -5.3/-2.8%, HEVC -16.1/-11.9%, AV1 -11.1/-7.1%
        // (static_otw_homes390 -31..-46%, worst-1% -19..-27%); TRAIN staged
        // proxy-6 neutral (+0.1..-0.6%; moving clips never engage it); VAL
        // H.264 -10.1/-8.4%, HEVC -9.5/-9.2%, AV1 -5.6/-6.6%. Not tuned as a
        // quality lever: the long-GOP check failed. With no bound on the climb,
        // inter frames that inherit their key read as a flat slope at any QP,
        // so the level climbs to the maximum (long_static_chirla_s024c2 1800 f
        // at 150 kbps: 20 kbps, VMAF 92 -> 71). The default 10 is only a
        // backstop against coding noise (owner-approved, 2026-11-14): no
        // benchmark stream reaches it (static-noise census, 588 encodes; every
        // preset of every codec byte-identical on the 2026-11-14 sample).
        min_refinement_gain: 0.0, [0.0, 1.0],
            "rate control quality ceiling: luma PSNR (dB) per finer QP below which inter frames stop getting finer, measured online over the cadence (0 = off): higher underspends sooner on content whose quality has stopped improving",
        // CBR flicker set (3 lowlight, bodycam, crowd, pan; 150 f), J_real
        // vs 1: AV1 -0.1%, H.264 -0.0%, HEVC -0.3%, no guard tripped; mean
        // |dPSNR| -0.03..-0.05 dB (bodycam -0.10..-0.16), bodycam worst-1%
        // -26..-31%. 0.25 reacts too slowly (AV1 J_real +1.1%).
        level_hint_weight: 1.0, [0.02, 1.0],
            "rate control: weight of each inter frame's complexity hint in the running (geometric) mean the inter level is planned from; the frame's own size is still predicted from its own hint (1 = plan from the frame's own hint): lower keeps the level steady through frame-to-frame complexity noise, which the buffer absorbs as fixed QP would",
        level_step_scale: 0.5, [0.05, 2.0],
            "rate control: the per-frame limit on inter-level changes is the codec's step limit times this: lower smooths frame-to-frame quality, higher reacts faster",
        // A fade-in at CBR (H.264 Default, `wm_music_lightning_safety`, 325
        // kbps): the level, held to +2 QP a frame, coded frames the model
        // already priced at 4-15x their budget, filled the buffer to 0.97
        // and starved the next 70 frames at QP 45-55 (PSNR-Y 23-29 dB against
        // HEVC's 31-33); docs/analysis/worst-clip-hunt-2026-11-29.md.
        level_step_overshoot: 0.0, [0.0, 64.0],
            "rate control: an inter frame whose bits at the step-limited level the model predicts at more than this multiple of its budget takes the level it solved for, past `rate.level_step_scale`'s upward limit (0 = off): a fade or a cut coded as an inter frame raises its quantizer at once instead of filling the buffer",
        // A still picture's bits jump 100-500x as its level crosses the
        // quality it holds (`still_level_damping` below), which reads as an
        // overshoot: unguarded, `ucf_crimes_shooting053` (HEVC Default, a
        // fixed CCTV camera) lost +19..+34 % BD-rate to quantizers raised
        // past that cliff.
        level_step_overshoot_max_still: 0.25, [0.0, 1.0],
            "with `rate.level_step_overshoot`: only frames whose unchanged-block share is below this lift the limit (1 = every frame)",
        // A shaking bodycam (`pool_external_antare_intruder_bwc`, H.264
        // Default, 10 fps) has frames the complexity hint prices at 4x+ their
        // budget while motion compensation predicts 86-89 % of their
        // difference: unguarded, they were lifted to QP 58-69 and dropped to
        // 25 bytes (adoption screen 2026-11-29: dJ +20.5 % on the clip). The
        // fade frames it is for are 0-57 % compensable.
        level_step_overshoot_max_compensable: 0.68, [0.0, 1.0],
            "with `rate.level_step_overshoot`: only frames whose compensable share of the frame difference (motion analysis) is below this lift the limit (1 = every frame): motion the search predicts is not a fade",
        // Still-picture perturbation test (8 still / still-ish clips x 3
        // rates, 150 f, single key; 5 near-no-op perturbations each): H.264
        // byte spread 6.0 -> 3.1 % on the still clips, PSNR-Y BD-rate -2.3 %;
        // AV1 byte spread 2.0 -> 1.4 %, PSNR spread 0.047 -> 0.010 dB, BD-rate
        // -2.6 %; the two VC-1K clips (moving people) unchanged. H.264
        // Default final-check (600 f, keys every 10 s, n 33): J -0.24 %
        // [-0.37, +0.08], no guard. After the key fix of 612fda158
        // (final-checks, 600 f, keys every 10 s, n 36, 2026-11-19): VVC
        // Default J -0.65 % [-0.88, -0.43] (drone -4.4 %, static +0.6 %), AV2
        // Default -0.10 % [-0.39, +0.20], AV1 Default +0.00 % [-0.14, +0.15],
        // no guard in any: the shared value there. HEVC Default -0.36 %
        // [-0.59, -0.14] but a real key loss on meva_hospital (key -0.93 dB,
        // whole clip -0.19 dB at 75 kbps): pinned 0, as is every other preset
        // until screened (docs/handoff/rate-control.md "Still-picture chaos").
        still_level_damping: 0.5, [0.0, 1.0],
            "rate control: the per-frame inter-level limit is scaled by 1 - this x the running unchanged-block share: on a still picture frame bits respond to the level only by refining past the quality the picture holds, a cliff the level otherwise crosses at full speed, so the refinement's size (and the stream's trajectory) jumps with tiny perturbations (0 = off)",
        cadence_scale: 0.0, [0.0, 2.0],
            "QP cadence offsets multiplied by this (0 = the backend's own scale): lower gives a gentler cadence",
        cadence_static_scaling: 1.0, [0.0, 1.0],
            "1 scales cadence offsets by the frame's static-block share: higher removes the cadence under camera motion",
        // Fixed-QP TRAIN, staged proxy-6 (150 f) vs 0, PSNR-YUV / VMAF v1 BD:
        // H.264 -2.9% / -2.4%, HEVC -3.7% / -3.7%, AV1 -2.5% / -2.8%; full
        // length single key (4 clips, 240-300 f): H.264 -4.3% / -3.9%, HEVC
        // -5.2% / -5.7%, AV1 -3.4% / -3.7%; every clip gains in every codec.
        // The base frames' finer step raises the rate of a given --qp by
        // 2-12% at matched QP.
        cadence_fixed_qp: 1.0, [0.0, 1.0],
            "1 also applies the cadence at fixed QP; 0 keeps fixed-QP frames flat (the cadence then only shapes rate control)",
        fixed_qp_profile: 0.0, [0.0, 1.0],
            "1 applies the codec's fixed-QP profile (`CodecBackend::FIXED_QP_PARAMS`: its static frame-level pattern for coding without rate control) beneath the caller's settings; the CLI sets it for --qp without --bitrate, a preset may pin 0",
        constant_qp: 0.0, [0.0, 1.0],
            "fixed QP: 1 codes every picture and block at the configured quantizer, as libaom and libvpx are pinned for quantizer-point comparisons (min-q = max-q, AQ off) (`constant_qp.rs`: no cadence, layer ladder, key-frame offset or block offsets, whatever else is set); 0 keeps the codec's fixed-QP pattern",
        // 6 in every codec's Default (the VC-1K phone-call diagnosis,
        // docs/handoff/hevc.md "VC-1K phone video calls"). Fixed QP, matched
        // QP, pool adopt level, J: HEVC -0.8 [-1.4, -0.4] (draw
        // fixedqp-2026-11-18; final level -0.8 [-1.0, -0.5]); draw
        // fixedqp-2026-11-19: AV1 -1.5 [-2.3, -0.9], VP9 -1.9 [-3.5, -0.8],
        // AV2 -1.5 [-2.1, -0.9], VVC -0.8 [-1.2, -0.5], H.264 -0.9
        // [-1.8, -0.3]. CBR streams are unchanged. Every other preset pins 0
        // (not screened).
        fixed_qp_moving_key: 6.0, [0.0, 18.0],
            "fixed QP: QP units coarser a key frame is coded under camera motion (growing from 1 luma sample per frame to `rate.cadence_max_camera_motion`, less as the still-block share passes 0.8: the start-up lookahead's for the first key, the running values of the inter frames for later ones; 0 = off): a moving camera replaces the picture before later frames inherit a fine key",
        fixed_qp_moving_cadence: 0.0, [0.0, 1.0],
            "fixed QP: 1 scales the QP cadence by the still-block share under camera motion (as `rate.fixed_qp_moving_key` measures it) whatever `rate.cadence_static_scaling` says: a fixed-QP profile's full cadence then holds for still cameras only",
        /// The fixed-QP key quantizer as a function of the key interval
        /// (`key_interval.rs`), on top of each backend's key offset (HEVC
        /// and VVC derive theirs from the intra period already,
        /// `key_qp.rs`; H.264, AV1, VP9 and AV2 use a constant). 0 is that.
        fixed_qp_key_ln_interval: 0.0, [-6.0, 6.0],
            "fixed QP: QP units finer a key frame is coded per unit of ln(key period / 300 frames) (open-ended GOPs count as 10 s; not with an explicit key QP offset): positive codes keys that more frames predict from finer (0: constant)",
        key_still_boost: 0.0, [0.0, 18.0],
            "QP units finer a key frame is coded on a fixed camera (scaled by how still the scene is: the running unchanged-block share, or the start-up lookahead's for the first key, from 0.8 to 1), its loan repaid on schedule by the frames after it (0 = off): higher invests more in the picture a still scene's later frames inherit",
        key_hold_still: 0.0, [0.0, 4.0],
            "buffers a periodic key of a still scene (running unchanged-block share at least `rate.key_repay_still_from`) may take whatever the debt, planned at the quality the inter frames hold rather than by its repay phase or the debt correction (0 = off): the frames after it repay it",
        period_ceiling: 0.0, [0.0, 1.0],
            "1 holds the target as a ceiling over every key period: an inter frame may take at most what the rest of the period can repay of the stream's spend above the target line (`period_ledger.rs`), and is re-coded coarser past it; 0 corrects debt through budgets only",
        // 0 since 2026-11-20 (docs/handoff/rate-control.md "The still boost on
        // short key periods"): 2 s keys, 600 f, 12 pool clips, BD PSNR-YUV
        // -0.28 (HEVC) .. -0.97 % (AV1) in every Default, worst-1 % frames
        // -1.0 .. -3.3 %, pulse within +-0.07 dB; keys every 10 s unchanged.
        period_key_saving: 0.0, [0.0, 1.0],
            "with `rate.period_ceiling`, 1 also saves in each key period for the key that starts the next one (the last key's size times how still the scene is) when the next period repays that key's whole loan (a key period no longer than the repay horizon); 0 leaves such a key to its loan alone (longer periods always save)",
        // The quiet second before a scheduled key, scaled by how the inter
        // frames stand against the last key (`KeyQuality::quiet_strength`).
        // Was H.264 and HEVC Default (600 f, keys every 10 s: J -0.89% and
        // -1.26%, static -3.0% / -4.4%) and AV1 Fast (86d268d54: J -0.67%,
        // pulse -0.24 dB; the f-c3 starved key 25.0 -> 30.4 dB); the engine
        // default since 2026-11-16 (shared first). Final-checks against
        // 86d268d54 (600 f, keys every 10 s, draw 2026-11-16), no guard in
        // any: AV1 Default J -0.13% [-0.42, +0.16], VP9 -0.14% [-0.38,
        // +0.07], VVC -0.24% [-0.49, -0.02], AV2 -0.32% [-0.57, -0.10],
        // HEVC Fast -0.47% [-0.84, -0.08]; periodic-key pulse -0.16 to
        // -0.35 dB. The fast rungs of VP9, VVC and AV2 and AV1's layered
        // fast rungs pin it off.
        prekey_quiet: 1.0, [0.0, 10.0],
            "seconds before a scheduled periodic key in which inter frames get no cadence base boost and hold still blocks at the quality they have (`ReuseTerm::hold_still`; 0 = off): whatever they refined there the key codes again",
        refine_cost: 0.0, [0.0, 2.0],
            "share of an intra coding a still picture's refinement is priced at (`still_refine.rs`: the last key's cost scale between the held quality's step and the frame's); an inter frame is kept from refining past what the strict buffer's room can take (0 = off, the role models alone)",
    }
}
