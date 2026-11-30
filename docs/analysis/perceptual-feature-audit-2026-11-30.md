# Perceptual, AQ and temporal quality-allocation features: audit (2026-11-30)

Owner order (2026-11-30): review the perceptual, adaptive-quantization and temporal
quality-allocation features and make them sane. The default is that a feature is on equally
in every codec and monotone along each ladder. Any deviation is suspect, and stays only with a
real, measured codec or speed reason. Owner, restated the same day: settings that differ
between codecs or rungs for no strong reason cause long-term complexity. So the aim is
**uniformity**, not a re-tune of each deviation:

- one engine default per feature;
- presets pin only real speed-tier differences;
- codec `DEFAULT_PARAMS` carry only syntax or arithmetic reasons;
- a deviation stays only with a measured reason from the reliable 64-clip screen, written
  beside it;
- where the uniform setting is slightly worse on one codec, prefer uniform (CLAUDE.md
  shared-first, about +0.3 % J) and flag it.

**The design principle (owner, 2026-11-30), which frames everything below.** Mode and tool
choices are *continuous*: each candidate mode, size or tool is tried when a cheap estimate of
its likely benefit passes a threshold, and the threshold is λ-aware, so it follows the
quantizer. Speed presets differ **only** in the threshold value (fast: much higher; medium:
lower; slow: lower still). Three patterns are to go:
- on/off switches per preset (e.g. `h264.intra8x8 = 1`);
- different mechanisms per preset (trellis on slow rungs, rate trim on fast ones);
- fixed thresholds that do not scale with λ.

A threshold that only falls from the fast end to the slow end makes the ladder monotone by
construction. Section 4 classifies every gate found:
- (a) already a continuous λ-scaled threshold;
- (b) a fixed threshold, to make λ-scaled;
- (c) a per-preset switch, to turn into a threshold.

For a quality-allocation feature (an AQ term, a psy weight) the continuous form is its
*strength*, one engine value. A preset changes it only as a speed tier, along the ladder.

Out of scope (other agents own them): the trailing-dots work (`quant.rd_trim*` apart from its CSF
weight, the H.264 deblock offset tests) and key-frame size caps. The coordinator added three
families to this audit:
- H.264 coefficient decimation, with its cross-codec equivalents;
- loop-filter strength;
- intra partition-size gating. `rate.key_still_boost` (a key-QP boost
for still content) borders on the key-frame work and is listed only (section 1.2).

## Summary

**Inconsistencies.** None of the in-scope features is on equally across codecs. Only psy-RD (off
by design) has a verdict from the reliable 64-clip rule. Everything else rests on the 11-29
12-clip replay (B1), on pre-11-28 unpriced screens (B2), or on nothing (C).
- **Checkerboards:**
  - layer propagation in HEVC, AV1 and VVC (HEVC slower lost it in a rung rename);
  - base-frame MC AQ in HEVC;
  - H.264 scaling lists;
  - VP9 chroma offsets;
  - VP9 variance AQ (a dead 3e-4 pin).
- **Codec-only values:**
  - the psy decision term (H.264 only);
  - key AQ (HEVC only);
  - MC AQ (HEVC, VVC, VP9 slow+);
  - CSF + SSIM-RD (HEVC, VVC slow+);
  - per-rung chroma pins (AV1, VP9, AV2);
  - VP9's per-frame-role loop-filter scales;
  - four different decimation mechanisms;
  - fixed and switched intra gates in five codecs.

**Free results** (6 clips, BD-J and CPU; section 3).
- The psy decision term loses in all six codecs, H.264 included (H.264 off: -0.46 to -0.49).
- Variance AQ, persistence AQ and noise skip stay off.
- MC AQ and key AQ are within ±0.3 nearly everywhere.
- Layer propagation at medium is a wash.
- CSF + SSIM-RD's value at slow hinges on its CPU, which the PC prices 2 to 3 times higher
  than the box.
- H.264:
  - veryfast is better with scaling lists;
  - faster is better with P-frame I8x8 (about -1);
  - λ-scaled I_NxN gates beat the fixed ones at medium (-0.53);
  - x264's decimation threshold 4 loses 1.56.
- VP9's non-base loop-filter switches lose at faster.
- Today's shared chroma policy loses everywhere: chroma uniformity needs a new policy target
  first.

**Plan.** Seven bundled 64-clip screens move the features to one engine default each, with
presets changing only a speed tier (section 6):
- about 55 arms;
- about $29 at the measured per-rung cost, $60-80 at the procedures' quoted rate, plus
  fresh confirmations;
- not launched: the account is at its $965 stop line.

Uniformity moves are judged against the shared-first allowance (+0.3), which needs the owner's
word against the inclusion gate's "neutral is out".

## 1. Effective values per codec and rung

Each cell is the rung's effective value along the codec's ladder, fastest first: engine default,
then the codec's `DEFAULT_PARAMS` (medium), then `presets/slowest.toml` on the slowest rung, then
the rung's own file. This is `tools/ci/check_preset_monotone.py`'s value model; spatial-layer
files (`l2-*`, `l3-*`) are modes and are not read. Ladders: H.264, AV1 and VP9 run
veryfast/faster/fast/medium/slow/slower; HEVC and VVC faster/fast/medium/slow/slower/veryslow;
AV2 faster/fast/medium/slow/slower. **Bold**: non-monotone (a checkerboard). A dash: the
parameter belongs to another codec.

| parameter (engine) | h264 | hevc | av1 | vp9 | av2 | vvc |
| --- | --- | --- | --- | --- | --- | --- |
| `rate.aq_strength` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | **0/0/3e-4/0/0/0** | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `persist.strength` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `persist.reuse` (1) | 0/1/1/1/1/1 | 1/1/1/1/1/1 | 1/1/1/1/1/1 | 0/0/1/1/1/1 | 1/1/1/1/1 | 1/1/1/1/1/1 |
| `persist.reuse_level_price` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/1/1/1 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `layers.propagation` (0) | 0/0/0/0/0/0 | **0/0/0/1/0/1** | **0/1/0/0/1/1** | 0/0/0/0/0/0 | 0/0/1/1/1 | **0/0/1/1/0/0** |
| `layers.propagation_flat` (0) | 0/0/0/0/0/0 | **0/0/0/1/0/1** | 0/0/0/0/1/1 | 0/0/0/0/0/0 | 1/1/1/1/1 | 1/1/1/1/1/1 |
| `rate.base_mc_aq_qp` (0) | 0/0/0/0/0/0 | **0/0/4/4/4/0** | 0/0/0/0/0/0 | 0/0/0/0/4/4 | 0/0/0/0/0 | 4/4/4/4/0/0 |
| `rate.key_aq_qp` (0) | 0/0/0/0/0/0 | 0/0/4/4/4/4 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `decision.psy_strength` (0) | 0.25/0.25/0.25/0.25/0.25/0.25 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `decision.ssim_rd_strength` (0) | 0/0/0/0/0/0 | 0/0/0/0.5/0.5/0.5 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0.5/0.5/0.5 |
| `quant.trellis_csf` (0) | 0/0/0/0/0/0 | 0/0/0/0.5/0.5/0.5 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0.5/0.5/0.5 |
| `quant.rd_trim_csf` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `psy.rd_strength` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `decision.noise_skip` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `chroma.policy` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 0/0/0/0/0 | 0/0/0/0/0/0 |
| `h264.scaling_list` (0) | **0/1/1/1/1/0** | – | – | – | – | – |
| `hevc.scaling_list` (1) | – | 1/1/1/1/1/1 | – | – | – | – |
| `av1.chroma_delta_q` (-32) | – | – | -24/-24/-24/-32/-32/-32 | – | – | – |
| `av2.chroma_delta_q_coarse` (0) | – | – | – | – | 0/-5/-12/-12/-12 | – |
| `vp9.chroma_delta_q` (-8) | – | – | – | **-11/-7/-6/-14/-14/-14** | – | – |
| `vp9.chroma_delta_gap_slope` (0) | – | – | – | **3/3/0/3/3/3** | – | – |
| `h264.eliminate_luma_8x8` (2.30317) | 2.30317/2.30317/2.30317/2.30317/2.30317/2.30317 | – | – | – | – | – |
| `hevc.shave_gap` (8) | – | 8/8/8/8/8/8 | – | – | – | – |
| `vvc.shave_gap` (8) | – | – | – | – | – | 9/9/9/9/9/9 |
| `av1.shave_min_zero_run` (8) | – | – | 8/8/8/8/8/8 | – | – | – |
| `vp9.shave_gap` (0) | – | – | – | 8/8/0/0/0/0 | – | – |
| `quant.rd_trim_block` (0) | 0/0/0/0/0/0 | 0/0/0/0/0/0 | 1/1/1/0/0/0 | 1/1/0/0/0/0 | 0/0/0/0/0 | 1/0/0/0/0/0 |
| `rate.key_still_boost` (0) | 6/6/6/6/6/6 | 4/4/4/4/4/4 | 0/6/6/6/6/6 | **0/6/0/6/6/6** | **6/4/6/6/6** | 6/6/6/6/6/6 |
| `quant.trellis` (1) | 0/0/1/1/1/1 | 0/0/1/1/1/1 | 0/0/0/1/1/1 | 0/0/0/1/1/1 | 0/1/1/1/1 | 0/1/1/1/1/1 |

