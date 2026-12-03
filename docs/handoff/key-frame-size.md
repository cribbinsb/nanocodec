# Key-frame size — persistent summary

**Read this first before any key-frame (first key or periodic key) work. Update it after every
finding, attempt or decision: it is the one place this history is kept** (owner, 2026-11-30:
"I'm very tired of you constantly forgetting"). Detail lives in the linked docs and the ideas
ledger (`cd eval && python3 -m nceval.levers ideas search first key` / `key cap`).

## Owner position

- Large key frames are a defect in themselves: delay, error resilience, buffer use. Being much
  larger than "normal" (as defined by the reference encoders) is arguably a bug (2026-11-29).
- **The first key is the biggest problem**; periodic keys are also a big problem (2026-11-30).
- Changes that make keys smaller may be accepted at up to **+0.3** score (the key-size
  allowance), because their benefits are not measured by the benchmark (2026-11-29).
- Days of earlier work (Opus, Fable, Gemini, learned models) went into this; **that work got the
  first key down a lot without material quality loss** (R2, below). Recover it before inventing.

## Where we stand (measured 2026-11-30, `key-frame-size-vs-references-2026-11-29.md`)

Our sizes over the reference median at the same clip and rate (0.9.0 → 11-29 build fedbc7c67):

| codec / rung | first key | periodic key |
|---|---|---|
| H.264 veryfast / medium | 2.96 → 4.40 / 2.91 → 2.91 | 1.02 → 1.52 / 1.08 → 1.60 |
| HEVC fast / medium | 2.87 → 4.02 / 3.17 → 4.11 | 0.86 → 1.16 / 0.87 → 1.17 |
| AV1 veryfast / medium | 3.97 → 6.23 / 3.52 → 5.03 | 2.96 → 3.61 / 3.68 → 4.50 |
| VP9 veryfast / medium | 1.21 → 1.66 / 0.92 → 1.34 | 2.21 → 2.51 / 2.25 → 2.73 |
| VVC medium (vs HEVC refs) | 3.01 → 4.29 | 0.90 → 1.19 |
| AV2 fast / medium (vs AV1 refs) | 3.51 → 5.69 / 2.98 → 2.98 | 3.76 → 5.26 / 3.67 → 3.67 |

Our first key fills 70–95 % of the 1 s buffer; the references' 14–19 % (libvpx 0.38). **Keys
grew between 0.9.0 and 11-29 in every codec.**

## The history, in order

1. **11-09 blanket first-key cap** (key_cap_buffer 0.2/0.3): rejected (crowd guard +5.6..+9.2 %).
2. **11-14 .. 11-16 key reserve / key-period ceiling / pre-key quiet run-up:** adopted (better
   periodic keys, not smaller ones).
3. **11-21 key-frame study** (`docs/analysis/key-frame-study-2026-11-21.md`, `key-frame-rdo-…`):
   key RD and intra-selection work; adopted pieces are about key efficiency, not size.
4. **11-22 learned decisions / estimators** (`learned-decisions-2026-11-22.md`,
   `learned-estimator-2026-11-22.md`): no learned key predictor shipped.
5. **11-22/23 key caps by buffer:** periodic 1.0 / first 0.8 adopted on most rungs (764c45048,
   43033f9ee, e84ef02c7).
6. **11-24 first-key size model** (`first-key-size-model-2026-11-24.md`; `rate.first_key_model`,
   deadzone survival curve, mode 2): AV1 fast only (32a5bd739), now off everywhere.
7. **11-24/25 first-key caps in frames** (`first-key-2026-11-25.md`, summary
   `first-key-summary-2026-11-25.md`): a cap of 10 / 8 / 6 mean frames costs +3 / +5 / +7 %
   J (AV1 & H.264 medium); a perfect per-clip oracle gains only −0.9..−1.25 %; the clips that
   gain cannot be picked at frame 0 (motion decides). Refinement P frame works but costs 11–17 %
   more bits than one fine key; the two-step (cap 6 + refinement) recovers 51–64 % of the cap's
   loss, break-even needs 84–87 %. Conclusion then: keep the first key's sizing.
