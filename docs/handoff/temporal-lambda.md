# Temporal-dependency λ in every codec and preset (2026-11-21)

Literature item 5 (`docs/analysis/literature-ideas-2026-11-21.md` §5). Spend more on blocks later
frames predict from, less on blocks nothing reuses, as one shared engine mechanism. Branch
`temporal-lambda`, work dir `~/nanocodec-data/work/temporal-lambda/`.

## What existed

- **Per block, the layered form**: `crates/nc-encoder/src/layer_propagation.rs` (2026-11-18,
  `docs/handoff/block-aq.md` "Layer propagation retry").
  - A causal MB-tree that runs one layer period late, inside `BlockAq`. Its signal is the
    pre-analysis 8x8 cells (intra cost from `sum_sq_dev`) and the 8x8 motion-search SADs above a
    noise floor.
  - It is one-sided: on T0 frames, blocks the last period reused little move towards the top
    layer's quantizer.
  - On in **AV1 faster** only (`layers.propagation` 1, `_grid` 3, `_prekey` 1). Pool L3 J -1.32 %,
    final-check -0.88 %.
  - A λ-only variant was about 0 everywhere and was removed. The forecast-driven AQ variant
    (`causal-tpl-reuse-forecast-aq`) was rejected at +6 %.
  - It restarted on every flat frame, so no flat stream ever ran it.