### 1.1 What each feature is, and where it can apply

- **Block-QP AQ terms** (`aq.rs`): variance (`rate.aq_strength`), persistence
  (`persist.strength`), reuse (`persist.reuse`), layer propagation (`layers.propagation`,
  `_flat` for flat streams), base-frame MC-confidence (`rate.base_mc_aq_qp`) and key AQ
  (`rate.key_aq_qp`). All six codecs have block-QP syntax (`SUPPORTS_BLOCK_QP`; VP9 and AV1
  through segments, `segment_quantizers.rs`), so there is no syntax reason for any of them to be
  codec-specific.
- **Decision terms**: `decision.psy_strength` (prediction-energy term in the engine's inter
  ranking, `psy.rs`) and `decision.ssim_rd_strength` (spatial-activity λ map): engine code,
  every codec.
- **CSF weights** (`csf.rs`): `quant.trellis_csf` on trellis rungs, `quant.rd_trim_csf` on
  rate-trim rungs: shared, every codec.
- **Psy-RD** (`psy_rd.rs`, `psy.rd_strength`): a user switch by design (it adds plausible, not
  real, texture and lowers every fidelity metric; CCTV and machine analysis want fidelity).
- **Noise skip** (`decision.noise_skip`): still-camera feature, engine code, every codec.
- **Chroma**: the shared policy (`chroma.policy`, `chroma_policy.rs`) is off everywhere since
  the owner's 2026-11-11 decision; each codec keeps its own offset in its own units
  (`h264/hevc.chroma_qp_offset` -3, `vvc.chroma_qp_offset` -1, `av1.chroma_delta_q` -32,
  `av2.chroma_delta_q` -16 with a gap and a coarse ramp, `vp9.chroma_delta_q` -8 with per-rung
  values). The units differ by syntax; the *amounts* in QP-equivalent differ for no syntax
  reason (docs/handoff/chroma-policy.md: H.264 5-8 finer at QP 37-45, AV1 about 5, VP9 about
  1.5).
- **Scaling lists / quantization matrices**: H.264 (SPS 8x8 lists) and HEVC (default lists)
  on; VVC has the syntax but our encoder does not implement it (`nc-vvc/src/headers.rs` writes
  the flag 0); AV1/AV2 quantization matrices exist (`av1.qm_*`, `av2.qm_*`) but are flat
  (level 15); VP9 has no matrix syntax.
- **Sparse-residual decimation** (added at the coordinator's request; the decimation agent owns
  the trailing-dots work): every codec has one, each a different mechanism.
  - H.264: JM-style block elimination, `h264.eliminate_luma_8x8` 2.30 (used rounded: 2),
    `eliminate_luma_mb` 6, `eliminate_chroma_ac` 3.92 (4). x264 and JM use 4 / 6 / 7. The
    values come from the 2026-11-08 tuner set (c426507d4, "validated balanced set"), on the old
    J_real.
  - HEVC and VVC: isolated trailing ±1 shaving (`shave_gap` 8 and 9, the shared
    `nc_encoder::shave_isolated_ones`).
  - AV1: `av1.shave_min_zero_run` 8.
  - VP9: `vp9.shave_gap` 8 on veryfast/faster, 0 elsewhere.
  - AV1, VP9 and VVC fast rungs: the shared rate trim's whole-block rule (`quant.rd_trim_block`).

  One pattern (drop a block or a lone ±1 whose bits are worth less than its error) is written
  four ways, with codec-chosen thresholds. That is a shared-first candidate in its own right
  (section 5).

### 1.2 Inconsistencies found in the files

- **HEVC slower has no layer propagation** while slow and veryslow do. The veryslow comment
  says that rung "was then named slower": the rename left the new slower on medium's 0. It was
  never measured. Unjustified.
- **VVC `rate.base_mc_aq_qp`**: the `DEFAULT_PARAMS` comment says "Fast fails the gate and pins
  0, as do the unscreened Faster, Slow, ...". The files pin 0 only at slower and veryslow, and
  the ledger (`vvc-fast-base-frame-mc-aq-replay`) records it on from faster to slow. Its
  comment is stale and needs fixing.
- **VP9 fast `rate.aq_strength = 0.000301923`** (also in `l2-fast`, `l3-fast`): a tuner
  leftover. The term rounds to 0 at that strength and the analysis now skips it exactly
  (ledger `analysis-aq-map-at-lower-resolution-an`). It is a dead pin, and it is the only
  reason variance AQ shows up as a checkerboard.
- **AV1 layer propagation**: on at faster (layered form; `layers.count` 3), off at fast and
  medium (flat), on at slow and slower (flat form). The flat form was never screened at AV1 fast
  or medium: the 2026-11-21 train did not queue fast rungs because of k 0.6.
- **VVC slower layer propagation off**: "this rung was measured without it (on ff40ad7bf,
  before it reached slow)". The feature itself was not measured there.
- **H.264 `decision.psy_strength` 0.25** is the only codec value of an engine decision term.
  Its comment says "HEVC 0.25 lost (proxy-4 +1.3%), so it is H.264's only". The other four
  codecs were never measured.
- **`rate.key_still_boost`** checkerboards (VP9 0/6/0/6/6/6, AV2 6/4/6/6/6) and per-codec
  values (H.264 6, HEVC 4): adjacent to the key-frame-size work, listed here and left to it.

### 1.3 Which layered rungs are layered

`layers.count` in a preset overrides `--temporal-layers 1`, so under the benchmark's conditions
H.264 (every rung, `DEFAULT_PARAMS` 3), AV1 veryfast and faster, and AV2 faster and fast code
L1T3. Layer propagation runs its layered form there and its flat form (`_flat`) elsewhere.
This is a real structural difference: the two forms are one mechanism on two structures.

## 2. Deviations and their justification