8. **11-26 R2 — the work that DID shrink the first key without loss** (e16600efe, "causal R2
   first-key refinement by default"): a **12-frame first-key cap** (`rate.key_cap_frames_first
   12`) plus causal refinement of the following frames plus keep-loan and cold-learn damping.
   L3 n=98, strict buffer: **H.264 −1.15 %, VVC −0.83 %, AV1 −0.50 %, HEVC −0.97 % J (all
   BETTER)**. This was a quality gain *and* a much smaller first key (12 frames' worth instead of
   13–24 mean frames uncapped). Note: judged before CPU was priced (CPU charge went opt-in 11-23).
9. **11-27 periodic-key cap study** (`periodic-key-cap-study-2026-11-27.md`): the
   stillness-adaptive periodic-key cap (`rate.key_cap_buffer` with `key_cap_buffer_still`);
   owner accepted up to ~+0.4 on VP9/VVC for ~30 % smaller keys.
10. **11-28 AV1 key-intra bundle** (`av1-key-intra-2026-11-28.md`): key efficiency tools.
11. **11-28/29 the replay** (main eed4ca3f7; `docs/analysis/remediation-2026-11-28.md`): every
    change since 11-23 was re-judged one at a time, with CPU priced, on the 12-clip timed dev
    screen. **R2 was split into its "refine" part and its "cap parts"** (12-frame cap,
    keep-loan, cold-learn), and on many rungs the refinement was kept **without the cap**
    (`rate.key_cap_frames_first = 0`): H.264 veryfast..fast and slow, HEVC fast and medium,
    AV1 veryfast..medium, AV2 faster and fast; VVC and VP9 have no cap at all. **This is the
    most likely way the 11-26 first-key reduction was lost** (2026-11-30: exactly the rungs
    that kept the cap have an unchanged or smaller first key; the rest grew 30–60 %). The
    replay's 12-clip screen was later shown unreliable (below), so its per-part rejections are
    not trustworthy evidence against the bundle.
12. **11-29 periodic-key repairs under the allowance:** H.264 0.85 every rung (b05800b92),
    VP9 veryfast 0.9 (3c0c6608a), AV1 veryfast 0.7/still 0.8/first 0.8 (d3db6d60b; a stale
    duplicate line silently overrode it until fedbc7c67). AV2 slow: no value within +0.3.
    H.264 periodic keys still grew from 1.0 to 1.5x. That is not a bug: the caps were loosened
    (item 14).
13. **11-29 content-adaptive first-key sizing: closed** (frame 0 has no usable signal without
    lookahead; oracle bound ~1 %). The product's motion-gated first-key cap from the start-up
    lookahead is ON in shipped defaults and OFF in the benchmark (references have no
    lookahead); turning it off cost +1.3..+3.0 %.
14. **11-30 diagnosis** (`docs/analysis/key-size-regression-2026-11-30.md`). Stored history
    streams plus 2184 free build-box encodes (7 clips x 4 rates, the benchmark's CBR argv, PSNR
    only).
    - **Smallest first key:** 11-27 and 11-28 (0.9.0), at a buffer share of about 0.40. Every
      rung that grew on 11-29 is back at exactly its 11-25 size.
    - **The cause:** R2's 12-frame cap, not its refinement. The d59c940fb baseline reset
      removed it, and the replay kept the refinement without the cap.
    - **R2 restored on main** with `--param` gives 0.9.0's first key exactly.
    - **Its PSNR cost against main** (150 frames, BD-rate median over the 7 clips): H.264 fast
      +0.2 %, AV1 medium +0.1 %, AV2 fast +0.2 %, VP9 medium +0.7 %, HEVC medium +1.2 %, VVC
      medium +1.6 %. Most of it is the static video call, the inherited-key case: +8.6 % and
      +13.3 % in H.264 and HEVC.
    - **The curve:** caps of 9 / 7 / 5 frames give shares of 0.3 / 0.24 / 0.17 at about
      +0.8..+2.0 / +1.2..+3.7 / +2.6..+5.1 % (median).
    - **A buffer-share cap** costs the same as the frame cap at equal size. Keep-loan and
      cold-learn change little.
    - **Periodic caps bind at their values.** 0.9.0 had 0.4 everywhere, so keys sat at a share
      of about 0.38 (p90 0.44). The reset and replay re-landed caps of 0.6-1.0, and the 11-29
      p90s sit at those caps. AV2 medium kept 0.4, and its periodic keys are unchanged.
15. **11-30 HEVC/VVC cap cost: a prior defect, plus noise**
    (`key-size-regression-2026-11-30.md` §6). 30 clips x 4 rates, free, PSNR only.
    - **The defect.** H.264, HEVC and VVC share one first-key prior
      (`RateModel::QP.bootstrap_bits_per_pixel` 0.08). HEVC and VVC first keys spend only
      75-86 % of their plan, against 90-104 % in H.264, AV1, AV2 and VP9. So under the 12-frame
      cap their key is 15-20 % smaller (share 0.33-0.36 against 0.39-0.40).
    - **The fix.** A first-key prior of 0.065 restores spend and share. The cap's median cost then
      falls: HEVC fast +2.00 → +0.96 %, HEVC medium +0.88 → +0.41 %, VVC fast +0.60 → -0.73 %,
      VVC medium +0.93 → +0.23 %.
    - **Uncapped,** the better prior alone gains -0.45..-0.69 % in HEVC and VVC, but it makes
      their keys larger.
    - **The rest is per-clip noise.** H.264's cap cost on 30 clips has a mean of +1.30 %, with
      9 static or video-call clips over +3 %.
    - **No defect** in the refinement frame (+3.0..+3.5 dB, 8 QP below the key, in all three
      codecs), in the R1 overrides (engine-level), in scaling lists, or in VP9 (spend 1.03).
    - **Landed:** the knob `rate.first_key_bits_per_pixel` (default 0, streams unchanged).
16. **11-30 the uniform first key** (`key-size-regression-2026-11-30.md` §7): one setup in
    the engine defaults for every codec and rung, the estimate calibrated per codec in each
    backend's `RateModel.first_key_bits_per_pixel`, and every first-key pin removed. The setup
    is the R2 cap 12 with keep-loan and cold damping, frame 2 refinement at `refine_qp` 9 with
    its tools, and `key_cap_buffer_first` 0.8.
    - Adoption screens at medium (62 clips, both chips, `--key-size`): H.264 -0.16, HEVC -0.11,
      VVC -0.37, AV1 -0.73, AV2 +0.04, all IMPROVES.
    - VP9 -0.25 with an upper bound of +0.34: DOES NOT IMPROVE, on CPU. Its static clips' refinement frames
      overflow the strict buffer and are coded 2-3 times; it is pinned on its old values until
      that is fixed.
17. **11-30 the replayed re-code** (`rate.recode_replay`; "The refinement-frame re-code"
    below). It removed VP9's static-clip CPU penalty, so VP9 took the uniform first key
    (63684dafb, IMPROVES, mean -0.41). Replay is now the engine default in every codec (record
    room 32, octave limit 0.5; `--unify` stage 1 passed in all six).
18. **11-30 a smaller first key: spread vs deeper refinement** ("Making a smaller first key
    cheap" below). Spreading the refinement over frames 2..N (N = 2-4, each frame finer, or band
    by band) recovers little or loses. One deeper refinement on frame 2, deeper by what the cap
    took, recovers 45-75 % of the cap-9 and cap-7 cost (PSNR). Landed default off:
    `rate.first_key_refine_cap_ref`.

19. **12-01 cheaper keys, not smaller** ("Cheaper keys" below;
    `docs/analysis/cheaper-keys-2026-12-01.md`). Per-bit efficiency re-measured in six codecs.
    - **H.264 had a real gap and it closes with settings:** x264 medium's key was 7.9 % cheaper
      at 0.6x our key CPU. Looser `I_NxN` gate on keys, `Intra_8x8` trellis at lambda ratio 0.4,
      block modes by SATD and key deblock -2 give -7.8 % key bits at 1.05x key CPU.
    - AV1, HEVC and VP9 keys are level with their references. AV2 and VVC keys are behind our
      own AV1 and x265.
    - Killed with free oracles: a temporal filter on the periodic key's source, a noise floor on
      the key step, a superres key.

20. **12-01 AV2 and VVC key efficiency, decomposed** ("AV2 and VVC keys: where the gap is" below).
    - **AV2:** the gap to our AV1 key (3.6 %) is the four AV1 tools AV2's subset lacks (loop
      restoration 2.2, the intra transform-type set 0.9, CfL 0.8; together 3.7 % in AV1). Settings
      recover most of it on the key alone (-2.7 % at 1.06x key CPU): a lower key lambda, a coarser
      key trellis, DC rounding and DC delta. Windows, recalibrated to the same first-key share:
      J -0.57 % median.
    - **VVC:** our search matches VVenC's on the tools we have. Its 18 % lead is tools: intra
      multi-type tree 7.2 %, dual tree 2.4, dependent quantisation 1.7, LFNST 1.5, MIP 1.0, CCLM 1.0.
      Our key settings give -2.4 % on the key alone, but only -0.3 % J in windows (noise).
      Our dependent quantisation still loses (+3..+6 %).
    - **Later 12-01:** AV2 E1 landed (0e4cc8fb3, the AV2 gap to AV1 is now 1.1 %). VVC's chroma
      offset is now -3, as in H.264 and HEVC (1e84f851b, J -1.20 % at medium). The AV2 RD
      weighting fix landed (501923d7f). The full intra transform set did not pay in its
      whole-block form ("screens, landings and the next tools" below).

## Mechanism reference (2026-11-30)

Every parameter that sizes or shapes a key frame, grouped by the two questions the owner set
apart (2026-11-30):
- **A. Allocation:** how many bits the start (the key plus its refinement) takes against the
  rest of the GOP. This is a policy, a start budget as a buffer share.
- **B. Efficiency:** given that budget, how to split it between the I frame and the refinement
  frame for the best reference at the end of the refinement. This is a few-frame RD problem.

Code is `crates/nc-encoder/src/rate_control.rs` unless named (line numbers as of 2026-11-30).
"Eff." is the effective value over the 35 single-layer rungs: engine default, then the codec's
DEFAULT_PARAMS, then the preset file (`ks/effective.py` in the keysize-1130 worktree).

### Provenance

- **R2 is Gemini's** (6cf8b9e82, 11-26): "causal R2 first-key refinement with per-block MC,
  R2-only tools, and cold-start RC protection" (rate_control +183, aq.rs +111, encoder.rs +46).
- **fa5018120** (review fixes, 12:30, after e16600efe enabled it at 12:06):
  - no refinement under `--qp-replay`;
  - the refinement never goes finer than the frame's floors (`frame_min_quantizer`: quality
    floor, strict-room refinement floor, spatial minimum);
  - a discarded refinement re-code does not train the inter model;
  - stale AQ offsets are zeroed.
- **On main now:** all of 6cf8b9e82 and fa5018120, unchanged except refactors.
  - 7c63a60b1 (loss-aware CBR) moved the loan rescheduling into `reschedule_key_loan`, with the
    same arithmetic.
  - `aq.rs::apply_first_key_mc_refine` is untouched since, apart from lints.
- **What the replay changed:** the 11-28 baseline reset (d59c940fb) and the 11-29 replay
  changed only values (pins), not code.
- **The predecessor:** the 11-24 key-group test bed (0d305cc7a, 892bf6695, fc0b684b3,
  `rate.key_group*`). Every arm was killed under benchmark conditions, and it was removed in
  8d0046bdc.
- **Not on main:** the 11-27 `persist.reuse_key_spread` WIP (d8b611e4f / 7107457a6) and
  `feature/fable-midkey`. Neither was evaluated here.

### B. Efficiency: the I frame and its refinement

**The first-key estimate** (`bootstrap_step` :2266; `RateModel::bootstrap_bits_per_pixel`).
- **What it does:** frame 0 has no rate model, so its quantizer comes from a bits-per-pixel
  prior at the seed QP, scaled by spatial activity.
- **Frames:** 0 only (the inter bootstrap of frame 1 is separate).
- **Values:** H.264, HEVC and VVC share 0.08; AV1 and VP9 0.03; AV2 0.016.
  `rate.first_key_bits_per_pixel` (ddfb21d69, default 0) overrides it for the first key.
- **Evidence** (2026-11-30, 30 clips x 4 rates, the spend of the plan under cap 12):
  - spend per codec: H.264 0.90, HEVC 0.75-0.81, VVC 0.81-0.86, AV1 0.93, VP9 1.04, AV2 0.79;
  - a per-codec prior (H.264 0.072, HEVC 0.062, VVC 0.066, AV1 0.028, VP9 0.031, AV2 0.015)
    brings the spend to 0.86-1.01;
  - it changes PSNR BD against main at medium by H.264 -0.47 %, HEVC +0.26 (from +0.88), VVC
    +0.33 (from +0.93), AV1 -0.17, AV2 -0.20, VP9 +0.80 (VP9 is noise: its prior is unchanged).
- **The content model** (`rate.first_key_model` 1, `first_key_model.rs`): a per-codec deadzone
  survival curve from frame-0 luma histograms.
  - It predicts about twice as tightly: the spread of the spend is 0.24-0.32 octaves
    interquartile, against 0.41-0.59 for the scalar prior.
  - But it lands low (spend 0.82-0.93) and scored worse than the prior at its current
    calibration.
  - Recalibrated (bias plus ln of its measured spend, a temporary build, `ks/res5.jsonl`), it
    spends 1.00-1.02 in every codec with half the scalar's spread.
  - Its quality is no better (median BD against main, model / prior): H.264 -0.11 / -0.47,
    HEVC +0.33 / +0.26, VVC +0.47 / +0.33, AV1 +0.19 / -0.17, AV2 -0.25 / -0.20, VP9 +0.90 /
    +0.80. It also has one outlier clip in every codec (ugc vlog 108, over +3 %).
- **Recommendation:** ONE mechanism, a per-codec scalar prior in each backend's `RateModel`
  (`first_key_bits_per_pixel`, measured as calibration x spend at cap 12), with a comment on
  how it was measured.
  - It is simpler and no worse than the content model, and computes no histograms.
  - Better prediction did not buy quality here.
  - The content model stays a switch, a delete candidate if the screen confirms the prior.

**The refinement frame** (`first_key_mc_block_refine` :3280; `aq.rs::apply_first_key_mc_refine`
:320; `apply_first_key_mc_frame_shift` :3319).
- **What it does:** on the refining frame, each 8x8 cell is coded finer by `refine_qp` x its
  weight. The weight is motion-compensation goodness (`first_key_refine_from` 0.5 to `_full`
  0.85) x an mv decay (`_mv_shoulder` / `_mv_scale`) x a camera decay (`_cam_shoulder` /
  `_cam_scale`).
- **Target:** the key's step minus `refine_qp`, never finer than the frame's floors.
- **The frame quantizer** moves by the mean offset, so the refinement's *total* adapts to the
  measured persistence: a still, well-predicted picture refines almost everywhere, a moving
  camera hardly at all.
- **Answer to the owner's question:** the total does adapt, through the mean of the per-block
  weights, but only to frame-1/2 MC goodness and motion. Longer persistence is not measured.
- **Schedule** (`rate.first_key_refine_frame`): 1 refines frame 1, 2 refines frame 2 after an
  ordinary frame 1, 3 splits the refinement between frames 1 and 2.
- **Effective values:** frame 2 with `refine_qp` 9 on 22 rungs. Refinement is off on 13: H.264
  veryfast, AV1 veryfast and faster, AV2 fast, every VP9 rung, VVC veryfast..medium.
- **Evidence** (2026-11-30, local 3-frame RD: start bits over frames 0-2 against the PSNR of
  frame 2, 8 clips x 2 rates, cap swept 6..18, BD at equal reference quality):
  - In H.264, frame 2 refinement beats a larger I: +5 % (static) and +3 % (moving) more start
    bits without it.
  - Frame 1 is +18 / +10 % worse than frame 2.
  - The split schedule is +2 / +0 % worse.
  - `refine_qp` 12 is -1.4 % on static and +1.5 % on moving; `refine_qp` 6 is +1.3 / +0.0 %.
  - In HEVC the refinement only matches a larger I. Scaling lists off take -3 % (static) off
    the refinement's cost.
- **Persistence-scaled `refine_qp`** (tried 2026-11-30, a temporary build: the refining frame's
  unchanged-block share moves `refine_qp` 9 toward 12 or 14):
  - 3-frame BD against fixed 9, static / moving: H.264 -1.1 / -0.0 (to 12) and -3.3 / +0.2 (to
    14); HEVC +0.5 / +0.1; AV1 -0.2 / +1.6; VVC -0.0 / -0.0.
  - That is no consistent win, so it was not kept. The per-block weights and the mean shift
    already scale the refinement's total with persistence.
- **HEVC's refinement efficiency** (only level with its larger I, where H.264's refinement beats
  its I by 3-5 %):
  - It is not the scaling lists. With the lists off on both sides, the refinement and the larger
    I stay level (static 15.0 mean frames for 42.17 dB against 13.9 for 42.22).
  - Lists off gain PSNR in both codecs (HEVC -3 %, H.264 -1.5 % of the start bits), the
    expected PSNR cost of perceptual lists, not a refinement defect.
  - The likely reason is HEVC's stronger intra: there is less to gain by sending detail through
    inter than in H.264, whose intra is weak.
- **Recommendation:** ON uniformly with frame 2 and `refine_qp` 9.

**The refinement frame's tools** (`rate.first_key_refine_inter_8x8`, `_rd_split`,
`_lambda_scale`; renamed from `rate.r1_*` on 2026-11-30; `refine_tool_overrides` :3334,
applied in `encoder.rs` :2006).
- **What they do:** planner `inter_min_log2` 3, `rd_split` 1, and lambda x 0.7 on the refining
  frame. AV1 also drops its skip bias there (`FrameContext::first_key_refine`).
- **They apply on frame 2:** verified by trace. Frame 2's bytes differ with them on and off in
  H.264 and HEVC. The old names and docs said "frame 1".
- **Effect:** about 0 in the 3-frame RD (H.264 0.0 %, HEVC +1 % without them).
- **Recommendation:** keep, as part of the bundle (cheap: one frame).

### A. Allocation: how big the start is

**First-key cap in mean frames** (`rate.key_cap_frames_first`, `key_bits_cap_with` :1371).
- **What it does:** the first key's bits are bounded by N x the mean frame budget.
- **Effective values:** 12 on 11 rungs, 0 on 24.
- **Evidence:** 12 gives a buffer share of about 0.40 (the 0.9.0 size). The window-cost curve
  is in `key-size-regression-2026-11-30.md` §3/§6.
- **Recommendation:** the one allocation knob, uniform. Its value is the owner's trade-off from
  the curve. A cap below 12 goes with `rate.first_key_refine_cap_ref` 12 (the refinement makes up
  what the cap took; "Making a smaller first key cheap").

**First-key cap in buffers** (`rate.key_cap_buffer_first`).
- **What it does:** caps the first key as a share of the buffer.
- **Effective values:** 0.8 on 24 rungs, 1.0 on 11.
- **Interaction:** binds only where 12 mean frames exceed it (fps under 15).
- **Evidence:** the same cost as the frame cap at equal size (§3).
- **Recommendation:** fold into one uniform value (0.8) as a safety bound; do not tune it per
  rung.

**Keep-loan** (`rate.first_key_keep_loan`, :2618 and :3152).
- **What it does:** when a first-key cap binds, the bits the cap saves stay scheduled as the
  key's loan, so the refinement frame can spend them instead of the frames repaying a debt.
- **Interaction:** acts with either first-key cap (its old doc said `key_cap_frames_first` only).
- **Recommendation:** part of the bundle.

**Cold-learn damping** (`rate.first_key_cold_learn_damp`, :3092).
- **What it does:** damps the inter model's learning on frames 2..4 after a capped first key,
  when bits overshoot.
- **Interaction:** active only with `key_cap_frames_first`.
- **Effect:** at most 0.2 % (§3).
- **Recommendation:** part of the bundle.

**First-key boost** (`rate.first_key_boost_scale`).
- **What it does:** the first key's budget multiple: 2.5 (AV2 3).
- **Interaction:** sets the uncapped size the caps cut.
- **Recommendation:** keep. One uniform value for AV2 needs a check of AV2's reason.

**Start-up lookahead cap** (`rate.first_key_lookahead`, backend 0.3 (H.264) / 0.5 (HEVC, VVC);
`rate.startup_lookahead`; `_full_motion` and `_fixed_camera` 0; `cap_buffers` :261).
- **What it does:** with frame 1 seen before frame 0 is coded, a moving camera caps the first
  key.
- **Status:** on in the product, off in the benchmark (`first_key_lookahead_off`). It is worth
  +1.3..+3.0 % when off.
- **Recommendation:** keep as the product switch. `_full_motion` and `_fixed_camera` were held
  (+0.06) and are a delete candidate.

**Periodic-key cap** (`rate.key_cap_buffer`, `rate.key_cap_buffer_still`, `key_cap_buffer` :1346).
- **What it does:** caps a periodic key as a share of the buffer, lifted toward `_still` on a
  fixed camera.
- **Effective values:** 0.7 on 15 rungs, 0.85 on 14, 0.6 / 0.4 on 2 each, 0.9 and 1.0 on 1
  each. `_still` is 1 on 33 rungs.
- **Evidence:** it binds as set (§4). 0.4 was 0.9.0's value and cost +0.33..+1.09 on the replay
  screens.
- **Recommendation:** one uniform value; the owner decides it against the allowance.

**Still-key boost and the key-level terms** (`rate.key_still_boost` 6/4/0;
`rate.key_quality_match` 1; `rate.key_level_finer` 0/2/3; `rate.key_level_mean`;
`persist.reuse_keys` 2; `rate.key_aq_qp` 0 on 31 rungs / 4 on 4; `key_step` :1756).
- **What they do:** periodic keys are planned against the inter level, finer on still scenes
  and per still block.
- **Effect:** they size periodic keys, not the first.
- **Recommendation:** out of this bundle. `key_level_finer` and `key_still_boost` vary by rung
  and need their own uniformity pass.

### The target configuration (proposal, 2026-11-30)

One uniform key setup for every codec and rung. This is what the screens test.

**B, efficiency (strict win expected: the same start, a better reference):**
- **Per-codec first-key prior,** so every codec's first key spends its plan: H.264 0.072, HEVC
  0.062, VVC 0.066, AV1 0.028, VP9 0.031, AV2 0.015 (bits per pixel at the seed quantizer).
- **R2 refinement on every rung,** all values in the engine default:
  - frame 2, `first_key_refine_qp` 9;
  - from / full 0.5 / 0.85; mv shoulder / scale 1 / 3; camera shoulder / scale 1 / 2;
  - tools: 8x8 1, RD split 1, lambda 0.7.

**A, allocation (one knob):**
- **First key:** `rate.key_cap_frames_first` 12 (a share of about 0.40), keep-loan 1, cold damp
  0.7, `rate.key_cap_buffer_first` 0.8. The cap's value is the owner's trade-off from the curve
  in `key-size-regression-2026-11-30.md`.
- **Periodic keys:** one `rate.key_cap_buffer`, with `_still` 1. Which value (0.4 as in 0.9.0,
  or 0.7) is the owner's decision.

**CPU** (this PC, the reserved timing core, 150-frame encodes at 500 kbit/s, 2 clips, medians
of 3, bundle against main's medium):
- H.264 +0.2 / +4.1 %; HEVC -0.9 / -3.2 %; VVC -1.5 / +3.9 %;
- AV1 -4.7 / -3.8 %; VP9 +5.5 / +6.3 % (refinement newly on); AV2 +0.4 / +2.6 %.

**Code:**
- The values go in the engine defaults (`params.rs`); the codec priors go in each backend's
  `RateModel`.
- Every per-rung R2 and first-key pin leaves the presets and the codecs' DEFAULT_PARAMS. A pin
  stays only with a measured reason.

### After the landing (fd8df4abe, 2026-11-30)

**First key at medium**, from the adoption screens' own streams (draw 2026-11-30, 62 clips x 4
rates, c8i). These are pool clips with no reference streams, so the share of the 1 s buffer and
key/P are shown, not a ratio to the references. Main before the landing → the uniform setup
(the screened arm, byte-identical to the landed build at medium):

| codec | buffer share | key / mean P frame |
|---|---|---|
| H.264 | 0.35 → 0.39 | 10.3 → 11.5 |
| HEVC | 0.43 → 0.39 | 12.3 → 10.9 |
| VVC | 0.46 → 0.38 | 12.9 → 10.8 |
| AV1 | 0.53 → 0.39 | 14.7 → 11.0 |
| VP9 (not landed) | 0.58 → 0.40 | 16.3 → 11.6 |
| AV2 | 0.31 → 0.33 | 8.6 → 9.2 |

- **Every codec's first key is now about 0.39 of the buffer.** That is 0.9.0's size, about 3x
  the reference median where history points exist (§ "Where we stand").
- H.264 and AV2 medium already had the cap. Their keys grow a little because the corrected
  estimate now spends the budget the cap allows.
- The reference-ratio check on the new build needs the next history day.

**The refinement-frame re-code (VP9's blocker), tried and not landed:**
- The overflow re-code codes a refinement frame two or three times when it is larger than the
  buffer room: VP9 5 of 16 points, HEVC 2, VVC 2, AV1 3, AV2 1 (4-frame runs).
- On static clips that costs the pool about +0.2 s per 1 s encode.
- Bounding the frame shift needs the refinement's size in advance:
  - The frame's inter model under-predicts it 10-100x (frame 1 is a near-skip frame), so a bound
    built on it never bites.
  - A model from the key (key bits x refined share x ((key step / step)^exponent - 1)) bites,
    but it is not accurate enough. It removed 1-3 re-codes per codec, but also coarsened 1-4 of
    16 refinements that fit (the reference -0.1..-0.3 dB at those points) and missed others.
- A third estimate, frame 0's deadzone survival curve (`first_key_model.rs` histograms)
  scaled to the key's actual size, is safe (one false bind at -0.04 dB) but under-predicts the
  static refinements that matter. It removed HEVC's re-codes (2 to 0, streams identical) but
  none of VP9's 5 or AV1's 3. It is not landed (`ks/refine-room-survival.patch` in the
  keysize-1130 worktree).
- **The replayed re-code (2026-11-30, `rate.recode_replay`, default 0, streams unchanged):**
  an overflow re-code keeps the previous coding's partitions, modes, vectors and references and
  redoes only the quantizer-dependent coding (`crates/nc-encoder/src/decision_replay.rs`). Each
  backend may also keep its own leaf searches through `CodecBackend::LeafChoices`; VP9 keeps its
  transform size, interpolation filter, high-precision vector and intra modes. The other
  backends keep none yet. A replay at the same plan is byte-identical in all six codecs
  (`debug.replay_identity`, `tests/recode_identity.rs`).
  - **Engine replay alone saves little.** It saves about 20 % of a re-code (VP9 `static_chirla`
    1056 kbit/s refinement frame, callgrind: 0.74 G instructions for a full re-code, 0.59 G
    replayed). 81 % of the instructions are in `encode_block`, mostly VP9's own transform-depth,
    filter and intra searches and the trellis; the RD partition search and motion are the rest.
  - **With VP9's hook:** that frame's three codings take 194 ms full and 114 ms replayed (normal
    frame 5 ms). Each re-code drops from about 64 ms to about 24 ms.
  - **VP9 uniform setup, whole encode** (timed, core 14, 150 f, the three static clips of the
    failed screen at 500 and 1200 kbit/s): old first key 9.30 s, uniform 9.81 s (+5.4 %),
    uniform with replay 9.31 s (+0.1 %). The refinement frame's own first coding (70-125 ms,
    fine quantizer with its RD tools) is what remains.
  - **Every codec at medium** (8 clips x 2 rates, 150 f, the build box, PSNR; time on a shared
    box, so the totals are noise): time in re-coded frames, full -> replay: VP9 1.43 -> 1.09 s,
    VP9 uniform 1.71 -> 1.25 s, HEVC 0.82 -> 0.62 s, H.264 0.48 -> 0.42 s, VVC 1.24 -> 1.09 s,
    AV1 0.84 -> 0.85 s, AV2 1.10 -> 1.08 s. AV1 and AV2 need their own hooks. Re-coded frames
    are 2-5 % of the encode time, so the whole-encode effect at medium is about 1 %.
  - **Quality:** mean PSNR change about 0 in every codec (VP9 -0.03 dB, AV2 -0.02 dB, others 0
    or better). The worst single points are -0.43 dB (VP9) and -0.27 dB (AV2). No hybrid
    (full re-code on a large quantizer jump) is needed on this evidence.
  - **Size accuracy:** a replayed re-code needs as many passes as a full one (extra codings
    full -> replay: VP9 28 -> 28, HEVC 24 -> 24, H.264 15 -> 15, AV1 17 -> 19, AV2 31 -> 32,
    VVC 28 -> 23). VP9 uniform needs more (41 -> 53). The re-code quantizer model
    (`RateController::recode_quantizer`) assumes fresh decisions. Replayed fine-quantizer
    decisions (smaller blocks, more vectors) cost more bits at the coarser quantizer, so the
    first replayed pass more often still overflows. A replay-aware exponent is the next lever
    if passes matter.
  - **Screens (11-30, draw 2026-11-30, both chips, about $0.95):**
    - VP9 uniform first key + replay (`--key-size`, 62 clips): IMPROVES THE FRONT, mean -0.41,
      upper bound +0.17; dJ -0.77 %, dCPU +2.24 / +1.70 %. **Landed** (63684dafb): VP9's
      first-key pins removed, its prior 0.031 in its rate model, `rate.recode_replay 1`.
    - Replay alone (`--unify --stage1-only`, 15 clips): HEVC -0.09 (upper bound +0.01, dCPU
      -0.25 / -0.43 %), **landed** in HEVC's DEFAULT_PARAMS; H.264 +0.04 (dCPU +0.55 / +0.65 %
      on streams that never re-code: the log's cost); VVC +0.29 (dJ +0.29 %: static_chirla
      +2.0, caucafall +1.25, mot17_02 +0.95). Not the engine default.
  - **Toward one engine default (free work, 11-30 pm):**
    - **The log's cost.** H.264 medium, no re-code, callgrind: +0.45..0.57 % instructions with
      every frame recorded. The log stores 6-byte nodes and a superblock table sized once per
      coding. `rate.recode_replay_record_room` (default 0 = record always) records a first
      coding only when its re-code room is below that many predicted sizes. The 164
      re-coded frames of 16800 (7 configurations x 16 points) all had room below 21.2 predicted
      sizes. At 32 half the frames record (H.264 +0.34 % instructions); at 16, a quarter (+0.15 %),
      but it misses 8 % of re-codes. At 32 the savings and streams match recording every frame.
      The rate log has a new column, `room_bits`.
    - **VVC's loss is not a missed re-decision.** It comes from decisions made for a much finer
      quantizer, replayed far coarser. On static refinement bursts (first coding 2-3x its room)
      the replayed coding is 7-26 % larger at the same quantizer, needs a further pass and
      undershoots. Reproduced locally on the three clips (4 rates, PSNR BD): static_chirla
      +1.85 %, caucafall +0.30 %, mot17_02 +0.19 %. On the 8-clip set VVC replay is -0.38 %.
      `rate.recode_replay_max_octaves 0.5` (a re-code jumping more than half an octave of step
      decides again) turns static_chirla to -1.06 % and mot17_02 to -0.14 %. Caucafall stays
      +0.30 %, the 8-clip set goes from -0.38 to -0.11 %, and part of the saving is lost (VVC
      re-coded-frame time 1.11 -> 0.96 s instead of 0.82 s; VP9 1.79 -> 1.43 s instead of 1.19 s).
    - **The AV1 and AV2 hooks** (measured on the 8 clips x 2 rates, PSNR BD against full
      re-codes, record room 32; callgrind on the static_chirla refinement frame):
      - AV1 keeps an inter-frame intra leaf's coding (`inter_frame_intra`). Keeping its
        transform tree too cut a replayed coding from 353 M to 282 M instructions (a full one
        is 486 M), but cost quality: +0.22 % (worst +1.09 %) against -0.04 % for engine replay
        alone. Intra only: -0.17 % (worst +0.42 %). The tree decided for a finer quantizer
        splits more than the coarse one pays for. CfL is searched on key frames only.
      - AV2 keeps the switchable filter, the luma transform layout and an intra block's modes.
        Replayed coding -30 % instructions (static_chirla 704 kbit/s, frame 2). Quality +0.05 %
        (worst +0.42 %) against +0.23 % (worst +1.79 %) without the hook.
      - VP9's kept transform size has the same cost as AV1's: re-searching it gives -0.13 %
        against +0.11 %, but the refinement frame's saving (the CPU its screen passed on) comes
        mostly from it. It stays as screened.
    - **The uniform candidate:** `rate.recode_replay 1`, `rate.recode_replay_record_room 32`,
      `rate.recode_replay_max_octaves 0.5` as engine defaults, VP9's and HEVC's own pins
      removed. With and without the octave limit, PSNR BD on the 8 clips: H.264 -0.10 / -0.01,
      HEVC +0.06 / -0.04, VVC -0.11 / -0.38, AV1 -0.14 / -0.17, VP9 +0.11 / +0.11, AV2 +0.07 /
      +0.05 %. The limit halves the re-code saving but removes the VVC static-burst loss that
      failed this morning's screen (static_chirla +1.85 -> -1.06 %).
    - **The uniform default, screened and landed (11-30 evening):** `--unify --stage1-only` at
      medium, draw 2026-11-30, 15 clips, both chips, about $0.85. Every codec passed. Mean score
      [upper bound], dJ, dCPU c8i / c8g:

      | codec | score | dJ | dCPU |
      |---|---|---|---|
      | H.264 | -0.02 [+0.07] | -0.04 % | +0.08 / +0.16 % |
      | HEVC | -0.09 [+0.09] | -0.09 % | -0.17 / +0.05 % |
      | VVC | -0.02 [+0.14] | +0.03 % | -0.24 / -0.30 % |
      | AV1 | +0.05 [+0.20] | +0.09 % | -0.31 / -0.24 % |
      | VP9 | -0.09 [+0.04] | -0.13 % | +0.50 / +0.08 % |
      | AV2 | -0.14 [+0.01] | -0.06 % | -0.70 / -0.51 % |

      The engine defaults are now `rate.recode_replay 1`, `rate.recode_replay_record_room 32`
      and `rate.recode_replay_max_octaves 0.5`; VP9's and HEVC's own replay settings are
      removed.
    - **End-rung checks** (`--unify --stage1-only`, the landed default d200f0218 against the
      setting it replaced, 15 clips, both chips, about $1.7): all twelve pass, nothing pinned.
      Mean score [upper bound]: AV1 fast -0.02 [+0.08], slower -0.11 [+0.09]; AV2 fast -0.02
      [+0.21], slower -0.32 [+0.05]; H.264 fast +0.14 [+0.22], slower +0.05 [+0.10]; HEVC fast
      -0.03 [+0.02], veryslow -0.01 [+0.01]; VP9 faster +0.00 [+0.03], slower +0.00 [+0.01];
      VVC fast -0.12 [+0.04], veryslow +0.11 [+0.25].
    - **Open:** H.264 fast pays +0.32 / +0.38 % CPU for the log on frames that never re-code
      (dJ +0.04 %): the record gate still records half the frames, and a cheaper log or a
      tighter gate would turn it into a saving. VVC veryslow's +0.11 is quality (dJ +0.13 %).

**End-rung stage-1 checks** (`devscreen --stage1-only --key-size`, the landed build against the
one before, draw 2026-11-30, 15 clips, both chips; mean score):
- H.264: veryfast **+0.83** (dJ +0.66 %, dCPU +0.46 %), so pinned off; slower -0.35.
- HEVC: faster -0.26, veryslow -1.01.
- VVC: faster -0.46, veryslow +0.30 (at the allowance; dJ +0.31 %).
- AV1: veryfast **+2.76** (dJ -0.70 %, dCPU +5.9 %), so pinned off; slower +0.27.
- AV2: faster -0.28, slower +0.00.
- H.264 and AV1 veryfast keep their earlier first key (no frame cap, no refinement, the earlier
  prior) in their preset files. Their neighbours from faster on take the uniform setup, which
  is monotone.
- The AV1 veryfast cost is the refinement's CPU (the old remediation row said +7.3 %); H.264
  veryfast's is quality.

### Fast-front regressions of 12-01: VP9 fast end, VVC slow end

The automatic fast front of 22c6bbbc6 against e20226f9b (30 clips, paired) flagged VP9 veryfast
(dJ -0.65 %, dCPU +6.9 / +7.5 %) and faster (dJ +1.41 %), and VVC slow..veryslow (dJ +0.57 /
+0.85 / +0.41 %; VVC front BACK on both chips).

- **Attribution** (free, the PC's timing cores: fast-front clips x 4 CBR rates, PSNR-YUV BD, CPU).
  The head build with the reverted settings reproduces the e20226f9b streams byte for byte, so
  these are the whole move:
  - VP9 veryfast: the uniform first key costs PSNR +1.48 % (CPU +0.3 %); the non-base loop filter
    removal (2756442cf) is the whole CPU rise (+6.3 %, PSNR -4.35 %).
  - VP9 faster: the uniform first key +1.46 % PSNR (CPU -0.35 %); chroma -7 to -14 (c4567df0a)
    -0.99 %; the filter change about 0.
  - VVC slower: the uniform first key +0.97 % PSNR (CPU -0.84 %); replay +0.27 % (CPU -0.63 %).
    Of the first key, the 12-frame cap is all of it (cap off: -1.30 %). The calibrated prior
    0.066 is better than the old 0.08 (0.08: +0.48 %), so it is not a defect.
- **Stage-1 end-rung checks** (`--key-size --stage1-only`, draw 2026-12-01, 16 clips, the uniform
  setup against the earlier values, mean score c8i / c8g):
  - VP9 faster +0.38 / +0.37 (dJ +0.29 %): fails. VP9 veryfast +0.11 / +0.17: passes alone.
  - VVC slow -0.00 / +0.01, slower +0.15 / +0.16, veryslow +0.24 / +0.26 (dJ 0.00 / +0.15 /
    +0.25 %): all pass under the +0.3 allowance.
  - The VP9 non-base filter removal re-checked at veryfast (`--unify`): -0.58 / -0.78 (dJ
    -3.95 %, dCPU +8.2 / +7.7 %). It stays.
- **Landed** (fbbaacdf4): VP9 veryfast and faster keep the earlier first key (no cap, no
  refinement, prior 0.03), as H.264 and AV1 veryfast do. The uniform setup costs VP9 CPU, so it
  runs from fast to the slow end (monotone).
- **VVC is not pinned.** Its slow-end loss is the 12-frame cap's quality cost, inside the owner's
  key-size allowance on today's draw. The fast front read it larger (+0.85 % at slower against
  the screen's +0.15 %). If the owner wants VVC's front back instead of the smaller key, pin
  `rate.key_cap_frames_first = 0` at slow..veryslow (PSNR -1.30 % at slower, CPU +0.5 %).

### The allocation curve at the uniform setup (2026-11-30, free)

- **Build and conditions:** the landed build fd8df4abe (VP9 with the bundle and its prior by
  parameter), medium, all 30 history clips x 4 CBR rates, 150 frames.
- **What varies:** the first-key cap only. Everything else is the uniform setup.
- **Measures:** the buffer share and key / mean P are medians. The cost is the PSNR-YUV BD-rate
  against cap 12, median [mean], with still (static, video call) and moving clip means.
- **Not J:** there is no VMAF or MS-SSIM; the 11-25 screens found J costs higher than PSNR for
  smaller keys.
- **Reading the share against the references:** their first key fills 0.14-0.19 of the buffer,
  so the cap's share is roughly 0.42 ≈ 2.7x, 0.32 ≈ 2x, 0.24 ≈ 1.5x, 0.17 ≈ 1x.

| codec | cap 12 share | cap 9: share, BD | cap 7: share, BD | cap 5: share, BD |
|---|---|---|---|---|
| H.264 | 0.43 | 0.32, +1.05 [+1.50] (still +2.32, moving +1.09) | 0.24, +2.03 [+2.61] (+3.63, +2.10) | 0.18, +5.37 [+4.81] (+6.75, +3.84) |
| HEVC | 0.42 | 0.31, +0.72 [+0.93] (+2.26, +0.26) | 0.24, +1.69 [+2.25] (+4.39, +1.18) | 0.17, +4.11 [+3.94] (+6.12, +2.85) |
| VVC | 0.42 | 0.32, +0.80 [+1.03] (+1.39, +0.86) | 0.24, +1.78 [+1.99] (+2.87, +1.55) | 0.17, +4.45 [+4.09] (+5.70, +3.29) |
| AV1 | 0.43 | 0.32, +0.33 [+0.85] (+2.02, +0.26) | 0.24, +1.12 [+1.79] (+3.61, +0.88) | 0.17, +2.14 [+3.00] (+5.36, +1.82) |
| VP9 | 0.43 | 0.32, +0.38 [+1.11] (+2.25, +0.54) | 0.25, +1.25 [+2.09] (+4.57, +0.86) | 0.17, +3.79 [+4.56] (+8.71, +2.49) |
| AV2 | 0.36 | 0.27, +0.62 [+0.84] (+1.84, +0.35) | 0.20, +0.99 [+1.61] (+2.94, +0.95) | 0.13, +3.13 [+3.82] (+6.14, +2.66) |

**Readings (the owner's decision):**
- 2x the references (cap 9, a share of about 0.32) costs about +0.3..+1.1 % PSNR (median), about
  +1 % mean, and +1.4..+2.3 % on still clips.
- 1.5x (cap 7) costs +1..+2 % median.
- Parity (cap 5) costs +2..+5 %.
- The cost is concentrated on still and video-call clips, where the first key is inherited by
  the whole GOP.

### Making a smaller first key cheap (2026-11-30 evening, free)

- **Where the cost is.** At cap 7 the refinement (key step - 9) starts from a coarser key, so
  frame 2 is *smaller* than at cap 12 (still clips: by about 2.3 mean frames), and frames 0-7
  stay 1-2 dB below cap 12. The reuse term (`reuse.rs`) catches up only on frame 8. Its price
  follows the measured still run (a cell still for r frames is priced for r more), with one
  refinement per doubling of reuse, so its first large refinement after the key comes at r = 8
  (H.264 static videocall at cap 7: a 10.5 kB frame 8, larger than the key). From frame 10 on
  the two caps are level. So the cost is the delay, not a lasting loss.
- **Spreading (the lever proposed): tried and rejected** (`rate.first_key_refine_frames`, a
  temporary build, not landed). Frames 2..N+1 each refine, each `qp_step` finer than the one
  before, or one band of 64-sample rows each at the full depth (Gemini's 11-27 band idea, which
  was for deferred periodic keys, `persist.reuse_keys 3`). Window runs as below, H.264 / HEVC /
  AV1, mean BD against cap 12:
  - cap 7 alone +2.81 / +2.33 / +1.88;
  - N=2 step 3: +2.24 / +2.44 / +2.08; N=3 step 3: +1.91 / +2.43 / +2.03; N=4 step 3: +2.37 /
    +2.48 / +2.22; N=2 step 5: +1.54 / +2.12 / +1.71; N=3 bands: +2.49 / +2.67 / +2.36.
  - Each later refining frame re-codes the residual a little finer, which costs more than one
    deeper step, and it doubles to triples the re-codes.
  - Spreading at cap 12 (N=3 step 3) also costs: +0.6 / +0.5 / +0.6 mean.
- **What works: refine deeper by what the cap took** (`rate.first_key_refine_cap_ref` C,
  default 0 = off).
  - On the first key, the octaves of planned key bits between a key capped at C mean frames and
    the actual cap become extra refinement depth (one QP octave per octave of bits). It is 0
    when neither cap binds or the cap is at least C.
  - With C = 12 the cap-12 setup is unchanged (streams identical), and a smaller cap's frame 2
    makes up the detail the key did not send.
  - A fixed deeper `refine_qp` (cap 7 at 12 or 15, cap 9 at 12) gave the same picture; C ties
    the depth to the cap, so no per-cap value is needed.
- **The window runs** (main's code, the 30 history clips x 4 CBR rates, 150 frames, medium,
  PSNR-YUV BD against cap 12; median [mean] (still, moving)):

| codec | cap 9 | cap 9, C = 12 | cap 7 | cap 7, C = 12 |
|---|---|---|---|---|
| H.264 | +1.08 [+1.65] (+2.41, +1.27) | +0.44 [+0.50] (+0.70, +0.40) | +2.66 [+2.81] (+3.70, +2.37) | +1.05 [+0.93] (+0.72, +1.04) |
| HEVC | +0.85 [+1.09] (+2.28, +0.49) | +0.36 [+0.34] (+0.35, +0.34) | +1.67 [+2.33] (+4.13, +1.42) | +1.04 [+0.80] (+0.94, +0.72) |
| VVC | +0.73 [+1.10] (+1.53, +0.89) | +0.76 [+0.60] (+0.54, +0.63) | +1.81 [+2.03] (+3.01, +1.55) | +1.03 [+0.86] (+0.97, +0.80) |
| AV1 | +0.31 [+0.73] (+1.57, +0.31) | +0.11 [+0.27] (+0.15, +0.33) | +1.29 [+1.88] (+3.55, +1.05) | +0.58 [+0.72] (+0.68, +0.74) |
| VP9 | +0.93 [+1.24] (+2.36, +0.69) | +0.34 [+0.55] (+0.20, +0.72) | +1.25 [+2.21] (+4.70, +0.97) | +0.67 [+0.77] (+0.90, +0.70) |
| AV2 | +0.82 [+0.90] (+1.96, +0.37) | +0.05 [+0.29] (+0.39, +0.24) | +0.99 [+1.58] (+3.03, +0.86) | +0.46 [+0.40] (+0.53, +0.33) |

  - Recovered (mean): cap 9 45-70 % (VVC least), cap 7 58-75 %. Still and videocall clips
    recover most: cap 7 goes from +3.0..+4.7 to +0.5..+1.0.
  - C = 16 (deeper still) is no better. It helps still clips more (H.264 cap 7 still -1.13) but
    costs moving ones (+1.33).
  - Re-codes stay at or below cap 12's count (cap 9, C = 12: H.264 158 against 171).
- **CPU** (PC timing core, 150-frame medium encodes at 500 kbit/s, a moving and a videocall
  clip, medians of 3, against cap 12; cap 9 / cap 7 with C = 12, moving and videocall):
  H.264 +0.4 -0.4 / -1.4 +0.8 %; HEVC -2.6 -3.3 / -4.1 -2.4 %; VVC +0.6 -4.2 / -0.5 -3.5 %;
  AV1 +2.8 -0.3 / +2.5 -0.8 %; VP9 +0.7 +1.5 / +0.4 +1.5 %; AV2 +1.7 -1.2 / +1.7 -4.2 %. Within
  noise; no systematic cost.
- **Not J:** PSNR only, like the curve above. The screen with VMAF and MS-SSIM is the owner's
  call (it needs budget).
- **Proposed uniform setting:** cap 9 with C = 12 (a share of about 0.32, about 2x the
  references) at about +0.3..+0.6 % mean PSNR, or cap 7 with C = 12 (about 1.5x) at about
  +0.4..+0.9 % mean.

### Cap 7 with `first_key_refine_cap_ref` 12: the adoption screen (2026-11-30 evening)

Owner-approved, `nceval.quick --key-size` at medium against main (70b730f0d), arm
`rate.key_cap_frames_first=7 rate.first_key_refine_cap_ref=12`, draw 2026-11-30, both chips.
Score = dJ + k dCPU, mean [upper bound]; key share = median first-key share of the 1 s buffer,
main -> arm; class = mean per-clip score on still (static, videocall) / moving clips.

| codec | verdict | score | dJ | dCPU c8i / c8g | key share | still / moving |
|---|---|---|---|---|---|---|
| H.264 | DOES NOT IMPROVE (stage 1) | +1.08 [+2.02] | +0.97 % | +0.38 / +0.44 % | 0.44 -> 0.27 | +1.39 / +0.87 |
| HEVC | DOES NOT IMPROVE (stage 1) | +0.63 [+1.48] | +0.63 % | -0.53 / +0.10 % | 0.42 -> 0.25 | +0.63 / +0.63 |
| VVC | DOES NOT IMPROVE (stage 1) | +1.08 [+2.26] | +1.07 % | -0.12 / -0.01 % | 0.43 -> 0.25 | +1.87 / +0.56 |
| AV1 | DOES NOT IMPROVE (62 clips) | +0.29 [+0.63] | +0.33 % | -0.38 / -0.33 % | 0.39 -> 0.22 | +0.77 / +0.00 |
| VP9 | NO VERDICT (c8g streams lost) | c8i +0.43 [+1.13] | +0.41 % | +0.16 / - | 0.44 -> 0.26 | +0.97 / +0.09 |
| AV2 | DOES NOT IMPROVE (stage 1) | +0.83 [+1.75] | +0.79 % | +0.28 / +0.06 % | 0.37 -> 0.20 | +1.46 / +0.42 |

- Cap 7 cuts the first key by about 40 % (to 1.4-1.5x the references) but costs more in J
  than the +0.3 allowance in every codec. Only AV1 is near it (mean +0.29, bound +0.63).
- J costs exceed the PSNR window costs (H.264 dJ +0.97 % against +0.93 % PSNR mean; VVC +1.07
  against +0.86), as the 11-25 screens found for smaller keys: the still classes still carry
  most of it in H.264, VVC and AV2.
- No codec passed medium, so the end-rung checks were not run. Nothing was landed;
  `rate.first_key_refine_cap_ref` stays default off. Cap 9 with C = 12 (half the PSNR cost)
  is the untested next step.

### Periodic keys: the current state (2026-11-30)

- **No refinement after a periodic key.** `first_key_mc_block_refine` fires only at
  `stats.frames == first_key_refine_frame`, the stream's frame 2.
- **What sizes a periodic key today:**
  - `key_step` (:1756): the finer of its budget's step (the key boost repaid over
    `key_repay_seconds`) and the inter level's quality, made finer on still scenes
    (`key_still_boost`) and per still block (`persist.reuse_keys` 2, `reuse.rs`);
  - bounded by `key_cap_buffer` (lifted toward `_still` on a fixed camera) and the key reserve
    (`key_reserve`: the inter frames before a key keep room for it);
  - key AQ (`key_aq_qp`, temporal persistence per block) is on at 4 rungs.
- **Prior work:**
  - Opus's 11-27 periodic-cap study (`periodic-key-cap-study-2026-11-27.md`,
    `feature/midkey-study`) found the cap binds only where the key is inherited, and that no
    allocation rule gave smaller keys at no loss.
  - Fable's `feature/fable-midkey` and `diag/midkey-diag` carry the WIP deferred keys
    (`persist.reuse_keys` 3), band-by-band refinement (`persist.reuse_key_spread`) and debt
    payment (`persist.debt`), all default off and unmeasured.
- **Refinement after every key, tried 2026-11-30** (`rate.key_refine_every`, a temporary build,
  not landed: the first key's refinement on frame K+2 after every key, the same per-block
  weights):
  - **3-frame test around frame 150** (H.264, HEVC, AV1 medium; 11 clips of 600 frames x 2
    rates): on still clips the reference at K+2 gains +2.7..+4.5 dB for +1..2.5 mean frames. On
    moving clips it gains +0.9..+3 dB for +4..+8 mean frames: break-even with a larger key in
    H.264, costly in HEVC and AV1.
  - **600-frame windows** (keys every 150, 11 clips x 4 rates, PSNR BD against the first-key
    bundle alone):
    - refinement after every key: H.264 +0.40 % (median; still +0.04, moving +0.90), HEVC
      -0.05 % (still -0.05, moving -0.00), AV1 +0.14 % (still +0.07, moving +0.36);
    - periodic cap 0.4 (share 0.35-0.39, against 0.41-0.63 now): H.264 +0.74 % (mean +2.21,
      moving +2.81), HEVC +0.16 % (+0.60), AV1 +0.36 % (+0.55);
    - cap 0.4 plus refinement: H.264 +1.22 % (+3.24), HEVC +0.25 % (+0.34), AV1 +0.68 %
      (+0.49).
  - **Reading:** the refinement's reference gain at K+2 does not carry over the GOP on still
    clips (+0.0 on windows), and it costs on moving ones. A history-gated version could at best
    bring moving content to 0, so it would gain nothing over no periodic refinement on this
    evidence.
  - Periodic keys on still content are already planned per block against the inter level
    (`persist.reuse_keys` 2, `key_still_boost`); that is the likely reason.
  - Not pursued further. Periodic key size is the allocation knob (`rate.key_cap_buffer`), and
    its cost curve is above.
- **The design the owner proposed:** the same two mechanisms at every key.
  - A uniform cap on the key.
  - A refinement frame after it, with weights from the measured history of the last GOP
    (persistence, camera, noise) instead of frames 1-2.
  - Tested with the same 3-frame RD method around a key at frame 150, then confirmed on
    windows with a key every 150.

### AV2 and VVC keys: where the gap is (2026-12-01, free)

**Method.** The cheaper-keys key loop (`kloop6.py`, scripts copied to
`~/nanocodec-data/scratch/keyav2vvc`):
- frame 0 of the 30 history clips, coded alone at 8 quantizers;
- build fbbaacdf, medium, on the build box;
- bits at equal J (thirds of PSNR-YUV, VMAF v1, MS-SSIM), where the base key is 0.15-0.5 of the
  1 s buffer;
- median [mean] over the clips; negative is cheaper; key CPU is a ratio within the run.

Windows are 150-frame CBR encodes under the benchmark's argv (`run3.py`), 30 clips x 4 rates, J
BD median [mean]. They use the owner's 12-01 rule: the first key keeps today's buffer share, and
the key's efficiency is banked as quality. Each arm's first-key prior
(`rate.first_key_bits_per_pixel`) is the codec's calibration times the arm's key bytes at equal
quantizer.

**AV2 against our AV1** (AV2 medium needs 3.6 % more bits than AV1 medium).
- *Which AV1 tools give AV1 its lead.* Each was switched off in AV1 medium; J % lost:
  - loop restoration (`av1.restoration` 0): +2.2;
  - angle deltas: +1.6 (AV2 has these);
  - transform-type search (`keyframe_tx_type_search` 0): +0.9;
  - CfL: +0.8;
  - filter intra: +0.0.
  - The four tools AV2's subset lacks (CfL, filter intra, the type set, restoration), all off
    together: **+3.7**, the whole gap.
  - AV2's sequence header turns CfL, MRL, the intra edge filter, IBP, DIP, MHCCP and the
    secondary transforms off. Intra keys code only DCT or ADST_ADST (`TxSetMode::IntraDctAdst`).
- *AV2 switches, one at a time* (J %, key CPU):
  - lambda (`av2.lambda_per_step_squared` 0.125): 0.10 -1.2, 0.08 -1.7, 0.135 (AV1's) +1.0;
  - key trellis lambda (`quant.trellis_key_lambda_scale`): 0.5 -1.1 (mean -0.5), 0.8 -0.4;
  - `quant.trellis_key_states` 4: -0.6 at 1.20x;
  - `av2.intra_rd_candidates` 4: -0.3 at 1.16x;
  - `av2.tcq` 1: -3.0 at 3.62x, every frame; pruned at 4 bits, -2.3 at 3.5x. A `key.` scope does
    nothing, because TCQ is a sequence flag.
  - key DC rounding +8, key rounding 56, `av2.key_dc_delta_q` -8: -0.3 each;
  - no effect: chroma candidates, layouts, plan chroma, deblock delta, CDEF sets, CCSO;
  - losers: trimming keys +1.6, no key trellis +3.4.
- *Bundles.* `key.av2.lambda_per_step_squared` 0.08 + `quant.trellis_key_lambda_scale` 0.8 +
  `key.av2.dc_rounding_delta_q7` 8 + `av2.key_rounding_q7` 56 + `av2.key_dc_delta_q` -8:
  - **-2.7 [-2.6] at 1.06x** (E1);
  - + `key.av2.intra_rd_candidates` 4: -3.1 at 1.24x;
  - + trellis states 4: -3.3 at 1.43x.
  - Every bundle codes 1.18x the bytes at equal quantizer: the lower lambda keeps more levels.
- *Windows* (first-key prior 0.015 x 1.176 = 0.0176):

  | arm | J median [mean] | first-key share | key dPSNR |
  |---|---|---|---|
  | E1 | **-0.57 [-0.49]** | 0.36 -> 0.36 | +0.03 |
  | E1, prior not recalibrated | -0.97 [-1.03] | 0.36 -> 0.43 | +0.78 |
  | E1 + rd 4 | -0.61 [-0.49] | 0.36 -> 0.35 | |
  | lambda and trellis only | -0.31 [-0.28] | 0.36 | |

  - Without the recalibration the cheaper key comes out 20 % larger: that is a key-size move,
    not this question.

**VVC against x265 slow and VVenC** (x265 slow -4.1 %, VVenC medium -18.0 % at 22x).
- *VVenC medium, one tool off* (J % lost):

  | tool | J % lost |
  |---|---|
  | intra multi-type tree (`--MaxMTTDepthI 0`) | **+7.2** |
  | dual tree | +2.4 |
  | DepQuant (with sign hiding) | +1.7 |
  | LFNST | +1.5 |
  | MIP | +1.0 |
  | CCLM | +1.0 |
  | MRL | +0.5 |
  | ISP | +0.4 |
  | JCCR | +0.3 |
  | ALF | +0.9 |
  | CCALF | +0.0 |
  | CTU 64 | +0.0 |

  - With all of our missing tools off together (MTT, LFNST, MIP, CCLM, MRL, dual tree, DQ,
    CCALF, JCCR, CTU 64), VVenC loses **+16.6**. That is within 1.4 % of our VVC medium, so our
    search is at VVenC's level on the tools we have. Its lead is the toolset.
- *Our switches, one at a time* (J %, key CPU):
  - `vvc.trellis_key_lambda_scale` (0.5): 1.0 -0.7, 1.4 -1.1 (mean -0.6), 0.35 +0.8;
  - `vvc.isp_modes` 2: -1.1 at 1.19x;
  - `vvc.rd_candidates` 6 / 8: -0.3 / -0.5;
  - deblock offsets -2: -0.3 (a stream-wide PPS value);
  - `vvc.chroma_qp_offset` -3: -0.6 (stream-wide);
  - losers: `vvc.mts` 1 +1.4, `vvc.isp` 0 +2.0, `planner.intra_bias` 1100 +1.5, ALF off +1.0.
  - `vvc.dep_quant` 1 loses +5.9. Its lambda and key scales move it only to +3.0 (lambda 2 or
    key scale 1). The 11-20 ledger rows found the same (+6.5 %). It needs a better rate model in
    `dep_quant.rs`, not a setting.
- *Bundles:*
  - trellis 1.0 + rd 6 + deblock -2: -1.8 at 1.11x;
  - + ISP 2: -2.4 at 1.24x;
  - + chroma -3: -3.1 at 1.30x.
  - These code 0.94x the bytes at equal QP.
- *Windows:* the key-only gain does not reach the stream.

  | arm | J median [mean] | note |
  |---|---|---|
  | key only: trellis 1.0, rd 6, ISP 2 (prior 0.0617) | -0.29 [-0.18] | noise |
  | rd 6, ISP 2 only (prior 0.0656) | -0.08 [-0.30] | |
  | + deblock -2 | +0.20 [-0.02] | deblock -2 alone +0.28 [+0.21] |
  | chroma QP offset -3 alone (stream-wide) | **-1.47 [-1.09]** | PSNR-YUV -2.6, VMAF -2.9, MS-SSIM +2.3 |

  - The chroma offset is a stream-wide chroma/luma trade, not key work: still clips -0.67,
    moving -1.30. MS-SSIM (luma) loses +2.3, so it needs its own screen with the class guards.

**Readings.**
- AV2: parameter values, not tools, explain most of the gap on the key alone (-2.7 of 3.6).
  E1 is a candidate for the adoption screen. The rest is AV1's restoration, type set and CfL.
  The cheapest build of those is the full intra type set on keys: `TxSetMode::Full` with the
  mode-dependent `EXT_NEW_TX_SET` index (the general decoder has the table, `INTRA_TYPES`), worth
  about 0.9-1.2 % if AV1's share carries.
- VVC: no setting is worth a screen except perhaps chroma -3. To beat x265 slow, VVC needs
  intra MTT (7.2 % in VVenC), then dual tree and LFNST.
  - Our intra search is square-only (`intra.rs`, `cu_trial.rs`).
  - The coding tree codes MTT only in inter slices (`coding_tree.rs`).
  - So intra MTT needs rectangular intra prediction (wide angles), transforms, MPMs and ISP, and
    key-plan shapes (`planner.key_rd_shapes`).
- Screen cost (dry run, 12-01 draw, 16 + 44 clips, both chips): AV2 E1 and the VVC key bundle
  each ~22 min, ~$0.55.

### Cheaper keys: per-bit efficiency (2026-12-01)

Detail: `docs/analysis/cheaper-keys-2026-12-01.md`. Harness (reusable, kept):
`~/nanocodec-data/scratch/cheapkeys` (`kloop6.py` single-frame key loop with the references,
`an_k6.py`; `run3.py` / `an_w.py` CBR windows with J; `rrun.sh` / `rwin.sh` build-box runners).

- **Learn from the record first.** 358 ledger ideas and five studies were inventoried
  (analysis doc section 1). Closed for good: bit allocation inside the key (oracle under 1 %;
  key AQ neutral twice), key quantization settings, coarse key plus refinement in every form.
  The usual "key efficiency gains nothing" verdict came from rate control: it codes a cheaper
  key at the same quantizer, so the key comes out smaller and the stream gains little.
- **Today's per-bit gap** (frame 0 of the 30 history clips coded alone, bits at equal J at the
  key sizes we code, medium against the references; negative: the reference is cheaper):
  - H.264: x264 medium **-7.6 % at 0.72x our key CPU**, veryslow -11.5 % at 1.7x;
  - HEVC: x265 medium -1.7 % at 1.4x; AV1: SVT-AV1 p8 +3.6 % at 0.86x, p4 -5.5 % at 3.1x;
    VP9: libvpx good 2 -0.5 % at 2.5x. These three are level with their references;
  - VVC: VVenC medium -18.3 % at 21x, x265 slow -4.1 % at 1.6x; AV2: our own AV1 medium -3.6 %.
    Both are behind our older codecs (another agent's from 12-01).
  - The key RD search's cheapest form now saves 1.2-2.5 % for 1.4-1.7x key CPU: not re-screened.
- **H.264's gap, located and fixed with settings** (analysis doc section 4):
  - closed `I_NxN` gates: 2.5 % (the lambda gate at 0.3 on keys, 1.14x key CPU);
  - no intra trellis: 3.5 % at lambda ratio 0.4. **The earlier "no effect" tests (11-21, 11-28,
    11-29) all ran at ratio 1**, where MS-SSIM loses 3 %. `Intra_8x8` carries it (-2.4 % at
    1.13x); `I_16x16` trellis and 4 states are worthless;
  - key deblock offsets -2 / -2: 0.7 % for nothing;
  - overspend: `Intra_4x4` modes by RD with 5 candidates buy 0.5 % for 19 % of the key's time.
    On keys only: the same cut on P frames loses 0.30 % J.
  - **K1** (block modes by SATD over all nine, gate 0.3, `Intra_8x8` trellis 0.4, deblock -2):
    **-7.8 % key bits at 1.05x key CPU**, x264 medium's efficiency. Without the trellis -4.7 %
    at 0.90x; with the `Intra_4x4` trellis -8.5 % at 1.22x.
- **In the stream** (30 clips x 4 rates, 150 frames, J from PSNR-YUV, VMAF v1, MS-SSIM):
  - K1 as is: J -0.35 %, first key share 0.43 -> 0.41 (rate control does not re-spend);
  - **K1 with H.264's first-key estimate recalibrated (0.072 -> 0.0664): J -0.91 %** (still
    -1.3 %), share unchanged 0.43, key +0.3 dB;
  - 450 frames with periodic keys (12 clips): K1 -0.70 %, periodic keys x0.975.
  - Owner decision 2026-12-01: take the recalibrated form (share stays about 0.43, the saving is
    banked as J); the smaller-key trade is a separate question.
- **Screened and landed for medium, slow and slower** (2026-12-01, draw 2026-12-01, both chips):
  medium IMPROVES THE FRONT, mean -0.31 (upper -0.10), dJ -0.54 %, dCPU +1.11 / +0.95 %; slower
  stage 1 -0.20 (upper +0.05), dCPU +1.49 / +1.00 %. **Veryfast fails on CPU** (+0.29: dJ
  -0.30 %, dCPU +1.32 / +2.04 %): the key set makes its key x1.56. Veryfast, faster and fast pin
  the earlier key until the key path is cheaper.
- **The fast end, stage 1** (16 clips, both chips): faster K1 +0.43 (gate 0.7: +0.34), fast K1
  +0.22 (gate 0.7: +0.06), all on the key's CPU (+0.3..+1.4 %) with dJ within noise of zero;
  veryfast with only deblock -2 and all modes ranked passes stage 1 at -0.05 (c8g +0.03), not an
  adoption. The fast rungs wait for the kernel agent's cheaper key path, then full K1 is
  re-screened from veryfast up.
- **Exact key-path speed-ups landed** (6f2cc9fe8): one RD candidate scans instead of sorting,
  `Intra_8x8` RD squared error through the nc-dsp kernel: medium key -2.3 % instructions.
- **Measure key CPU as key-frame time** (the rate log's frame 0, or callgrind of one key frame):
  the single-frame loop's whole-process time said 1.05x where the key was x1.3-1.6.
- **Landed default off** (441d56b0d, 387/387 identical): `decision.intra_split_key_scale`, and
  the H.264 intra trellis's key-only scope (it no longer needs `quant.trellis`, so veryfast and
  faster take the same key values).
- **The shared key-trellis lambda** (`quant.trellis_key_lambda_scale`) is at its optimum in HEVC,
  AV1 and VP9; AV2 may take 0.6 for about 0.5 %.
- **Killed with free oracles** (analysis doc section 5): a causal temporal filter on the periodic
  key's source (key bytes x1.00, the clips carry no temporal noise), a noise floor on the key
  step, a superres AV1 key (worse at our sizes; libaom's own gains at most 5 % at cap 5-7).
- **The fireworks clip** is allocation, not coding: its keys are 7-12 dB finer than the level
  the scene sustains.

### AV2 and VVC keys: screens, landings and the next tools (2026-12-01, later)

**Screens** (draw 2026-12-01, both chips; results in `~/nanocodec-data/scratch/keyav2vvc/scr_*.json`;
about $2.6 against a $3 approval). Mean score [upper bound]:

| change | medium (60 clips) | end rungs (stage 1, 16 clips) | landed |
|---|---|---|---|
| AV2 E1, prior recalibrated (key-size bar) | IMPROVES -0.20 [+0.02]; dJ -0.17 %, dCPU -0.24 / -0.34 % | faster -0.38 [-0.07], slower +0.09 [+0.44] | 0e4cc8fb3, every rung |
| VVC `vvc.chroma_qp_offset` -3, stream-wide (unify bar) | IMPROVES -1.18 [-0.70]; dJ -1.20 %, dCPU -0.07 / +0.00 % | faster -0.44 [+0.70], veryslow -0.83 [+0.18] | 1e84f851b, every rung; fast and faster lose their -1 pins |

- E1 passed under the key-size bar its approval named. It does not make keys smaller: its upper
  bound (+0.02) is just above the strict bar of 0.
- Each landed default is byte-identical to its screened arm at every rung (crowd_mot17_09,
  encoder-info SEI off; the SEI carries the preset text, so fast and faster differ with it on).
- The VVC tx64 round-trip test no longer asks QP 22 to save bytes on its gradient (813 against
  802 bytes): the finer chroma makes a 64x64 CU's chroma unit cost more. QP 37 and 51 still save.
- **Chroma offsets across codecs, after the landing.** In octaves of step:
  - H.264, HEVC and VVC: -3 QP (-0.5 octave);
  - AV1: -32 qindex (about -0.67 octave);
  - AV2: -16 qindex, plus -12 ramped in over qindex 120..180 (about -0.67, up to -1.2 at coarse
    keys);
  - VP9: -14 at medium, -8 default, -11 at veryfast (about -0.3).
  - VP9 is the outlier and the next uniformity check.

**The AV2 RD weighting fix** (62a6af408 from `av2-review-a-lambda`, landed as 501923d7f).
- Node trials now price at the block's lambda. It was landed as a correctness fix, without needing
  a win (owner).
- Streams change on faster, slow and slower (36 of 45). Landing conformance: 46/46.
- Free windows (150 f CBR, 30 clips x 4 rates, J BD fix against no fix): faster +0.00 [+0.12],
  slower +0.07 [+0.16]. Key share unchanged. Within the window loop's noise, so there was nothing
  to recover by retuning.

**AV2 key gap, re-measured on main with E1** (keys alone): AV1 medium now needs only **1.1 % fewer**
bits at equal J (was 3.6 %). AV1 is 1.15x the key CPU.

**The full intra transform set on AV2 keys, built and measured, not landed**
(`feature/av2-key-txset`, `av2.intra_tx_types` 2):
- **What it is:** `reduced_tx_set_used` 0 on key frames. The winner is recoded with each 2-D type of
  its mode's `EXT_NEW_TX_SET` row, one type for the whole block. The 1-D types are left out: our
  coefficient coder has no row or column scans.
- **One table:** `tx_type::INTRA_MODE_TYPES`, which the general decoder now also reads.
- **Checks:** streams identical when off (45/45). With it on, conformance passes, 46/46 bit-exact in
  every decoder.
- **Keys alone, against medium:** +0.3 % J at 1.29x key CPU, so no gain. At faster: -0.1 % at
  1.37x. With no retry at all (DCT only) it is +0.4 %, so the existing ADST_ADST retry already
  holds what a whole-block type choice gives.
- **Why AV1 gets 0.9 % here:** it chooses a type per transform inside its search. The next form to
  try is a greedy per-transform choice in `code_intra_plane`: each transform takes the cheapest
  type of its row by distortion + lambda x its bits. About half a day.
- It is not landed, because default-off code with no gain would be dead code.

**The disabled AV2 tools: cost before building.**
- Enabling any of them in the sequence header sends all our streams down the general decode path:
  the subset parse rejects them. That decoder already reads CfL, MHCCP, MRL, the edge filter, IBP
  and IST.
- The encoder must predict with the decoder's kernels (`nc_dsp::av2_dec::ipred`); our own
  `intra_prediction/av2.rs` has none of these tools.

| tool | expected gain (evidence) | encoder work | decoder and conformance | CPU |
|---|---|---|---|---|
| CfL (explicit; implicit is cheap on top) | ~0.8 % key (AV1 ablation) | chroma CfL candidate: the luma downsample (decoder kernel), the alpha search (AV1's `cfl_best_alpha` if the alpha scale matches), the `is_cfl` / type / alpha syntax and models; ~500 lines, about 1 day | general path (exists); avmdec and dav2d through landing conformance; decode speed of our streams on the general path to measure | +3..5 % key |
| intra edge filter (+ upsampling) | unknown, ~0.3..0.8 % (AV1 practice) | every directional prediction through the decoder's edge preparation; ~200-300 lines | as above | every intra prediction, P frames too |
| MRL | ~0.5 % all-intra (AVM CTC order) | lines 1..3 for directional winners, `mrl_index` syntax; ~300 lines | as above | +10..20 % key |
| loop restoration | ~2.2 % key (AV1 ablation, the largest) | Wiener / self-guided search | **the general decoder rejects restoration units**: decoder work too; several days | |

- **Recommended order:** CfL first, then the per-transform type choice, then the edge filter. No
  AVM encoder is in the anchors, so each tool can only be sized by building it.

**Chroma from luma on AV2, built and landed default off** (`feature/av2-cfl`, `av2.cfl`,
`av2.cfl_trial_gate` removed 2026-12-02, param purge round 2; 12-01):
- **What it is:** `enable_cfl_intra` with the 2x2 mean filter. After an intra block's final luma
  coding, its chroma tries chroma from luma: the best signalled slopes (up to 8/8 per plane, by
  prediction error through the shared `nc_dsp::cfl_sse` kernels, now bounded per codec), or with
  `av2.cfl` 2 also the implicit fit. The best candidate by error + λ x bits is coded once and kept
  if the block's estimated bits and chroma error beat the chosen chroma mode. The gate is AV1's
  rule: only where the prediction gains on the flat edge DC by more than gate x λ x its bits.
  Prediction: the decoders' kernel for the implicit fit; signalled slopes through the shared
  rounding on an AC computed once per block (`crates/nc-av2/src/cfl.rs`, tested against the kernel).
- **Checks:** off, every AV1 and AV2 preset is identical (135/135); on (1 and 2), landing
  conformance 46/46 bit-exact in avmdec, dav2d and ours.
- **Keys alone** (30 clips x 8 quantizers, medium; median [mean]; key instructions by callgrind of
  frame 0, 3 clips):

  | arm | key bits at equal J | key instructions |
  |---|---|---|
  | `av2.cfl` 1, gate 0.5 | -0.6 [-0.8] | x1.05 |
  | `av2.cfl` 1 | -0.5 [-0.7] | x1.09 |
  | `av2.cfl` 2 | -0.9 [-1.5] | x1.155 |
  | `av2.cfl` 2, gate 1 | -0.5 [-0.7] | |

  The implicit fit's gain needs it ungated; its cost is the decoders' kernel (about 9 % of the key).
- **Windows** (150 f CBR, 30 clips x 4 rates, priors recalibrated, first-key share 0.36 held):
  `av2.cfl` 2 J **-0.30 [-0.32]** (still -0.60, moving -0.18); 1 with gate 0.5 -0.14 [-0.27].
- **Our decoder:** at first the CfL flag sent every stream down our general decoder (x1.6 decode
  instructions, 60 f, 2 clips: the path, not CfL itself). The fast (subset) path takes CfL since
  Gemini's commit after this one: CfL streams decode in -0.06..+0.62 % of the instructions of
  the same content without it.
- **Windows on the fast-path head:** `av2.cfl` 2 J -0.27 [-0.20]; 1 with gate 0.5 -0.04.
- **Local screen** (`av2.cfl` 2, first-key prior 0.0174, draw 2026-12-01, 60 clips, PC timing):
  medium DOES NOT IMPROVE, mean +0.09 [upper +0.29], dJ -0.07 %, dCPU +1.30 %; faster NO VERDICT
  (time and instructions disagreed), mean +0.06 [+0.25], dJ -0.45 %, dCPU +3.05 %; slower not
  judged (`KeyError('untimed_reason')` in the screen tool). The window gain does not survive
  the screen's ladder; CfL stays off. A cheaper search (the implicit fit without the decoders'
  kernel) is the lever if it is revisited.
- **Fast-path decoder (2026-12-01):** subset parse (`sequence.rs`, `general/subset.rs`,
  `intra_modes.rs`, `tile_decoder.rs`) now accepts `enable_cfl_intra = 1` (2x2 mean) and decodes
  explicit and implicit CfL via `nc_dsp::av2_dec::ipred::cfl_pred_420`. Landing conformance:
  46/46 bit-exact in avmdec, dav2d, and ours for both `av2.cfl=1` and `av2.cfl=2`. Decode
  instructions (60 f, 2 clips, callgrind): `ho_caltech_set08_v005` −0.01% (`cfl=1`) / −0.06%
  (`cfl=2`), `ho_epic_kitchens_p03_111` +0.52% (`cfl=1`) / +0.62% (`cfl=2`) vs `cfl=0` (down from
  ×1.6 on the general path). Fuzz seeds in `~/nanocodec-data/fuzz/av2-cfl/seeds` (43 seeds).

**Per-transform intra luma type choice, built and parked** (`feature/av2-txtype-2`, 10b25c575,
`av2.intra_type_per_transform`; 12-01):
- **What it is:** the key intra retry gives each luma transform its cheapest allowed type (DCT or
  ADST_ADST under `TxSetMode::IntraDctAdst`), by the coefficients' estimated error + λ x their bits
  in the transform's contexts, as AV1's `rank_key_tx_types`, instead of ADST_ADST for every
  transform. No decoder change.
- **Checks:** off, 45/45 AV2 streams identical; on, landing conformance 46/46 bit-exact.
- **Keys alone** (30 clips x 8 quantizers; key instructions by callgrind, 1 clip): medium -0.1
  [-0.2] % bits at x1.015; faster -0.5 [-0.5] at x1.058. Bytes at equal quantizer x1.000 / x0.998.
- **Parked:** with two types the per-transform choice adds little to the whole-block retry. AV1's
  0.9 % comes from its fuller type set; AV2's (mode-dependent `EXT_NEW_TX_SET`, `TxSetMode::Full`)
  needs the subset decoder to read it (`feature/av2-key-txset` has a whole-block version of both
  sides). That is the next step if the type set gets a decoder owner.

**Leads noted (coordinator, 12-01):**
- AV2 faster spends 8.9 % of its instructions in the CDEF search.
- AV2 quantizer matrices (`av2.qm_*`, flat in every preset) have never been screened. The TCQ+QM
  fix (127a65a0d, 8f260f4c7) makes them screenable.

### Key policy against the references (2026-12-02)

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

Brief (external diagnosis, to test): our keys are no less efficient than SVT-AV1 / x265 / libvpx
at equal quantizer; the gap is rate-control policy. Levers: a first-key cap of 7-9 with
`rate.first_key_refine_cap_ref` 12; a tighter AV1 periodic cap; less `key_quality_match` /
`key_still_boost` on periodic keys. Already in this record: cap 7 + C 12 failed every medium
screen (11-30); cap 9 + C 12 was the untested next step; `key_quality_match` off on periodic keys
changes nothing (11-27 ledger: streams almost identical); periodic cap 0.4 cost H.264 +0.55, VVC
+0.48..+0.74, AV1 +0.84..+2.22 on earlier screens.

**Window results withdrawn (owner order, 2026-12-02: no ad-hoc measurement scripts; quality and
CPU only from `nceval.quick`, the `nceval` point engine and `metrics.py` every-frame scoring).**
The first rounds here used the cheap-keys window script (`run3.py`, a copy of
`~/nanocodec-data/scratch/cheapkeys/run3.py`). It scored MS-SSIM on every 8th frame from frame 0,
so frame 0 weighed 1/19 of the 150-frame MS-SSIM mean instead of 1/150 (the benchmark scores every
frame). Its results (cap 8 / 9 / 10 with C 12 and C 16, periodic caps 0.5-0.7, `key_level_finer`
and `key_still_boost` splits) are invalid and are not quoted; the script was deleted. The same
subsampling is in the scratch copies `cheapkeys`, `keyav2vvc`, `av2cfl`, `av2-parity`,
`vvc-intra-tools` and `toolsearch` (`run3.py`, every 8th frame) and `chroma-gm/fj.py`
(`MS_SSIM_SUBSAMPLE` 5). None is repository code. Window figures in "Cheaper keys" and "AV2 and
VVC keys" above came from that script and carry the same bias (toward better first keys).

**Local screens** (`nceval.quick --local --key-size`, draw 2026-12-02, PC timing, k 0.141 at AV1
medium; one local screen at a time on the PC; built from the commit, so valid):
- AV1 medium, `key_level_finer` 3 -> 0 with `key_still_boost` 6 -> 0 (main 86412a672):
  **IMPROVES THE FRONT** under the key-size allowance, 62 clips, mean +0.10, upper bound +0.21;
  dJ +0.07 %, dCPU +0.22 % (instruction check agrees). Run
  `20261202-081451-av1-medium-8e3381a7`. `key_level_finer` 0 is H.264's value on every rung and
  the engine default. Periodic keys x0.836 (mean of 144 keys in the screen's own long-window
  streams, `frame_bytes` of base against candidate), first key unchanged.
- AV1 medium, `key_level_finer` 0 alone (main 8e57aacf9): **IMPROVES THE FRONT**, 62 clips, mean
  +0.06, upper bound +0.14; dJ +0.01 %, dCPU +0.27 % (instruction check: time -1.55 %,
  instructions +0.00 %). Run `20261202-095002-av1-medium-eb5a7447`. Periodic keys x0.892 (median
  x0.918), first key unchanged. `key_still_boost` 0 on top takes them to x0.836 for +0.04 more;
  it stays at 6 here because every other codec keeps 4-6 (uniformity), and a still-boost change
  belongs to all codecs together.
- End rungs of `key_level_finer` 0 alone (main 8e57aacf9, 62 clips each, both IMPROVES THE FRONT
  under the allowance): slower mean +0.01, upper bound +0.05 (dJ +0.01 %, dCPU +0.02 %; periodic
  keys x0.911); fast mean +0.09, upper bound +0.19 (dJ +0.05 %, dCPU +0.29 %; periodic keys
  x0.875). Runs `20261202-100005-av1-slower-eb5a7447`, `20261202-103209-av1-fast-eb5a7447`.
  All three screened rungs pass, so it would be on throughout (AV1's `key_level_finer` 3 removed
  from its DEFAULT_PARAMS and slower.toml; `preset_identity`: medium, fast, slow and slower
  change, 85/90 identical). **Landed 12-02 (later):** the `static_recovery` failure below is
  main's own, not this change's. Main has failed `av1_static_content_recovers_from_a_starved_key`
  since 4c1deb0e1's verify (12-01 23:07) with exactly the same numbers (Default 39.55 against
  40.00, Fast 39.69 against 40.48), and `key_level_finer` 0 leaves them unchanged. The cause is
  analysis on the reconstruction (fc65ea377 at medium, 30efad98d at fast; see "The AV1
  static_recovery failure on main" below). The earlier reading, kept for the record:
  **it fails `static_recovery`**
  (`av1_static_content_recovers_from_a_starved_key`, AV1 fast): after the starved requested key
  at frame 16 (28.5 dB), the static half recovers to 39.69 dB at frame 17 and stays there to
  frame 39, 0.79 dB below the undisturbed stream's 40.48 (bound 0.5). The Default passes at 0.45
  (40.00 against 39.55). With `key_level_finer` 3 the requested key's quality target is 3 QP
  finer, and the reuse term's refinement after it reaches the undisturbed level; at 0 it stops at
  the inter level and holds there. That is a lasting loss on still content after a
  loss-recovery key, which the screens do not measure. The fix, if wanted, is in the reuse term
  (refine degraded still cells toward the quality they held before the key, not the key's
  target), then re-screen; branch `key-policy` holds the preset change uncommitted.
- **The recovery shortfall, traced (12-02, the reuse term's plan printed in the test; no fix
  landed).** After the starved key (AV1 Fast with `key_level_finer` 0), frame 17 plans every
  still cell at its reuse price, -12.5 QP from the inter level (step 16.75 -> about 4, expected
  error about 1.3), with a target of 0.7-1.8 (the error at the inter level, better than the
  pre-key error of 4-15). The coded result is 39.69 dB (mean error about 7), and since that is
  within the measurement spread of the pre-key error the cell counts as back and is not refined
  again. So the shortfall is not the term's target: the planned offset is not realised. Not yet
  determined where (candidates: AV1's delta-q pooled over the 64x64 superblock, which in this
  128x64 test spans static and moving columns; the frame quantizer rising to pay for it).
  An aim-at-target variant of the refinement (the finer of price and the step back to the
  target, `persist.reuse_restore_aim`) changes nothing here (its aim is 0 QP: the target is the
  at-level error) and was not kept (`~/nanocodec-data/scratch/key-policy/reuse-restore-aim.patch`).
- **Where the planned refinement goes (12-02, AV1 Fast, `key_level_finer` 0, the test's starved
  stream; superblock qindex printed in `delta_q.rs`, per-cell error in the test):**
  - The superblock delta-q is applied as planned. The engine pools the reuse offsets over each
    64x64 superblock by their mean; the static superblock (56 static + 8 moving columns) gets
    -69 qindex, and frame 17 codes it at qindex 68 (`delta_q_res` 2 rounds by at most 2). The
    moving superblock stays at 136. No clamp binds. It is not a superblock artefact of the test:
    the pooled offset reaches every static cell.
  - The frame quantizer does rise: frame 17's base qindex is 136 against 127-129 on the
    undisturbed stream's neighbours (the key's loan being repaid), so the refinement lands 8-9
    qindex coarser in absolute terms than planned against a normal frame.
  - Every static cell is refined, uniformly: mean squared error 2.5-11.6 per cell (about 7) at
    frame 18, against 3-17 (about 5.8) on the undisturbed stream and 10-34 without the term. No
    cells are left behind.
  - So the shortfall is AV1's inter residual at qindex 68 over a 28 dB reference landing at
    about 7, where the first key at qindex 75 (intra) held about 5.8, and where the reuse term's
    model (uniform quantiser, step^2/12) expects about 1.3. Once within the measurement spread of
    the pre-key error the cell counts as back and is not refined again.
  - H.264, HEVC, VP9 and AV2 pass this test with `key_level_finer` 0 (the full run before the fix
    attempt: 12 of 13 tests pass, only AV1's fails); H.264's and VP9's starved streams recover
    above the undisturbed level (H.264 47.15 against 36.34 dB, VP9 44-51 against 42-44).
  - Levers, not tried: calibrate the reuse term's expected distortion per codec (AV1's inter
    rounding leaves about 5x the uniform model's error), or price the refinement against the
    inter level instead of the risen frame quantizer for AV1 (`persist.reuse_level_price`).
- **What AV1 codes on the refinement frame, and the cause (12-02, block dump in the test).**
  - Nothing zeroes or skips the residual. The 13 static-superblock blocks (12 at 16x16, one
    32x32) are all inter at about zero motion, not still-skipped, not split; luma eob 177-256
    (mean 258 summed over the 32x32 at fast, 247 at medium); `drop_unprofitable_luma_residual`
    drops nothing. Turning off `quant.rd_trim`, `av1.pre_tx_skip`, the 16x16 partial forward
    transform, or raising `av1.inter_rounding_q7` to 64 does not lift the recovered quality (fast
    39.13-39.69, medium 39.55 throughout). No fast-preset shortcut is the defect.
  - **The planned depth is diluted by pooling.** Each static cell is planned at -12.5 QP, but the
    engine pools the reuse offsets over AV1's 64x64 superblock by their mean
    (`aq.rs::plan_reuse_only`), and cells without an offset count as 0: the moving column (8 of 64
    cells) and the two top cell rows, which were not candidates on frame 17. The superblock gets
    **-8.6 QP at fast (-7.0 at medium)**; `native_offset` turns that exactly into qindex 136 -> 67
    (AC step 200 -> 74, ratio 0.370 = 2^(-8.6/6)). The delivered step is therefore about 1.8x
    coarser than planned, which is the error (about 7 against the model's 1.3, 3.3x in squared
    terms, the rest the frame quantizer's rise).
  - H.264 pools over 16x16 (2x2 cells), so the dilution is small there; HEVC and VP9 also pass.
    The same dilution applies at AV1 medium (-7.0 QP), whose shortfall is 0.45 dB, just inside
    the test's 0.5.
  - It is not only a test artefact: on real content any 64x64 superblock mixing refined still
    cells with moving or unrefined cells gets the diluted mean. Levers: pool AV1's superblock by
    the refined cells' offset (or their bit-weighted mean) rather than over every cell, or let a
    pooled-away refinement count as not attempted so the cell is refined again.
  - Not determined: why cell rows 0-1 were not candidates on frame 17.
- **The AV1 static_recovery failure on main (12-02).** Confirmed on main 828ebe9fc. The hourly
  verify logs pass up to 90d9c70c3 (12-01 22:28) and fail from 4c1deb0e1 (23:07); of the 13
  commits between, fc65ea377 turned `analysis.recon_reference` on at AV1 medium (30efad98d at fast
  12-02 03:46). With `analysis.recon_reference` 0 on main the test passes (starved stream frame
  17: 45.27 against 40.00 Default, 44.46 against 40.48 Fast). The mechanism, printed in the reuse
  term: against the reconstruction, pre-analysis' `is_static` compares a block with the starved
  key's reconstruction, so the key's own coding error counts as change. On frame 17 the top two
  cell rows and four cells at the moving edge are not static, their still runs reset to 0
  (`StillMap::update`), the reuse term forgets their history (`ReuseTerm::track`, run 0) and they
  are not refinement candidates: 36 of 56 cells are planned, against all 56 with analysis on the
  source. The 36 then lose depth to the superblock mean (-12.5 planned, -8.6 applied at Fast).
  The still runs the reuse term reads (persistence of the source) need the source's own change,
  not the change against the reconstruction.
- **Fixed (eaf5efab7, 12-02):** the still tracker also keeps runs from the source's own change
  when matching against the reconstruction (`StillMap::source`, `StillMap::persistence`), and the
  reuse term reads those. `static_recovery` 13/13 again. Only AV1 fast and medium streams change
  (`preset_identity`). Long-window fast loop at AV1 medium (ranking): 1/150 +0.36 [-0.68, +1.78],
  1/300 -0.25 [-0.96, +0.74], mean +0.05; periodic keys x0.88 / x0.86. Landed as a correctness fix.
  Local adoption screens (`--key-size`, draw 2026-12-02, 62 clips, eaf5efab7 against its parent):
  medium IMPROVES THE FRONT, mean -0.09 [upper +0.09], dJ -0.09 %, dCPU +0.03 %; fast IMPROVES THE
  FRONT, mean -0.09 [+0.10], dJ -0.09 %, dCPU -0.06 %. Periodic keys x0.92 at both, first key
  unchanged (runs `20261202-130852-av1-medium-62cec954`, `20261202-131809-av1-fast-62cec954`).
- **Superblock pooling over the refined cells only: built, not landed.** Pooling the reuse offsets
  of a quantizer square over the cells that carry one (`Pool::Carried` in `aq.rs`) fails
  `h264_layered_streams_recover_at_the_next_base_frame` (frame 20: 42.69 against 45.41 dB, bound
  2.5); every other recovery test passes. Not yet understood (in layered H.264, held cells'
  positive offsets and refined cells' negative ones share 16x16 squares, and the carried mean
  weighs them differently). Parked as
  `~/nanocodec-data/scratch/key-policy/reuse-pool-carried.patch`.
  - A refinement-first variant (a square with any refined cell pools its refined cells only,
    else its held cells) fails both layered tests: H.264 frame 20 46.46 against 51.63, AV1 frame
    32 49.26 against 53.89. The undisturbed layered streams themselves move up 5-6 dB (H.264
    45.41 -> 51.63): undiluted offsets change how hard every layered stream refines still
    content, not only recovery. That is a stream-wide behaviour change in every codec with
    quantizer squares larger than a cell; it needs its own design and screens, not a
    recovery-test fix.
- AV1 medium, first-key cap 10 + C 12 (main 8e57aacf9): **DOES NOT IMPROVE**, 62 clips, mean
  +0.10, upper bound +0.30 (not below the +0.30 allowance); dJ +0.06 %, dCPU +0.23 %. First key
  x0.844 (share 0.39 -> 0.32). Run `20261202-105354-av1-medium-32289e92`.
- H.264 medium, first-key cap 10 + C 12 (main 8e57aacf9): **DOES NOT IMPROVE**, 62 clips, mean
  +0.18, upper bound +0.42; dJ +0.09 %, dCPU +0.37 %. Run `20261202-110553-h264-medium-32289e92`.
- **Reading.** The external diagnosis holds as a description (the gap is allocation, not
  per-bit efficiency: that was already established 11-29..12-01), but no first-key cap under 12
  passes the +0.3 allowance on the screen in AV1 or H.264, even with the deeper refinement: the
  cost sits on still and fixed-camera clips that inherit the first key. Periodic-key policy has
  one near-free lever (`key_level_finer` 0 in AV1, about -11 % periodic key bytes), blocked by the
  starved-key recovery test until the reuse term refines toward the pre-key quality.
- AV1 medium, first-key cap 9 + C 12: **DOES NOT IMPROVE**, 62 clips, mean +0.17, upper bound
  +0.45 (allowance +0.3); dJ +0.14 % (median 0.00), dCPU +0.15 %. Run
  `20261202-091245-av1-medium-31793954`. Still and fixed-camera clips carry it
  (fit_static_chirla006c3 +4.0 %, two roundabout drone clips +3.9 / +2.7, a slow-motion indoor
  phone clip +3.0, pool_chad_3_086 +1.9, vidyo1 +1.5) against moving clips down to -3.7: as with
  cap 7 (11-30), the cost is where the first key is inherited.
  First key x0.767 (share 0.39 -> 0.29) in the screen's streams.

### Dead ends

**Removed 2026-11-30:**
- `rate.key_cap_gop`: off everywhere. Measured +1.8 / +2.5 % (11-09) and as a layered-pulse
  cap at +12..+17 % J (11-16).
- `rate.key_recode_miss` with `rate.key_plan_first`: off everywhere. The key size re-code
  measured +0.36..+1.82 % J (11-21); the plan-first coding served only it.

**Delete candidates** (off everywhere with negative or no evidence):
- `rate.key_boost_ln_interval` and `rate.key_level_finer_ln_interval`: no ledger evidence.
- `rate.key_repay_still_*`: no evidence.
- `rate.first_key_full_motion` and `_fixed_camera`: held at +0.06.

**Kept as switches** by owner decision:
- `rate.key_hold_still`, a buffer and latency option;
- `rate.first_key_model` (pending the recalibration result).

## Measurement lessons that bear on key-size decisions

- The old 12-clip screen cannot separate typical effects from noise (per-clip SD ≈ 2.5× the
  effect; 50 % of null changes passed): `docs/analysis/screen-reliability-2026-11-29.md`.
  Use the 64-clip sequential adoption screen (`nceval.quick` default, `--key-size` for the
  allowance).
- Bundles that only work together must be screened together (R2 is the example).

## Open (2026-11-30)

- **The uniform first key is landed** (item 16) for H.264, HEVC, VVC, AV1 and AV2.
  - End-rung stage-1 checks are running; a rung worse than +0.3 gets pinned off.
  - VP9 waits on the refinement-frame re-code fix (bound the frame shift by the buffer room),
    which also saves CPU in the others.
- **Periodic keys:** refinement after every key does not pay (rejected). The size is the
  allocation knob `rate.key_cap_buffer`, one uniform value. The owner decides it from the cost
  curve above (0.4: H.264 +0.74 %, HEVC +0.16 %, AV1 +0.36 % median PSNR BD on windows).
- AV2 slow periodic keys uncapped.
- Fireworks clip (`wm_night_shanghai_bund`): diagnosed 12-01 as allocation (keys 7-12 dB finer
  than the level the scene sustains); no rule known that shrinks such keys without losing where
  keys are inherited.
- **12-01:** the H.264 key set K1 is on from medium up; the fast rungs need a cheaper key path
  first (callgrind breakdown in `cheaper-keys-2026-12-01.md` section 7: the `Intra_8x8` trellis,
  the per-mode predict and SATD calls, the `Intra_16x16` / chroma SATDs). AV2 and VVC key gaps
  are with another agent.
