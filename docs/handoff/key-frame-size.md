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

## Measurement lessons that bear on key-size decisions

- The old 12-clip screen cannot separate typical effects from noise (per-clip SD ≈ 2.5× the
  effect; 50 % of null changes passed): `docs/analysis/screen-reliability-2026-11-29.md`.
  Use the 64-clip sequential adoption screen (`nceval.quick` default, `--key-size` for the
  allowance).
- Bundles that only work together must be screened together (R2 is the example).

## Open (2026-11-30)

- **Proposal: one R2 setup everywhere (owner: uniformity).** The owner decides the screen.
  - The same bundle on every codec and rung: `key_cap_frames_first 12`, keep-loan 1, cold damp
    0.7, `refine_qp 9`, `refine_frame 2`, shoulders 1, `cam_scale 2`, r1 1 / 1 / 0.7.
  - Each codec's first-key prior calibrated so that its key spends its plan. HEVC and VVC need
    about 0.065; the screen can set `rate.first_key_bits_per_pixel` without a build.
  - Free-run cost: about -0.7..+1.0 % PSNR (median), for a first-key share of 0.39-0.45 in
    every codec.
  - To screen it as one bundle: the 64-clip adoption screen with `--key-size`, both chips, CPU
    priced.
  - Periodic keys: `rate.key_cap_buffer` 0.4 again is the 0.9.0 state (+0.33..+1.09 on the
    replay screens).
- AV2 slow periodic keys uncapped.
- Fireworks clip (`wm_night_shanghai_bund`): key 9.8 kB at 41 dB vs x264 2.7 kB at 30 dB.