Classes:
- **A**: a measured codec, syntax or design reason.
- **B1**: measured with CPU priced, but on the 12-clip timed screen of the 2026-11-29 replay
  chains (`nceval.quick` before the sequential rule). docs/analysis/screen-reliability-2026-11-29.md:
  a typical change cannot be told from noise on 12 clips, and the old rule accepted half of
  null changes. Non-monotone exceptions claimed on "> 0.3 on both chips" at 12 clips are
  inside that noise (the two chips share quality and agree to 0.06 on timing, so agreement
  between them is not a second sample).
- **B2**: measured before 2026-11-28, with CPU unpriced (k 0 or 0.1 against a later measured k)
  or on proxy/J_real/quick L1 screens.
- **C**: no measurement of the feature at that rung or codec.

No in-scope feature has a verdict from the 64-clip sequential rule except psy-RD (HEVC medium,
stage 1, DOES NOT IMPROVE, 2026-11-29). Every other deviation below is B1, B2 or C.

| feature | deviation | stated reason | class |
|---|---|---|---|
| variance AQ | VP9 fast 3e-4 | tuner leftover, inert | C (dead pin) |
| variance AQ | off everywhere | HEVC/VVC 11-29 replay: fails at every rung but HEVC slow and VVC veryslow (there it overlaps CSF+SSIM-RD); H.264/AV1 rejected 11-08..11-13 | B1 (HEVC, VVC), B2 (others), C (VP9, AV2) |
| persistence AQ | off everywhere | J_real +3.8..+8 % (11-10/11) | B2 |
| reuse | off at H.264 veryfast, VP9 veryfast/faster; on at AV1 veryfast | "time -2.5 %, J -0.2 %" (H.264); "-0.2 / -1.2 % Jetson time" (VP9) | B2; AV1 veryfast C |
| reuse level price | VP9 medium+ only | VP9 Default train (11-1x) | B2 |
| layer propagation | HEVC slow, veryslow; slower off | 11-21 train L3/final-check, k 0.1 | B2; slower C |
| layer propagation | AV1 faster, slow, slower; fast, medium off | 11-18 pool (faster), 11-21 train (slow+) | B2; fast/medium C |
| layer propagation | VVC medium, slow; others off | 11-21 train (medium, slow), CPU at k 0.6 (fast, faster), veryslow ejected, slower unmeasured | B2; slower C |
| layer propagation | AV2 medium..slower; fast/faster off | 11-21 train; 11-29 replay: faster +0.29/+0.24, fast +0.36/+0.27 | B2, B1 |
| layer propagation | H.264, VP9 off | layered form +0.3..+0.9 quick L1 (11-21); VP9 slower ejected | B2; VP9 others C |
| base-frame MC AQ | HEVC medium..slower, VVC faster..slow, VP9 slow/slower; off elsewhere | 11-29 replay, scores -0.1..-0.45 and +0.1..+0.9 | B1 (HEVC's checkerboard "justified" at 12 clips) |
| key AQ | HEVC medium..veryslow only | 11-29 replay: HEVC -0.07..-0.10; every other codec and rung within ±0.07 | B1; effect at the size 12 clips cannot resolve |
| psy decision term | H.264 only, 0.25 | 11-09 TRAIN/VAL quality -1.1 %, J -0.56 % at k 0.2; HEVC proxy-4 +1.3 % | B2; AV1/VP9/AV2/VVC C |
| CSF trellis + SSIM-RD | HEVC, VVC slow+ | 11-29 replay: -0.5..-1.6; VVC medium +1.09, faster +0.43 | B1 |
| CSF trellis + SSIM-RD | off H.264, AV1, VP9, AV2 | 11-28 quick L1 before CPU (H.264 slow "lists alone better", AV1 fast/medium, AV2 medium, VP9) | B2 |
| CSF rate trim | off everywhere | never adopted | C |
| psy-RD | off everywhere | fidelity metrics fall by design; HEVC medium 64-clip rule stage 1 DOES NOT IMPROVE | **A** |
| noise skip | off everywhere | 11-22: costs instructions at 300-600 kbps | B2 |
| chroma | shared policy off; per-codec offsets and per-rung values | 11-10..11-14 J_real; AV1 ramp, VP9 ramp 11-29 replay | units: A; amounts and per-rung values: B1/B2 |
| scaling lists | H.264 off at veryfast and slower | 11-29 replay; slower "1.86 apart on both chips" | B1 |
| scaling lists | HEVC on; VVC missing; AV1/AV2 QM flat; VP9 none | HEVC 11-29 replay; AV1/AV2 11-28 quick before CPU | B1; VVC C (unimplemented); AV1/AV2 B2; VP9 A (no syntax) |
| decimation | H.264 2/6/4 vs x264/JM 4/6/7; four mechanisms across codecs | 11-08 tuner on old J_real | B2 |

## 3. Free measurements (build box, 2026-11-30)

**What was run.** `~/nanocodec-data/scratch/perceptual-audit/ploop.py` (scratch, not kept),
on the build box at head 9310a14b5:
- 6 dev-set clips, one per class: handheld, bodycam, static (meva school), crowd (chad),
  drone and lowlight;
- 300 frames with a key every 150 (so key AQ acts on the second key);
- the benchmark's CBR conditions (`fairness.own_conditions("cbr")`) and its 4-rung ladder
  (`rate_ladder`), every rung under the 50 % cap: 24 points per arm;
- per clip BD-J (`nceval.bdj`: PSNR-YUV 6:1:1 from `--sse-log`, VMAF v1.0.16 and float
  MS-SSIM from one libvmaf pass);
- score = dJ + k·dCPU at the rung's front slope (`eval/configs/front_k.json`).

Every arm flips **one** feature from the rung's current state. Read the sign as "what the flip
does".

**Limits.**
- 6 clips. A score's 90 % bootstrap interval is printed. These results rank and flag; they
  are not adoptions.
- CPU is the encode's CPU-seconds (rusage), not instructions: the build box (c6i, virtualised)
  exposes no PMU counters, and `perf` refuses `instructions:u`. The box was loaded by these
  and other jobs at the time. Base and candidate of a point ran next to each other, but a CPU
  figure under about ±1.5 % is noise.
- Size: 2,400 encodes in five jobs (about 76 min for the largest, on the shared box), plus
  36 timed encodes on the PC (3.5). No AWS pool, no paid screen.

### 3.1 Medium rung, every codec (score; dJ % [PSNR-YUV / VMAF / MS-SSIM]; dCPU %)

| flip at medium | H.264 | HEVC | AV1 | VP9 | AV2 | VVC |
|---|---|---|---|---|---|---|
| psy term (`decision.psy_strength`) | **off: -0.46** (dJ -0.20, CPU -1.2) | on: +1.91 (dJ +2.29) | on: +1.53 (dJ +1.17) | on: +1.14 (dJ +0.97) | on: +1.03 (dJ +0.99) | on: +1.73 (dJ +1.47) |
| variance AQ 0.25 | on: +4.21 (dJ +2.24, CPU +9.0) | on: -0.11 (dJ -0.25) | on: +0.54 (dJ -0.33, CPU +6.2) | on: +0.17 | on: +0.46 | on: -0.20 (dJ -0.52, CPU +1.7) |
| persistence AQ 1 | on: +2.97 (CPU +10.7) | on: +0.21 | on: +0.62 (CPU +7.2) | on: +1.42 (dJ +1.02) | on: -0.61 (dJ -0.95, CPU +2.8) | on: +0.15 |
| base-frame MC AQ 4 | on: +0.56 (dJ +0.19, CPU +1.7) | off: +0.13 (dJ +0.41, CPU -2.6) | on: -0.00 | on: -0.10 | on: +0.28 | off: -0.04 |
| key AQ 4 | on: -0.26 (dJ -0.16) | off: +0.09 (dJ +0.33, CPU -2.2) | on: -0.20 (dJ -0.28) | on: -0.12 | on: +0.06 | on: +0.26 |
| layer propagation | on (layered): +0.57 (dJ -0.26, CPU +3.8) | on (flat): -0.26 (dJ -0.17) | on (flat): +0.04 (dJ -0.42, CPU +3.2) | on (flat): -0.02 | off: -0.25 (dJ 0.00, CPU -2.0) | off: +0.12 (dJ +0.39, CPU -1.5) |
| shared chroma policy (`chroma.policy` 1) | +2.11 | +1.75 | +0.51 | +1.57 | **+7.51** | +0.52 |
| noise skip 2 | +0.32 (dJ +0.01, CPU +1.4) | -0.01 | +0.16 | +0.02 | +0.14 | -0.06 |

Score intervals that exclude 0, per arm:
- psy on: worse on all five codecs (every interval above 0, 6/6 clips worse on four of them);
- H.264 psy off: better, [-0.77, -0.19];
- H.264 variance AQ: worse, [+2.03, +6.33];
- H.264 key AQ on: better, [-0.50, -0.03];
- HEVC propagation on: better, [-0.49, -0.02];
- VP9 persistence: worse, [+0.63, +2.34];
- VP9 chroma policy: worse, [+1.00, +2.30];
- AV2 chroma policy: worse, [+3.36, +11.53].

Every other medium flip sits within about ±0.6, with an interval that spans 0.

### 3.2 Other rungs

| codec, rung | flip | score [90 % CI] | dJ (P / V / M) | dCPU |
|---|---|---|---|---|
| H.264 slow | CSF trellis + SSIM-RD on | -0.00 [-0.60, +0.53] | -0.36 (+0.95 / -1.15 / -0.89) | +3.8 |
| HEVC slow | CSF + SSIM-RD **off** | +0.31 [-0.18, +0.77] | +0.67 | -5.7 |
| AV1 slow | CSF + SSIM-RD on | **-0.34** [-0.63, -0.04] | -0.69 (+0.51 / -1.67 / -0.89) | +4.2 |
| VP9 slow | CSF + SSIM-RD on | **+1.30** [+0.25, +2.38] | +0.75 (+1.86 / -0.43 / +0.82) | +6.0 |
| AV2 slow | CSF + SSIM-RD on | -0.17 [-0.59, +0.29] | -0.42 (+1.23 / -2.83 / +0.32) | +5.1 |
| VVC slow | CSF + SSIM-RD **off** | **+0.91** [+0.39, +1.47] | +1.62 | -6.7 |
| H.264 veryfast | scaling lists on | **-1.71** [-2.48, -0.98] | -2.90 (+0.80 / -5.30 / -4.21) | +3.4 |
| H.264 slower | scaling lists on | +0.18 [-0.54, +1.05] | +0.21 | -2.3 (k 0.012) |
| H.264 veryfast | reuse on | +0.15 [-0.56, +0.69] | -0.84 | +2.9 |
| VP9 veryfast | reuse on | **+1.86** [+0.81, +2.97] | +0.01 | +4.5 |
| AV1 veryfast | reuse **off** | -0.43 [-0.91, +0.19] | +0.48 | -1.6 |
| H.264 medium | decimation 8x8 threshold 4 (x264/JM) | **+1.56** [+0.74, +2.28] | +1.70 (+0.93 / +2.01 / +2.16) | -0.7 |
| H.264 medium | 8x8 4 and chroma AC 7 (x264) | **+1.52** [+0.92, +2.27] | +1.61 | -0.4 |
| H.264 veryfast | decimation 8x8 threshold 4 | +0.85 [-0.21, +1.89] | +0.71 | +0.4 |

### 3.3 Loop-filter strength (added by the coordinator)

What is set now:
- **VP9**: `vp9.filter_level_scale` multiplies libvpx's Q-derived level. `DEFAULT_PARAMS`
  0.6274, an optimiser value, so medium, slow and slower filter about 37 % weaker than libvpx.
  Fast, veryfast and the l2/l3 modes pin 1.0. Faster's non-base frames take 0.44 and veryfast's
  take 0, so veryfast runs no loop filter at all on non-base frames.
- **AV1**: the level is fitted from q and multiplied by `av1.loop_filter_level_scale` 1.0;
  libaom and SVT-AV1 search the level per frame.
- **H.264, HEVC and VVC**: beta/tc offsets 0/0, as the x264/x265 defaults.
- **AV2**: AVM's qindex-derived strength, with chroma deblocking off at faster and fast
  (a CPU tier).

| codec, rung | flip | score [90 % CI] | dJ (P / V / M) | dCPU |
|---|---|---|---|---|
| VP9 medium | `filter_level_scale` 0.6274 to 1 | +0.57 [-0.50, +1.78] | +0.54 (+0.71 / +0.29 / +0.62) | +0.2 |
| VP9 faster | non-base 0.44 to 1 | -0.59 [-1.55, +0.38] | -0.55 | -0.2 |
| VP9 veryfast | non-base 0 to 1 | -0.81 [-3.84, +2.15] | -3.31 (-4.33 / -0.89 / -4.72) | +6.1 |
| AV1 medium | level scale 0.8 | +0.14 [-0.25, +0.58] | +0.06 | +0.6 |
| AV1 medium | level scale 1.2 | +0.10 [-0.16, +0.38] | +0.06 | +0.3 |
| HEVC medium | beta/tc offsets +1/+1 | +0.31 [-0.27, +0.91] | +0.31 | +0.1 |
| VVC medium | beta/tc offsets +1/+1 | -0.00 [-0.31, +0.48] | -0.02 | +0.1 |

Reading:
- AV1's fitted level is flat to ±20 % of scale: no case for a change.
- HEVC and VVC gain nothing from stronger deblocking (+1/+1 in `_div2` units, i.e. +2/+2 in
  the offsets themselves).
- VP9 is the patchwork, and the free numbers point one way: one scale on every frame.
  - Medium prefers its 0.6274 to libvpx's 1.0 (+0.57 for 1.0).
  - Faster and veryfast gain by filtering their non-base frames (-0.59, -0.81). Veryfast's
    quality gain is large (-3.3 % J), but so is its CPU (+6 %), with a wide interval.


### 3.4 Intra partition-size gating (added by the coordinator)

H.264 has three controls here:
- an SATD gate: I_NxN is tried only where the Intra_16x16 SATD per sample exceeds
  `h264.intra8x8_gate_satd` (24.3; medium 9.6, slower 22.6) or `intra4x4_gate_satd` (24.3;
  veryfast 64, slower 9.44). Both are fixed numbers tuned at QP 36. The code comment notes they
  keep dark or low-contrast P-frame intra at 16x16, where x264 codes a third as I8x8.
- `h264.intra_nxn_gate_lambda`, the sqrt(λ) form of the same gate, which exists but is off;
- `h264.intra8x8` = 1 at faster and veryfast: no I8x8 in P frames.

| H.264 rung | flip | score (box CPU) | dJ (P / V / M) | dCPU box | dCPU PC (A/A) | score (PC CPU) |
|---|---|---|---|---|---|---|
| faster | P-frame I8x8 on (`intra8x8` 2) | -3.24 [-5.32, -1.38] | -0.58 (-0.44 / -0.75 / -0.55) | -9.3 | -1.45 (4.3) | **-0.99** |
| faster | I8x8 on + λ-scaled gates | -2.31 [-6.27, +0.48] | -0.83 (-0.93 / -0.64 / -0.92) | -5.2 | -1.44 (0.0) | **-1.24** |
| veryfast | P-frame I8x8 on | -0.12 [-3.17, +2.87] | -0.52 | +1.2 | +1.13 (0.0) | -0.13 |
| medium | λ-scaled gates (multiple 1) | +0.49 [-1.15, +2.04] | -0.14 | +2.9 | -1.78 (0.9) | **-0.53** |

The box's CPU for these H.264 arms is unreliable: the box was overloaded, and -9 % for adding
a mode cannot be right. With the PC's timing, all four flips improve or are level, in every
metric.
- The blanket exclusion at faster loses about 1 point.
- The fixed gates lose about 0.5 at medium against their own λ-scaled form, at the same
  multiple, without any tuning.

This is the owner's principle measured: a threshold that follows λ beats a fixed one, and a
threshold beats a switch.


### 3.5 CPU cross-check on the PC's timing core

The build box's CPU column is rusage on a loaded box. Each CPU-sensitive flip was timed again
on this PC (Ryzen 9 5950X, AVX2), under `tools/dev/host-timed.sh` on core 14:
- one clip (`pool_chad_4_109`, 720p30), 150 frames, the 800-rung rate;
- A B B A order, `/usr/bin/time` user+sys;
- the base's own A/A spread is printed;
- `~/nanocodec-data/scratch/perceptual-audit/ptime.py`.

The score is recomputed with this dCPU and the sweep's dJ.

| codec, rung | flip | dCPU box | dCPU PC (A/A spread) | score with PC CPU |
|---|---|---|---|---|
| H.264 medium | psy term off | -1.2 | -1.3 (0.9) | -0.49 |
| H.264 medium | layer propagation on | +3.8 | +1.3 (0.9) | +0.02 |
| H.264 medium | MC AQ on | +1.7 | +3.5 (0.0) | +0.94 |
| H.264 veryfast | scaling lists on | +3.4 | +7.3 (4.3) | -0.34 |
| H.264 veryfast | reuse on | +2.9 | +3.3 (4.4) | +0.31 |
| HEVC medium | MC AQ off | -2.6 | -0.9 (1.2) | +0.31 |
| HEVC slow | CSF + SSIM-RD off | -5.7 | -6.9 (0.0) | +0.23 |
| VVC slow | CSF + SSIM-RD off | -6.7 | **-16.3** (1.0) | **-0.12** |
| AV1 slow | CSF + SSIM-RD on | +4.2 | **+12.4** (0.0) | **+0.33** |
| AV1 veryfast | reuse off | -1.6 | 0.0 (1.9) | +0.48 |
| VP9 veryfast | non-base loop filter 0 to 1 | +6.1 | +8.0 (0.0) | +0.00 |
| VP9 veryfast | reuse on | +4.5 | +1.8 (1.8) | +0.75 |
| AV1 medium | layer propagation on | +3.2 | +1.6 (1.3) | -0.19 |
| VVC medium | layer propagation off | -1.5 | -1.2 (0.5) | +0.16 |

**The CSF + SSIM-RD cost is the swing factor.** On the PC it costs 2 to 3 times what the box
measured:
- AV1 +12 %, VVC +16 %, HEVC +7 %;
- with that price, AV1 slow turns from a gain (-0.34) to a loss (+0.33);
- VVC slow's keep-it margin (+0.91) shrinks to about 0 (-0.12 to remove it).

Which price is right is a question for the benchmark's chips (c8i, c8g), which only the pool
screens time. Bundle 3 therefore decides on its own CPU, not on these figures.
- The SSIM-RD λ map changes partitioning, so its CPU depends on content and rate: one clip at
  one rate is a weak estimate.
- Under the continuous-threshold principle, the CSF term itself costs nothing (a weight in
  the trellis). Its CPU comes from the λ map's effect on the search, which is the part to
  gate.

**Reuse** costs AV1 nothing measurable, but H.264 +3.3 % and VP9 +1.8 %. "Off at veryfast in
every codec" therefore costs AV1 about +0.5 on these clips, while "on everywhere" costs H.264
+0.3 and VP9 +0.75. Bundle 1 screens the uniform-off arm at all three veryfast rungs. If AV1's
loss holds on 64 clips, the uniform rule becomes "on everywhere" and H.264/VP9's speed tier
is a reuse *period* (`MEASURE_PERIOD`, a continuous knob), not a switch.

### 3.6 What the free results say

- **The psy decision term** (`decision.psy_strength`) loses on every codec, H.264 included.
  Turning it off at H.264 medium scores -0.46: better quality *and* 1.2 % less CPU.
  - The 2026-11-09 adoption (J -0.56 %) was on proxy and TRAIN clips under J_real, before
    VMAF v1 and the strict buffer.
  - Uniform off. It is the cleanest win of the audit.
- **Variance and persistence AQ** stay off everywhere, as now:
  - both gain MS-SSIM (-1.6 to -2.8 %) and lose PSNR-YUV and VMAF;
  - both cost 2 to 11 % CPU;
  - neither scores below 0 except persistence on AV2 (-0.61, interval spanning 0).
- **Base-frame MC AQ and key AQ** are worth under ±0.3 in every codec except H.264 MC AQ
  (+0.56 box CPU, +0.94 PC CPU). That is below what any screen resolves (64 clips: 79 %
  power at 0.2). Each adds per-codec pins and a checkerboard for nothing measurable.
  - Uniform: off (the engine default, 0).
  - Flag: removing MC AQ from HEVC costs about +0.13 (box) to +0.31 (PC CPU), at the edge of
    the shared-first allowance.
  - Key AQ on H.264 and AV1 reads -0.2 to -0.26 here, and costs nothing (+0.5 %). "On
    everywhere" is therefore the alternative uniform setting for key AQ; bundle 1's arm B
    decides between the two (section 6).
- **Layer propagation** at medium is a wash in every codec:
  - flat form -0.26 to +0.12;
  - H.264's layered form +0.57 at +3.8 % CPU.

  It is a CPU-costing feature, and the old gains (-0.7 to -1.5 % J at slow and below) were
  unpriced. So it belongs at the slow end: on from slow down, off from medium up, in every
  codec.
- **CSF trellis + SSIM-RD at slow.**
  - Box CPU: it helps AV1 (-0.34), HEVC (+0.31 to remove it) and VVC (+0.91 to remove it),
    is level on H.264 and AV2, and hurts VP9 (+1.30).
  - PC CPU (3.5): it costs 2 to 3 times more, and only HEVC keeps a margin (+0.23 to remove).
    VVC is neutral (-0.12 to remove), and AV1 loses (+0.33).
  - The feature's value is mostly its CPU price. Uniform proposal: on from slow down in every
    codec, decided by bundle 3 on the chips' own timing. If it fails on CPU, the fix is to
    gate the SSIM-RD λ map's extra search by a λ-scaled threshold, not per-codec pins.
- **H.264 scaling lists**: the veryfast pin off loses 1.71 (6/6 clips better with lists).
  Slower is level (+0.18 at k 0.012, with a wide interval). Uniform: on at every rung. Both
  pins were set on the 12-clip replay; slower's "1.86 apart on both chips" was not reproduced.
- **The shared chroma policy, as implemented, is not a uniform setting to adopt.**
  - It codes chroma coarser than every codec's own offset: MS-SSIM (luma only) gains, while
    PSNR-YUV and VMAF lose 1.5 to 19 %.
  - Uniform chroma needs a policy whose target matches the finer chroma the codecs found:
    `chroma.offset` well below -1, chosen per QP-eq once for all codecs.
  - That is a design task, not a screen of today's policy (section 5).
- **Noise skip** is inert on this content (dJ ±0.03) at +0.3 to +1.4 % CPU. It stays an
  application setting for still cameras, off in the presets.
- **Reuse at veryfast**: see 3.5. Its cost is codec-dependent (AV1 0 %, H.264 +3.3 %, VP9
  +1.8 %), so neither uniform setting is free. Bundle 1 screens "off at veryfast" on all three
  veryfast rungs.
- **H.264 decimation**: x264's and JM's 4 for the 8x8 threshold is clearly worse on our
  metrics (+1.56, 5/6 clips). The tuned 2 stands on measurement. The trailing-dots agent's
  lone-coefficient finding (33.6k to 3.2k lone 8x8 blocks, no visible change) is a cosmetic
  count, not a front gain. Decimation stays with the trailing-dots agent; for uniformity see
  section 5.

## 4. Gated decisions: continuous, fixed or switched

| decision | mechanism now | class | conversion |
|---|---|---|---|
| HEVC intra NxN (`hevc.intra_nxn_min_cost`) | tried above λ·N per sample | (a) | the model for the others; but `hevc.intra_nxn` 0 at faster/fast is (c): express it as a higher `min_cost` there |
| final intra candidate (`decision.final_intra_gate_lambdas` 0.03) | λ-scaled | (a) | none |
| rate trim (`quant.rd_trim*`) | λ·bits against added distortion | (a) | none (but see "trellis vs rate trim") |
| H.264 I_NxN gates (`intra8x8_gate_satd`, `intra4x4_gate_satd`) | fixed SATD/sample tuned at QP 36; medium 9.6, slower 22.6/9.44, veryfast 4x4 at 64 | (b) | `h264.intra_nxn_gate_lambda` exists (sqrt λ): make it the only form, presets set its multiple. Better: one shared I_NxN/intra-split estimate (section 5) |
| H.264 P-frame I8x8 (`h264.intra8x8` 1 at faster/veryfast) | switch | (c) | the same gate at a higher multiple |
| engine DC-intra-in-inter gate (`decision.intra_gate_variance` 64; H.264 16, HEVC 0, VP9 6.857, slowest 16, VVC slower 59) | fixed residual variance per sample, per-codec values | (b) | `decision.intra_gate_lambdas` exists, off everywhere: make it the engine default, one multiple per rung |
| AV2 key flat gate (`av2.intra_flat_gate`) | fixed energy per sample (0, off) | (b) | λ-scale it if adopted |
| intra-in-inter DC only (`hevc/vvc/vp9.inter_intra_dc_only`, `vp9.inter_intra_tx_depth`) | per-codec switches | (c) | one shared candidate-count threshold |
| trellis vs rate trim (`quant.trellis` 0/1, `quant.rd_trim` 0/1) | two mechanisms swapped per rung | (c) | one RDOQ with a λ-scaled effort knob (states, or the gain at which the trellis runs on a block); out of this audit's ownership (decimation agent) but listed for the principle |
| decimation (`h264.eliminate_*`, `*.shave_gap`, `av1.shave_min_zero_run`, `quant.rd_trim_block`) | fixed cost units or fixed positional gaps, four mechanisms | (b) | one shared λ-priced rule (the rate trim's block and trailing rules already are) |
| reuse, layer propagation, MC AQ, key AQ, CSF, scaling lists | on/off pins per rung | (c) | strengths: one engine value; a preset changes a strength only as a speed tier (CPU-costing: off at the fast end), never as a checkerboard |
| VP9 non-base loop filter (`nonbase.vp9.filter_level_scale` 0 / 0.44) | per-preset switch-like scale | (c) | see loop filter, section 5 |
| AV2 chroma deblock (`av2.deblock_chroma` 0 at faster/fast) | switch | (c) | speed tier, monotone; acceptable as a CPU tier |

## 5. Proposals: the uniform setting per feature

Every feature takes one engine default. A codec `DEFAULT_PARAMS` entry or a preset pin stays only
where the "kept deviation" column gives a reason. "Change" lists the files that move.

### 5.1 Per feature

| feature | uniform setting | change | kept deviation, and why | free evidence |
|---|---|---|---|---|
| psy decision term `decision.psy_strength` | 0 everywhere | remove H.264's 0.25 | none | 3.1: off better in H.264, on worse in all five others |
| variance AQ `rate.aq_strength` | 0 | delete VP9 fast's dead 3e-4 pin (and l2/l3-fast): exact, no screen | none | 3.1 |
| persistence AQ `persist.strength` | 0 | none | none | 3.1 |
| reuse `persist.reuse` | 1 (engine), 0 at veryfast in every codec (speed tier) | AV1 veryfast pins 0; VP9 faster's 0 is screened | veryfast tier: CPU-saving, monotone (flag: AV1 about +0.5, 3.5) | 3.2, 3.5 |
| reuse level price `persist.reuse_level_price` | 0 | VP9 `DEFAULT_PARAMS` 1 goes, unless bundle 1 shows a VP9 reason | none yet | not measured here |
| base-frame MC AQ `rate.base_mc_aq_qp` | 0 | remove HEVC `DEFAULT_PARAMS` 4 and its pins, VVC `DEFAULT_PARAMS` 4 and pins, VP9 slow/slower pins | none (flag: HEVC loses +0.13 to +0.31) | 3.1: within ±0.3 everywhere, H.264 +0.56 |
| key AQ `rate.key_aq_qp` | 0 (alternative: 4 everywhere; bundle 1 arm B decides) | remove HEVC `DEFAULT_PARAMS` 4 and the faster/fast pins | none | 3.1: -0.26..+0.26 |
| layer propagation `layers.propagation` (+ `_flat`, `_grid` 3, `_prekey` 1 as the engine default form) | engine: on with flat form, grid 3, prekey; presets from medium up pin 0 (speed tier) | HEVC slower, VVC slower/veryslow, H.264 and VP9 slow/slower gain it; AV1 faster, AV2 medium and VVC medium lose it | the medium/slow switch point, for CPU (+2..+4 %) | 3.1: medium a wash |
| CSF trellis + SSIM-RD | engine: `quant.trellis_csf` 0.5, `decision.ssim_rd_strength` 0.5; medium and faster pin 0 (tier) | H.264, AV1, AV2 slow/slower gain it; VP9 too unless bundle 3 confirms its loss | VP9 only if the 64-clip screen confirms (+1.30 here) with a cause | 3.2 |
| CSF rate trim `quant.rd_trim_csf` | 0 | none | none | never adopted |
| psy-RD `psy.rd_strength` | 0, user switch | none | design reason (class A) | 64-clip HEVC medium |
| noise skip | 0, application setting | none | still-camera mode, not a preset tier | 3.1: inert |
| scaling lists / QM | H.264 on at every rung; HEVC on; VVC: implement lists (code work, a C gap); AV1/AV2 QM: re-measure with the vector quantiser, then decide; VP9: none (no syntax) | H.264 veryfast and slower pins go | VP9 (syntax) | 3.2: veryfast -1.71, slower level |
| chroma | design one shared policy whose QP-eq target matches the codecs' tuned offsets, then move all six onto it; until then the per-codec offsets stay (units are syntax) and the per-rung chroma pins go (AV1 -24 at fast rungs, VP9's -11/-7/-6/-14 and gap 3/0, AV2 coarse 0/-5/-12) in a bundle | per-rung chroma pins | per-codec offsets, until the shared policy exists | 3.1: today's policy loses everywhere |
| decimation | one shared λ-priced rule (the rate trim's block and trailing rules) replacing `h264.eliminate_*`, `shave_gap`, `shave_min_zero_run` | code work, owned with the trailing-dots agent | H.264 keeps 2 until then (3.2: 4 loses 1.56) | 3.2 |

### 5.2 Loop filter

- **One policy:** each codec's filter level comes from its own reference rule (the syntax and
  arithmetic differ, so the rule is codec code), times one engine-wide multiplier that is the
  same on every frame and every rung. No per-frame-role or per-preset scale.
- **VP9:** `vp9.filter_level_scale` 0.6274 on every frame and rung. The fast/veryfast/l2/l3
  pins of 1.0 and the non-base 0 and 0.44 go. If veryfast's CPU (+6 %) does not pay, the
  speed tier is a *lower* scale on every frame, never a per-role switch.
- **AV1:** keep the fitted level × 1.0. A libaom-style per-frame search is a quality idea, not
  a uniformity fix.
- **H.264/HEVC/VVC:** offsets 0/0, as now. The trailing-dots agent's H.264 +2/+2 (it removes
  frozen edge specks at +0.04 % bytes) is that agent's test. If it lands, the cross-codec rule
  asks the same question of HEVC and VVC. The free +1/+1 here (= +2/+2 in offset units) is
  neutral on VVC and +0.31 on HEVC, so no case on metrics: the specks are a visual reason, to
  be checked by eye on HEVC/VVC streams.