- **Per frame, by role** (tuned, not revisited here):
  - the layer ladder (`layers.*_step_ratio`);
  - the flat-stream QP cadence (`qp_cadence.rs`: base -3, leaf +1, period 4, scaled by the
    still share and the motion gate);
  - the inherited cadence depth (`structure.inherited_depth`);
  - `decision.base_lambda_scale` (H.264's fixed-QP profile only).
- **Per block, still content**: the reuse term (`persist.reuse`, `reuse.rs`) refines degraded
  still blocks at λ/(1+reuse). It is on in every preset except H.264 veryfast and VP9
  veryfast/faster.

## What was added

`layers.propagation_flat` (0 by default; streams are identical with it off: `preset_identity`
369/369). With `layers.propagation` above 0, flat streams run the same term over their QP-cadence
cycles:

- the cadence's base frames take the T0 role;
- the frames of a cycle form the period, each predicting from the one before, so the propagation
  runs along the chain;
- the cycle's base-to-leaf span (`QpCadence::span`, at the frame's cadence strength and rate
  control's scaled cadence) replaces the top layer's offset.

Where the cadence is off (period 1, or no strength under camera motion) the span is 0 and so are
the offsets.

The codecs supply nothing new: offsets go through the existing block-QP path (`BlockAq`, each
backend's `block_qp_grid` / `block_qp_offset`). One period of `PeriodFrame`s per stream is held, as
on layered streams.

## Diagnostic (nceval.quick, cloud, draw 2026-11-21)

Candidate params:

- **Layered (A):** `layers.propagation=1 layers.propagation_grid=3 layers.propagation_prekey=1`
- **Flat (B):** A plus `layers.propagation_flat=1`

Each row is L1 J (24 clips) / probe J (600 f, keys every 10 s, 6 clips), 90 % CI.

### A: the existing layered term in the other layered presets

| codec preset | L1 J | probe J |
|---|---|---|
| h264 veryfast | +0.76 % | +0.25 % |
| h264 faster | +0.87 % | +0.50 % [+0.21, +0.78] |
| h264 fast | +0.33 % | +0.28 % [+0.11, +0.41] |
| h264 medium | +0.69 % | +0.57 % [+0.16, +0.94] |
| av2 faster | +0.07 % | +0.32 % |
| av2 fast | -0.30 % | +0.08 % |
| av1 veryfast | +0.42 % | -0.08 % |

Nothing gains. H.264 is worse on every rung, and bodycam is its worst class (+2.3..+2.9 %). The
layered form stays AV1 faster only.

### B: the flat form

| codec preset | L1 J | probe J |
|---|---|---|
| hevc faster | -0.10 % | -0.53 % |
| hevc fast | -0.03 % | -0.13 % |
| hevc medium | +0.21 % | **-2.15 % [-3.06, -1.49]** |
| hevc slow | -0.20 % | -1.06 % [-2.40, -0.43] |
| hevc slower | -0.05 % | -1.20 % [-2.11, -0.82] |
| vvc faster | -0.51 % | -0.58 % [-1.28, -0.20] |
| vvc fast | +0.29 % | -0.47 % [-1.17, -0.08] |
| vvc medium | +0.02 % | -0.69 % [-1.38, -0.39] |
| vvc slow | +0.17 % | -0.90 % [-1.65, -0.36] |
| vvc slower | +0.01 % | -0.42 % |
| av1 fast | -0.64 % | -0.33 % |
| av1 medium | -0.22 % | -0.29 % |
| av1 slow | **-1.46 % [-2.27, -0.63]** | -0.83 % [-1.54, -0.46] |
| av1 slower | **-1.02 % [-1.66, -0.39]** | -1.04 % [-1.74, -0.71] |
| av2 medium | -0.15 % | -0.64 % [-1.13, -0.32] |
| av2 slow | -0.17 % | -0.11 % |
| av2 slower | -0.14 % | -0.07 % |
| vp9 veryfast | -0.26 % | -0.81 % |
| vp9 faster | +0.15 % | -0.41 % |
| vp9 fast | -0.08 % | -0.32 % |
| vp9 medium | -0.66 % | +0.78 % |
| vp9 slow | -0.28 % | +0.29 % |
| vp9 slower | -0.50 % | -0.00 % |
| h264 medium (layered + flat) | +0.99 % [+0.13, +1.82] | -0.03 % |

The kill criterion (≥ 0.3 % on the long-window probe in some codec × preset) is met. The gain is
in the long window, as for AV1 faster's layered term. HEVC medium by class: static -3.2 %,
crowd -3.3 %, drone -3.1 %, bodycam -1.6 %, lowlight +0.5 %.

### Drift checks (flat form forced on)

- **`static_recovery`, with every term forced on by default** (a scratch build, not landed):
  - every preset check passes (11/11);
  - the two engine-default control checks (H.264, AV1) fail only on their premise: "without the
    reuse term the copies stay degraded". With the propagation on, the stuck arm partly recovers
    on its own: H.264 35.6 vs 38.55 dB undisturbed, AV1 41.40 vs 41.52.
- **Long single-key CBR**:
  - setup: 900 f, one key, 4 clips (chirla static 360p, MEVA hospital 360p, MOT20-04 540p,
    bodycam 360p); HEVC/VVC medium at 200 and 330 kbps, AV1 fast, AV2 medium and VP9 fast at
    200 kbps;
  - results (per-third PSNR-Y and rate, on − off): rate within ±0.9 % in every third, no trend;
  - PSNR-Y: static clips identical (the term does not engage where everything is reused); crowd
    ±0.02 dB; bodycam -0.01..-0.11 dB (AV2 +0.16 dB in the first third).
  - Script: `~/nanocodec-data/work/temporal-lambda/longrun.py`, results in `lr/long.json`.

### Fixed QP

`nceval.fixedqp ab`, draw fixedqp-2026-11-21, 24 clips, J (PSNR / VMAF / MS-SSIM):

| codec preset (form) | J | PSNR | VMAF | MS-SSIM |
|---|---|---|---|---|
| hevc medium (flat) | +0.6 [-0.7, +2.0] | +0.6 | +0.1 | +0.5 |
| vvc medium (flat) | +0.5 [-0.3, +1.4] | +0.6 | +0.1 | +0.3 |
| av2 medium (flat) | +1.3 [+0.6, +2.1] | +1.3 | +1.0 | +0.9 |
| av1 fast (flat) | +0.2 [-0.5, +0.9] | +0.1 | -0.1 | +0.4 |
| vp9 fast (flat) | +1.0 [+0.4, +1.6] | +0.8 | +0.9 | +0.6 |
| h264 medium (layered) | +0.6 [+0.3, +1.0] | +0.5 | +0.6 | +0.6 |
| av2 fast (layered) | +1.2 [+0.3, +2.1] | +0.7 | +1.0 | +0.9 |

At a fixed quantizer the one-sided offsets only coarsen blocks, and nothing spends the saved bits.
So the flat form now runs **under rate control only**: its span is 0 at fixed QP
(`Encoder::propagation_role`). The layered form keeps its fixed-QP behaviour, because AV1
faster's lens was neutral there. The CBR numbers above are unaffected, since they are rate
controlled.

### CPU

`tools/dev/aws_cpu_ab.py`, form B on against off, the same build, 4 quick clips × 5 rounds, CBR.
Each cell is cycles, with the instruction change in brackets.

Before the overlap fast path (bf30b387d):

| rung | Graviton3 | Zen 5 |
|---|---|---|
| hevc medium | +2.57 % | +3.79 % |
| vvc medium | +1.62 % | +2.45 % |
| av1 slow | +2.82 % | +3.60 % |
| av2 medium | +1.73 % | +2.98 % |
| vp9 veryfast | +5.49 % | +7.13 % |

x86 callgrind of VP9 veryfast (crowd_mot17_09, 40 f) put 94.0M of the 118M extra instructions in
the term itself. 49M of those were `overlap` in `propagate`, 10M the noise quantile's
`select_nth`, and the rest the per-cell intra costs and copies.

`overlap` now visits a still cell whole and skips the zero-share neighbour of an axis displaced by
whole cells. This is exact (identity 369/369, AV1 faster included) and brings the term to 63.3M.

After the fast path (f953cd97d):

| rung | Graviton3 | Zen 5 |
|---|---|---|
| hevc faster | +3.84 % (+4.20) | +4.50 % (+4.63) |
| hevc medium | +2.32 % (+2.12) | +2.82 % (+2.71) |
| vvc faster | +3.28 % (+3.45) | +3.97 % (+4.00) |
| vvc medium | +1.20 % (+1.18) | +1.86 % (+1.71) |
| av1 fast | +3.89 % (+3.82) | +4.24 % (+4.66) |
| av1 slow | +2.70 % (+2.66) | +3.39 % (+3.19) |
| av2 medium | +1.45 % (+1.52) | +2.38 % (+2.24) |
| vp9 veryfast | +4.80 % (+4.47) | +4.83 % (+5.16) |

The term is not free: +1.2..+4.8 %. On the rungs charged k 0.6 (veryfast, faster, fast) about 4 %
costs about 2.4 % J, more than any quick gain there, so those rungs were not queued. Medium and
slow are charged k 0.1, slower k 0.

## Adoption (nceval.train, draw 2026-11-21, base f953cd97d)

| codec preset | k | L3 J (n 108) | final-check J (n 34, 600 f) | result |
|---|---|---|---|---|
| hevc medium | 0.1 | -0.24 % [-0.90, +0.35] AMBIGUOUS | -1.25 % [-1.75, -0.74] BETTER | ejected |
| hevc slow | 0.1 | -0.67 % [-1.32, -0.09] BETTER | -1.27 % [-2.07, -0.78] BETTER | **adopted** |
| hevc veryslow (named slower at the run) | 0 | -0.76 % [-1.28, -0.28] BETTER | -0.49 % [-0.98, -0.04] BETTER | **adopted** |
| vvc medium | 0.1 | -0.28 % [-0.72, +0.15] BETTER | -0.84 % [-1.27, -0.43] BETTER | **adopted** (VVC Default) |
| vvc slow | 0.1 | -0.25 % [-0.68, +0.15] BETTER | -0.39 % [-0.85, -0.01] BETTER | **adopted** (inherits the Default) |
| vvc slower | 0 | -0.24 % [-0.85, +0.34] AMBIGUOUS | -0.29 % [-0.67, +0.02] BETTER | ejected, pinned 0 |
| av1 slow | 0.1 | -0.68 % [-1.34, -0.08] BETTER | -1.51 % [-2.09, -0.98] BETTER | **adopted** |
| av1 slower | 0 | -0.86 % [-1.39, -0.35] BETTER | -1.27 % [-1.82, -0.81] BETTER | **adopted** |
| av2 medium | 0.1 | -0.37 % [-0.82, +0.02] BETTER | -0.82 % [-1.19, -0.35] BETTER | **adopted** (AV2 Default) |
| vp9 slower | 0 | +0.47 % [-0.03, +0.98] AMBIGUOUS | +0.09 % [-0.46, +0.69] AMBIGUOUS | ejected |

The VVC and AV2 Defaults carry the setting in `DEFAULT_PARAMS`. Every rung of those codecs that
was not screened, or that failed, pins `layers.propagation = 0`: VVC fast, faster and slower; AV2
fast, faster, slow and slower. AV2 fast and faster are layered, and the layered form lost there.

## Every codec × preset

| codec | veryfast | faster | fast | medium | slow | slower / veryslow |
|---|---|---|---|---|---|---|
| H.264 | layered form lost (A) | lost (A) | lost (A) | lost (A); flat+layered L1 +0.99 % | not tried: layered, A lost on every layered H.264 rung | not tried, same reason |
| HEVC | no rung | CPU: k 0.6 × ~4 % > quick gain | quick L1/probe -0.03/-0.13 %, CPU | ejected (L3 ambiguous) | **on** | slower: new rung, not screened; veryslow **on** |
| VVC | no rung | pinned off: CPU | pinned off: CPU | **on** | **on** | pinned off (ejected) |
| VP9 | CPU +4.8 % at k 0.6 > -0.26/-0.81 % | CPU | CPU | quick probe +0.78 %: not queued | quick probe +0.29 %: not queued | ejected |
| AV1 | layered form: L1 +0.42 % | layered form adopted 2026-11-18 (unchanged) | CPU +3.9..4.2 % at k 0.6 > -0.64 % | quick -0.22/-0.29 % ≈ its k 0.1 CPU charge: not queued | **on** | **on** |
| AV2 | no rung | pinned off: layered form lost | pinned off: layered form lost | **on** | pinned off: quick below the probe bar | pinned off: same |

Landing checks:
- `preset_identity`: 357/378 identical. Exactly the adopted rungs changed: AV1 slow and slower,
  AV2 medium, HEVC slow and veryslow, VVC medium and slow.
- `static_recovery`: 13/13. The control arm, which turns the reuse term off, now also turns layer
  propagation off. On an AV1 rung with propagation on, the term alone lifted the still half above
  the undisturbed stream (frame 24: 42.15 against 41.68 dB), so the control no longer showed the
  copies staying degraded.
- Landing conformance with the term forced on in every preset: 639/639 bit-exact.

## Open

- **CPU.** The term costs +1.2..+4.8 %, mostly per-cell work on every frame. Remaining cost at
  VP9 veryfast, x86 callgrind: `overlap` in `propagate` 21.6M, the noise quantile's
  `select_nth` 10.1M, per-cell intra costs and copies about 22M.
  - A coarser grid (16x16 cells, 4x fewer) would cut it, but changes AV1 faster's streams and
    would need re-screening. With that cost removed, the fast rungs (k 0.6) could be retried: their
    quick gains were VVC faster -0.51 / -0.58 %, AV1 fast -0.64 / -0.33 % and VP9 veryfast
    -0.26 / -0.81 % (L1 / probe).
- **Retry candidates.** HEVC medium (final-check -1.25 % BETTER, L3 ambiguous) and VVC slower are
  worth a retry on a later draw.