### 5.3 Intra size and mode gating: one shared λ-scaled mechanism

**Gates found** (class from section 4):
- H.264 I_NxN gates (b) and P-frame I8x8 switch (c);
- engine DC-intra-in-inter gate `decision.intra_gate_variance` (b): fixed 64 variance per
  sample, overridden per codec (H.264 16, HEVC 0, VP9 6.857, slowest 16, VVC slower 59). Its
  λ form `decision.intra_gate_lambdas` exists but is off;
- HEVC `intra_nxn` (c, off at faster/fast) and `intra_nxn_min_cost` (a, λ per sample);
- HEVC `intra_tu_depth` 0/1/2 (c);
- VP9 `intra_tx_depth`, `inter_intra_tx_depth` (c, with a checkerboard 3/0/3/3/3/3) and
  `inter_intra_dc_only` (c);
- VVC `inter_intra_dc_only` (c) with `coarse_intra_dense_share` (a fixed share);
- AV2 `p_intra_modes` (c, 0 to slower's 3) and `intra_flat_gate` (b, off);
- the key planner's `planner.intra_min_log2` (c, AV2 faster 4) and `planner.intra_flat_stop`
  (a, λ per 8x8, off).

**Proposal.** One engine estimate, `IntraSizeGate`, in nc-encoder:
- For each block, the likely gain of splitting intra prediction (or adding a mode class) is
  estimated from statistics pre-analysis already has: the 8x8 cells' variance and their
  gradient energy. The estimate is compared with λ times a per-preset multiple:
  `decision.intra_split_lambdas`, one value per rung, falling from veryfast to the slowest.
- The codec supplies only which sizes and modes its syntax has (H.264 I16/I8/I4, HEVC NxN and
  TU depth, VVC/AV1/AV2 partitions, VP9 transform depth).
- It replaces the per-codec fixed gates and switches above. HEVC's `intra_nxn_min_cost` is the
  template: it is already λ-scaled, per sample.
- The engine's DC-intra-in-inter gate moves to its existing λ form now. Its multiple per rung
  is to be calibrated, because the per-codec fixed values do not translate into one multiple
  without a measurement.

**Steps.**
1. H.264 now, no new code: `h264.intra8x8` 2 and `h264.intra_nxn_gate_lambda` 1 at every rung,
   with presets setting only the multiple. That is bundle 7.
2. The shared gate: code work, one agent, then a screen per codec.


### 5.4 Clean-ups that need no screen (exact or comment-only)

- Delete VP9 fast's `rate.aq_strength = 0.000301923` (and in `l2-fast`, `l3-fast`): it rounds
  to 0 and the term is skipped exactly. Check with `preset_identity`.
- Fix the VVC `rate.base_mc_aq_qp` comment in `nc-vvc/src/backend.rs`, which disagrees with the
  pins and the ledger. Moot if bundle 1 removes the feature.
- `check_preset_monotone.py` accepted two `# Non-monotone:` justifications measured on 12 clips
  (HEVC `rate.base_mc_aq_qp` at veryslow, H.264 `h264.scaling_list` at slower). By the
  2026-11-29 reliability analysis such a margin is not evidence, and the free sweep did not
  reproduce the H.264 one. The checker could require a 64-clip result reference in the
  justification. That is a tooling question for the coordinator.

## 6. Adoption screens: plan and cost (not launched)

**Rule.** Each bundle is one arm per screened rung: the uniform setting against the rung's
accepted state, on the 64-clip sequential rule (`nceval.quick`, 16 then 48 clips, both chips;
no `--key-size` allowance). Under the monotone-ladder rule, the end rungs of each change's range
and medium are screened; rungs between follow. Bundles are independent mechanisms, so they run
in parallel against one base. A passing bundle is confirmed on a disjoint draw
(`--disjoint-from`) before it is declared in.

**Pass criterion for a uniformity move.** The owner's shared-first allowance: a uniform setting
that removes a special case is adopted when each chip's mean score is below **+0.3**, the
upper bound of the interval at most about +0.3 (CLAUDE.md "Shared first"). The plain inclusion
gate (< 0) does not apply: these are unifications, not gains. This needs the owner's
confirmation, because the inclusion gate's wording says "neutral or marginal is out". The
screen tool has no flag for a +0.3 bound other than `--key-size`, which applies the same bound.
Either the owner allows `--key-size`'s bound for these bundles, or the tool gets a
`--unify` flag.

**Price.** Per arm: the rung's measured box cost per clip on both chips (the median of its
last 16 dev-screen runs, `devscreen.run_box_seconds` × `devpool` prices and overhead) × 64
clips × 2 chips. Each call adds $0.50 for the pools' idle stop. The procedures' quoted
figure for a 64-clip arm, $0.4 to $0.7 (veryslow about 2.5×), is 3 to 5 times the measured
per-clip figure, so the totals give both as a range. An arm stopped after stage 1 costs about
a quarter.

| bundle | arms (codec rung) | measured | at the quoted rate | wall |
|---|---|---|---|---|
| 1 AQ to uniform: psy off, MC AQ off, key AQ off, reuse off at veryfast (arm B: key AQ 4 everywhere instead of 0) | H.264 veryfast, medium, slower; HEVC medium, slower, veryslow; VVC faster, medium, slow; VP9 slow, slower; AV1 veryfast (12; arm B adds 6) | $3.4 (+$1.5) | $8-12 | ~25 min |
| 2 layer propagation on from slow down, off from medium up | H.264 slow, slower; HEVC slower; AV1 faster; VP9 slow, slower; AV2 medium; VVC medium, slower, veryslow (10) | $3.6 | $7-10 | ~25 min |
| 3 CSF trellis + SSIM-RD on from slow down | H.264, AV1, VP9, AV2 at slow and slower (8) | $4.2 | $6-9 | ~25 min (AV2 slower ~40) |
| 4 H.264 scaling lists on at every rung | H.264 veryfast, slower (2) | $0.7 | $1.3-1.9 | ~20 min |
| 5 per-rung chroma pins to the codec's medium value | AV1 veryfast, fast; VP9 veryfast, faster, fast; AV2 faster, fast (7) | about $1.3 | $3-5 | ~20 min |
| 6 VP9 loop filter: one scale on every frame and rung | VP9 veryfast, faster, fast (3) | $0.8 | $1.5-2.5 | ~20 min |
| 7 H.264 intra: I8x8 on and λ-scaled I_NxN gates at every rung | H.264 veryfast, faster, medium, slower (4) | $0.9 | $1.8-2.4 | ~20 min |
| fresh confirmation of each passing bundle on a disjoint draw | as above, about once more | +$13 | +$25-35 | |
| **total** | about 55 arms + confirmations | **about $29** | **about $60-80** | about 1 h with the pools warm, all bundles in parallel |

The account is at its $965 stop line, so nothing is launched. With a budget of about $30 the
bundles run at their measured cost; at the quoted rate, $60 to $80. Priority if the budget is
smaller:
1. bundle 1 (largest clean-up, and a clear gain: psy off);
2. bundle 7 (H.264 intra, about -1 at faster here);
3. bundle 4 (H.264 veryfast scaling lists, -0.34 to -1.71 here);
4. bundle 3, then 2, 6 and 5.

## 7. Never measured under the current method

No feature here has a 64-clip verdict except psy-RD. Under the 12-clip timed screen (B1), the
11-29 replays measured:
- variance AQ (HEVC, VVC);
- base-frame MC AQ and key AQ (every codec);
- the chroma ramps (AV1, VP9);
- scaling lists (H.264, HEVC);
- CSF + SSIM-RD (HEVC, VVC).

Never measured with priced CPU before today:
- persistence AQ;
- the psy decision term outside H.264;
- reuse;
- layer propagation except AV2;
- noise skip;
- CSF + SSIM-RD on H.264, AV1, VP9 and AV2;
- AV1/AV2 quantization matrices;
- the decimation thresholds;
- VP9 and AV1 loop-filter scales;
- H.264's intra gates.

Unmeasured anywhere: VVC scaling lists (not implemented).

## 8. Adoption screens and what landed (2026-11-30, afternoon)

**How they were run.** The owner agreed the plan, the budget and the pass bar:
- **Rule:** `nceval.quick --unify` (d932acdc3): upper bound and both chips' means at most
  +0.3 (PROCEDURES "Three-stage checks").
- **Clips and chips:** the day's draw, 15 + 47 = 62 clips, c8i and c8g timed, stage 1 first.
- **Spend:** about $14.5 by the tools' estimates. The account went from $964.44 to $979.38, a
  figure that includes the key-frame agent's screens in the same hours. The stop line is
  $1010 (011d636c2).

**Tool fix found on the way (586834a57).** V6's canary limits stayed at the benchmark's
2 % / 4 %, though a dev screen's bound has been 10 % since 2026-11-29. As a result:
- c8g boxes drifting 2.5-4.3 % left whole clips untimed;
- each screen re-coded those clips once, then gave NO VERDICT.

The limits now scale with the screen's bound. The two H.264 arms that had ended NO VERDICT
were then judged for real:
- veryfast psy off: resumed on the fixed code, -0.56 (upper bound -0.08);
- veryfast scaling lists: -1.69 (upper -1.14) over 61 clips. The 62nd clip has no BD because
  its MS-SSIM curve lies wholly above the base's (scaling lists made it much better); it was
  left out and is named here.

Scores below: mean, upper bound in brackets; "s1" is a stage-1 stop.

| bundle | arm | result | landed |
|---|---|---|---|
| 1 psy off (H.264) | veryfast / medium / slower | -0.56 (-0.08) / -0.54 (-0.43) / -0.12 (-0.01) | 270fa3110: `decision.psy_strength` 0 in every codec |
| 1 MC AQ off | HEVC medium (+ key AQ) / slower / VVC faster / VP9 slow, slower | +0.35 (+0.62) / +0.31 (+0.49) / +0.35 s1 / +0.31 s1 | no: MC AQ pays where it is on; the pattern stays, now on 64-clip evidence |
| 1 key AQ off | HEVC veryslow | +0.00 (+0.01) | no: with MC AQ kept, one rung alone would checkerboard |
| 1 reuse off | AV1 veryfast | -0.24 (+0.05) | 3500a15a9: off at veryfast in H.264, VP9 and AV1 |
| 7 H.264 intra | veryfast / faster / medium / slow / slower | +0.35 upper (fails) / -1.13 (-0.80) / -0.46 (-0.20) / +0.10 (+0.26) / -0.43 (-0.24) | 2756442cf: `decision.intra_split_lambdas` 0.651 from faster to slower; P-frame Intra_8x8 at faster; veryfast keeps the fixed gates |
| 4 H.264 scaling lists | veryfast / slower | -1.69 (-1.14, 61 clips) / -0.10 (+0.15) | 270fa3110: on at every rung |
| 3 CSF + SSIM-RD | AV1 slow / slower | -0.49 (-0.03) / -0.57 (-0.21) | c4567df0a |
| 3 | AV2 slow / slower | -0.41 (+0.08) / +0.17 (+0.29) | c4567df0a |
| 3 | H.264 slow / slower | +0.16 (+0.34) fails / -0.13 (+0.05) | c4567df0a: slower only |
| 3 | VP9 slow / slower | +0.08 (+0.41) fails / +0.01 (+0.26) | 2756442cf: slower only |
| 2 propagation on | H.264 slow / slower; HEVC slower; VP9 slow / slower; VVC slower | +0.38 s1; +0.48 (+0.94); -0.34 (+0.56); -0.31 (+0.41) / -0.14 (+0.58); -0.18 (+0.42) | no |
| 2 propagation off | AV1 faster; AV2 medium; VVC medium | -0.20 (+1.12, one clip +51 %); +0.69 s1; +0.08 (+1.01) | no: the pattern stays |
| 5 chroma pins | AV1 veryfast / faster / fast at -32 | -0.19 (+0.20) / -0.20 (+0.12) / -0.10 (+0.21) | c4567df0a |
| 5 | AV2 faster / fast at coarse -12 | -1.00 (-0.76) / -0.09 (+0.03) | c4567df0a |
| 5 | VP9 veryfast / faster / fast at -14 | +0.24 (+0.45) fails / -0.25 (-0.03) / -0.67 (-0.39) | c4567df0a: veryfast keeps -11 |
| 6 VP9 loop filter, 0.6274 on every frame | veryfast / faster / fast | -0.78 (+0.24) / -0.39 (-0.22) / +0.09 (+0.37) fails | no: fast's failure would leave a checkerboard |
| 6 VP9 non-base filter like base (1.0) | veryfast / faster | -1.01 (+0.18) / -0.51 (-0.22) | 2756442cf: the per-frame-role switch goes |

**Where the free sweep (section 3) misled.**
- MC AQ: the sweep put removal within ±0.3; on 64 clips it costs +0.3 to +0.35 in HEVC, VVC
  and VP9.
- Layer propagation: every flip, in either direction, fails the upper bound. Its spread is
  wide, with single clips at +9 % to +51 %.
- Six clips rank, they do not decide (the 2026-11-29 reliability result, again).

**Still not uniform, now with 64-clip reasons:**
- MC AQ (HEVC, VVC, VP9 slow and below);
- layer propagation's per-codec pattern;
- CSF + SSIM-RD at H.264 and VP9 slow (on only at their slowest rung);
- VP9 veryfast chroma -11;
- H.264 veryfast's fixed intra gates;
- VP9's base filter scale: 1.0 at the fast rungs, 0.6274 from medium.

**Next.** The shared intra gate (7c9e53202) is in place. The remaining per-codec intra
switches (HEVC NxN and TU depth, VP9/VVC intra-in-inter, AV2 P-frame modes) move onto it as
per-rung multiples, each screened at its end rungs and medium.
