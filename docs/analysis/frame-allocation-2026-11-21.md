# Frame-level bit allocation under CBR: the prize, measured (2026-11-21)

**Question (owner).** CBR plans each frame's quantizer to hit a budget, but the budget between P frames
is near-uniform. Would planning each frame's bits from content statistics (spend where later frames
reuse it, less where they do not) raise CBR quality, and improve how well frames and windows meet their
targets?

**Answer, from oracles, before any mechanism was built.**

- **Moving bits between P frames by reuse gains nothing.** A hindsight reuse weighting of every inter
  level moved J by -0.3..+1.1 %, and its opposite-sign control by -0.4..+0.2 %.
- **Choosing the cadence per clip with hindsight** gains at most 0.6-2.8 %, which is the size of the
  per-clip noise of any live parameter change (SD 1.3-2.2 %).
- **The cadence that exists is worth 5-7 %** on the product window (off: AV1 +5.1 %, HEVC +6.9 %), and
  its depth already follows a measured reuse signal (`structure.inherited_depth`, `inheritance.rs`).
- **The CBR-to-fixed-QP gap (+15..+32 % BD-J) is the key frame.** A fixed-QP key is 3.4 (static) to 8
  (drone) buffers large and 3-6 dB above the P frames before it. CBR's key is bounded near the 1.4-buffer
  re-code ceiling and, on static and drone clips, lands 1.1-2.2 dB below them. On the product window
  93-95 % of the fixed-QP-key replays break the buffer CBR runs in (71-92 % on 150 frames).
- **What is left at frame level is the still-scene burst cycle** (static, drone): the largest size-model
  errors, the re-codes, the overflows and the worst one-second windows are all there.

Nothing here changes a stream. The tools are on branch `frame-rc`.

## Method

`python3 -m nceval.rc_oracle` (2026-11-14) replays a CBR point's logged quantizers with one part changed
(`--qp-replay`; the controller's budgets and buffers run as usual, a forced frame is never re-coded).
Added for this study:

| Addition | What it measures |
|---|---|
| `reuse1`, `reuse2`, `reuse_anti` | each inter level 1 (2, -1) QP unit finer per doubling of what the next second of frames inherits from the frame, at the sequence's mean offset. The inherited share per frame is `1 - inter cost / intra cost` from the coded sizes (a macroblock tree's propagation fraction, per frame), accumulated over one second, cut at keys |
| `key_finer`, `key_coarser` | every key 4 QP units finer (coarser), inter frames as logged |
| `--arm NAME:p=v` | a live CBR arm with parameters; `best arm per clip` picks each clip's best with hindsight (it includes selection noise, so it is an upper bound) |
| `--preset`, `--rotation` | a shipped preset; a draw key of its own |
| conformity table | per point from the rate log: stream and one-second windows over target, cadence-cycle bits over budget, buffer fullness, overflows, re-codes, size-model error per role |
| per-frame logs and PSNR-Y in the report | offline fits |

The rate log gained four columns at its end (`spatial_hint`, `temporal_hint`, `camera_motion`,
`compensable`). `tools/dev/aws_measure.py` runs `nceval.rc_oracle` on a rented box.

**Runs.** Build f0845c1eb (variance-integration d83c432a8 plus the log columns; streams unchanged).
Draw key `frame-alloc-diag`, not the day's, so the adoption draw was not looked at. CPU scoring on
rented c7a/c7i.24xlarge boxes, 7 sessions, $1.07.

- **150 f**: the draw's quick level, 24 clips (crowd 4, lowlight 4, pan 4, static 3, bodycam 3,
  videocall 3, texture 2, drone 1), one key, the 4-rung ladder. AV1 medium, HEVC medium, AV1 faster
  (layered).
- **600 f**: 12 clips, two per class (bodycam, crowd, drone, lowlight, pan, static; no videocall clip is
  600 frames long), keys every 10 s. AV1 medium, HEVC medium.

Class columns are means of 1-4 clips: indicative. BD-J is the project's J (PSNR-YUV, VMAF v1, MS-SSIM in
thirds; mean of the full and lower-half BD-rates), class-balanced. Positive costs bits.

## 1a. What CBR loses against fixed QP

| BD-J % | all | bodycam | crowd | drone | lowlight | pan | static | texture | videocall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| AV1 medium, 150 f | +20.7 | +5.1 | +22.9 | +72.3 | +12.8 | +7.1 | +42.5 | +5.0 | -2.3 |
| HEVC medium, 150 f | +30.0 | +8.0 | +44.2 | +89.2 | +16.7 | +18.7 | +57.8 | +5.3 | -0.1 |
| AV1 faster, 150 f | +15.0 | -3.4 | +16.7 | +63.9 | +10.2 | -0.6 | +43.2 | -2.0 | -7.7 |
| AV1 medium, 600 f | +23.3 | +3.2 | +14.1 | +62.0 | 0.0 | +4.9 | +55.6 | | |
| HEVC medium, 600 f | +31.8 | +8.3 | +20.4 | +73.9 | 0.0 | +8.8 | +79.4 | | |

### By part (the replay chain)

| Step, BD-J % | AV1 150 | HEVC 150 | AV1 faster 150 | AV1 600 | HEVC 600 |
|---|---:|---:|---:|---:|---:|
| key allocation (fixed-QP key ratio against CBR's key, levels flat) | +13.3 | +16.2 | +9.4 | +22.2 | +23.1 |
| slow drift (flat against centred 1 s mean) | +2.5 | +8.4 | +2.2 | | |
| fast jitter (centred 1 s mean against as logged) | +2.5 | +1.1 | +1.9 | | |
| drift and jitter together (600 f) | | | | +1.2 | +5.6 |
| re-codes | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| the rest | +1.1 | +2.1 | +0.9 | -1.1 | +0.8 |

Key allocation by class, 600 f (AV1 / HEVC): static +61.8 / +61.3, drone +49.4 / +43.5, crowd
+16.8 / +24.9, pan +6.9 / +11.5, bodycam +0.4 / +0.8, lowlight -2.0 / -3.1.

### The fixed-QP key does not fit the buffer

Points whose replay goes past CBR's own worst (largest one-second window by more than 5 %, or the buffer
past the larger of 1.0 and CBR's own peak):

| Replay | AV1 150 | HEVC 150 | AV1 faster 150 | AV1 600 | HEVC 600 |
|---|---|---|---|---|---|
| fixed-QP key (`flat_key`) | 66 / 90 | 64 / 90 | 83 / 90 | 41 / 43 | 40 / 43 |
| constant level, CBR's key (`flat`) | 22 / 90 | 14 / 90 | 52 / 90 | 28 / 43 | 20 / 43 |

AV1 medium, 600 f (class means over the rungs):

| | bodycam | crowd | drone | lowlight | pan | static |
|---|---:|---:|---:|---:|---:|---:|
| CBR: peak buffer fullness (buffers) | 0.97 | 0.89 | 1.38 | 0.42 | 0.57 | 1.32 |
| fixed-QP key: peak buffer fullness | 2.58 | 1.97 | 8.02 | 3.95 | 1.22 | 3.44 |
| CBR: largest 1 s window (x target) | 1.74 | 1.70 | 2.12 | 1.29 | 1.43 | 2.09 |
| fixed-QP key: largest 1 s window | 2.29 | 2.32 | 5.40 | 1.96 | 1.73 | 3.96 |
| CBR: key at frame 300 against the 12 frames before (PSNR-Y dB) | +2.41 | +0.85 | -2.16 | +3.09 | no key | -1.14 |
| fixed QP: the same | +4.87 | +3.12 | +5.16 | +2.34 | no key | +5.85 |
| CBR: first key / second key (seconds of the stream's rate) | 0.73 / 0.43 | 0.83 / 0.58 | 1.28 / 1.14 | 0.27 / 0.28 | 0.46 / none | 1.25 / 1.10 |

The pan clips' key period is longer than their 600 frames (one key each); the drone clips have four
keys.

So raw fixed QP is not the ceiling of a stream that keeps a one-second buffer and the periodic-key pulse
guard (+0.25 dB). What a constraint-keeping stream could reach was not measured as a single number; the
two rows below bound it.

### The local slope of the key (AV1 medium, 600 f, 12 clips)

| Replay against CBR | J % | bodycam | crowd | drone | lowlight | pan | static | peak fullness, mean (max) | largest 1 s window, mean (max) |
|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| as logged | | | | | | | | 0.93 (1.40) | 1.73 (2.32) |
| keys 4 QP finer | -6.2 | -0.3 | -9.0 | -12.5 | +1.1 | -2.9 | -13.7 | 1.39 (2.45) | 2.08 (2.94) |
| keys 4 QP coarser | +1.2 | +1.2 | +5.4 | +1.7 | +0.1 | -1.7 | +0.4 | 1.06 (2.16) | 1.84 (2.83) |

Key pulse at frame 300, static / drone: -1.14 / -2.16 dB as logged, +1.71 / +0.39 dB with finer keys.

Mean PSNR-Y on the static clips by frame range (7 points):

| Stream (rate / target) | key 0 | 1-14 | 15-59 | 60-149 | 150-299 | key 300 | 301-314 | 315-359 | 360-449 | 450-599 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| CBR (0.97) | 32.18 | 31.27 | 32.10 | 32.36 | 33.11 | 31.35 | 30.92 | 31.30 | 31.85 | 32.19 |
| keys 4 QP finer (0.96) | 35.18 | 33.29 | 33.02 | 32.77 | 33.26 | 34.19 | 32.97 | 32.28 | 32.30 | 32.33 |
| fixed-QP key, flat level (0.94) | 38.77 | 35.74 | 34.50 | 33.72 | 33.32 | 38.77 | 35.90 | 34.52 | 33.73 | 33.22 |

A larger key, then cheap frames that inherit it, beats a buffer-sized key followed by refinement through
P frames, at a lower rate. The finer key is the one lever in this study with a large measured gain, and
it is a rate-rule question, not an allocation one: it needs keys of about 2 buffers on still and
near-still content (repaid inside the 5 s horizon as now). Not built: key sizing is other agents' area
(`docs/handoff/rate-control.md`, 2026-11-19 to 21), and whether a key second may reach 2.5x the target
is the owner's decision.

## 1b. Hindsight allocation between inter frames

BD-J % against the replayed CBR stream (replays) or CBR (live arms).

| Oracle | AV1 150 | HEVC 150 | AV1 faster 150 | AV1 600 | HEVC 600 |
|---|---:|---:|---:|---:|---:|
| reuse-weighted levels, strength 1 | +1.14 | +0.31 | +0.51 | -0.10 | -0.27 |
| reuse-weighted, opposite sign (control) | -0.40 | +0.19 | -0.19 | | |
| constant level (`flat`, the clip's mean, known from frame 0) | -3.86 | -6.40 | -2.76 | -0.97 | -4.13 |
| the same, only clips where every rung stays legal (n) | -4.0 (15) | -5.5 (19) | -3.2 (9) | +2.5 (3) | +7.5 (3) |
| centred 1 s mean (`smooth`) | -2.47 | -1.12 | -1.87 | | |
| trailing 1 s mean (causal, open loop) | -0.09 | -0.61 | +1.93 | | |
| first second after each key at the period's mean (`startup`) | | | | +0.46 | +1.16 |
| live: `rate.level_hint_weight=0.25` | -0.51 | -0.75 | +0.35 | +0.34 | |
| live: cadence off (`rate.cadence_period=1`) | +0.32 | +1.33 | +0.40 | +5.08 | +6.88 |
| live: `rate.cadence_period=8` | -0.07 | -0.73 | +0.11 | -0.68 | +0.32 |
| live: `rate.cadence_base_boost=6` | +1.70 | +0.79 | +0.41 | | |
| live: `rate.cadence_scale=0.5` | +3.66 | +2.74 | +3.40 | +9.49 | |
| best live arm per clip (hindsight) | -2.61 | -2.75 | -0.60 | -1.00 | -0.77 |

- **Reuse weighting.** Both signs are within 1.2 % of zero in every run, and the intended sign is the
  worse one on the 150-frame windows. Per class the largest effect is bodycam +2.8 / +1.6 / +1.1.
  Strength 2 was not run: strength 1 has no gain to scale.
- **Constant level.** On 150 frames it gains 2.8-6.4 %. On 600 frames it splits by class (AV1 / HEVC):
  drone -7.8 / -17.9, static +0.6 / -11.2, bodycam -2.6 / -6.1, against crowd +1.6 / +4.2 and
  pan +2.8 / +8.0: on moving content the level CBR follows is better than a constant one. The causal
  trailing mean recovers none of it (as on 2026-11-14), and flattening the start-up second loses.
- **Cadence.** Off costs 5-7 % on the product window (pan +14.7 / +20.7, static +8.8 / +7.3). Period 8
  is within 0.75 % everywhere, with pan -2.5 and crowd -1.7 (AV1, 600 f) against static +0.9 / +3.4.
  The per-clip best is a selection among arms whose per-clip SD is 1.3-2.2 % (`cadence_scale=0.5`:
  4.8-8.0 %), so it is not evidence of a gain.
- **`rate.cadence_scale=0.5` is not "half a cadence".** It loses 2.7-9.5 %, more than turning the cadence
  off does on 150 frames, with single clips from -19.6 to +20.8 %. Why is not known. Test: the rate log's
  `cadence_offset` column under 0.5 against the default on one clip.

## 1c. Rate conformity today

Class means over each class's points. Windows are one-second sliding windows in units of the target; a
keyless window holds no key frame. A cycle is four consecutive inter frames from a key.

**AV1 medium / HEVC medium, 600 f, keys every 10 s:**

| | bodycam | crowd | drone | lowlight | pan | static |
|---|---|---|---|---|---|---|
| stream / target | 0.991 / 0.990 | 0.993 / 0.990 | 0.975 / 0.969 | 0.988 / 0.987 | 0.988 / 0.986 | 0.969 / 0.972 |
| keyless window p95 | 1.21 / 1.26 | 1.06 / 1.08 | 1.57 / 1.53 | 1.07 / 1.07 | 1.06 / 1.15 | 1.36 / 1.47 |
| keyless window max | 1.40 / 1.44 | 1.11 / 1.16 | 1.86 / 1.92 | 1.14 / 1.16 | 1.12 / 1.35 | 1.66 / 1.75 |
| any window max | 1.74 / 1.74 | 1.70 / 1.63 | 2.12 / 2.13 | 1.29 / 1.30 | 1.43 / 1.45 | 2.09 / 2.00 |
| cycle bits / budget, p50 | 0.94 / 0.85 | 1.01 / 0.95 | 0.74 / 0.57 | 0.96 / 0.92 | 0.97 / 0.92 | 0.86 / 0.75 |
| cycle bits / budget, p95 | 1.94 / 1.99 | 1.61 / 1.57 | 2.69 / 2.68 | 1.33 / 1.33 | 1.82 / 1.62 | 2.67 / 3.26 |
| largest inter frame (frame budgets) | 8.8 / 9.6 | 6.2 / 12.4 | 17.1 / 17.8 | 4.3 / 5.1 | 12.7 / 29.1 | 24.5 / 30.4 |
| buffer overflow events per point | 0.3 / 0.3 | 0 / 0 | 3.6 / 2.4 | 0 / 0 | 0 / 0.4 | 2.0 / 0.7 |
| re-codes per 1000 frames | 0.8 / 3.9 | 3.6 / 0.5 | 34.6 / 44.8 | 0 / 0 | 0 / 0.8 | 23.1 / 9.8 |
| level move per frame (qindex / QP) | 5.9 / 1.2 | 4.1 / 1.0 | 5.1 / 1.6 | 2.4 / 0.4 | 2.1 / 0.4 | 4.6 / 1.2 |
| size model, log2(actual / predicted) SD: base frames | 0.88 / 1.06 | 0.48 / 0.54 | 1.42 / 1.96 | 0.27 / 0.30 | 0.53 / 0.81 | 1.40 / 1.81 |
| the same: other inter frames | 0.50 / 0.62 | 0.44 / 0.56 | 0.80 / 1.04 | 0.27 / 0.29 | 0.37 / 0.43 | 0.65 / 0.81 |
| base frames missed by 2x or more | 19 % / 23 % | 4 % / 8 % | 49 % / 68 % | 0 % / 1 % | 10 % / 13 % | 41 % / 54 % |

- **The ceiling holds on the whole stream** in every class (0.97-0.99).
- **Lowlight, crowd and pan conform**: keyless windows p95 at most 1.15x, almost no re-codes.
- **Drone and static do not**: keyless windows p95 1.36-1.57x and up to 1.92x, 10-45 re-codes per 1000
  frames, overflow events on most points, and half the cadence base frames mispredicted by 2x or more.
  The stream still runs under target, so these are bursts paid back, the still-scene cycle of
  `docs/analysis/rc-cost-decomposition-2026-11-14.md` ("What slow drift is on a still scene").
- On 150 frames (AV1 / HEVC) the pattern is the same: base-frame SD drone 1.92 / 2.48, static
  1.04 / 1.72, crowd 1.08 / 1.28, against videocall 0.49 / 0.50 and texture 0.44 / 0.47.

### Is sqrt(SAD) the right statistic?

An offline replica of the size model on the logged frames: `bits x step^1.1 ~ m x predictor`, `m` a
running geometric mean (0.25) per role (base, other inter), restarted at keys, first codings only. It is
not the controller (no restarts on scene changes, no refinement price, two roles instead of three), so
its absolute values are lower than the logged ones above; compare rows only. SD of
log2(actual / predicted), mean over classes:

| Predictor | AV1 150 base / inter | HEVC 150 | AV1 600 | HEVC 600 |
|---|---|---|---|---|
| temporal hint (today's) | 0.65 / 0.50 | 0.74 / 0.55 | 0.65 / 0.50 | 0.79 / 0.58 |
| no hint (the role's last sizes alone) | 0.56 / 0.48 | 0.67 / 0.52 | 0.55 / 0.46 | 0.68 / 0.50 |
| hint^0.5 | 0.58 / 0.47 | 0.69 / 0.51 | 0.56 / 0.45 | 0.70 / 0.51 |
| hint x (1 - compensable / 2) | 0.65 / 0.52 | | 0.65 / 0.52 | |
| (reference step / step)^0.5, no hint | 0.52 / 0.40 | 0.62 / 0.43 | 0.53 / 0.37 | 0.65 / 0.39 |
| hint^0.5 x (reference step / step)^0.5 | 0.53 / 0.38 | 0.62 / 0.41 | 0.53 / 0.35 | 0.65 / 0.39 |
| hint^0.5 x (reference step / step)^1 | 0.50 / 0.48 | 0.61 / 0.50 | 0.51 / 0.45 | 0.63 / 0.45 |

- **The hint at exponent 1 predicts worse than no hint at all** in every run, most on drone (base
  1.21 against 0.90, AV1 150) and static inter frames (0.70 against 0.51).
- **The reference frame's step is the better predictor**: with the hint at exponent 0.5 the error falls
  by 24-33 % on ordinary inter frames and 16-19 % on base frames.
- **Static and drone base frames stay near 0.8-1.1** under every predictor tried (HEVC 600: static
  1.23 -> 1.07, drone 1.26 -> 1.00). A frame-level statistic does not see those bursts coming.

## What this says about the candidates

| Candidate | Evidence | Verdict |
|---|---|---|
| frame budget scaled by causal reuse | the hindsight version is 0 to +1.1 %, the control no worse | rejected: no prize |
| adaptive cadence (period, depth from content) | cadence off +5..7 %, so the cadence matters; depth already follows inheritance; period 8 within 0.75 %; per-clip best inside noise | not pursued; period by motion class (pan and crowd -1.7..-2.5 on AV1 600 f) is the only lead, and earlier period-8 attempts failed on worst-1 %, flicker and long static |
| borrowing across the window on content change | start-up flattening +0.5 / +1.2; `rate.burst_loan` rejected 2026-11-15 | not pursued |
| the hint statistic | exponent 0.5 and a reference-step term cut the replica's error 16-33 % | the one frame-level mechanism worth building: cheap, serves conformity; J effect not known |
| `rate.level_hint_weight` < 1 | live at 0.25: -0.51, -0.75, +0.35 (150 f), +0.34 (600 f); not on in any preset | not adoptable as it is (2026-11-14: L2 +0.30) |
| model per role by content class | static and drone base frames miss under every predictor | not pursued as a model; it is the burst cycle |
| key size on still content (not in the brief) | keys 4 QP finer: -6.2 % (static -13.7, drone -12.5, crowd -9.0), buffer peak 0.93 -> 1.39 | the large lever; needs an owner decision on how large a key second may be |

## Open

- The constraint-keeping ceiling as one number: the largest key that keeps a stated key-second bound
  (say 2.5x), by replay over a grid of key shifts, per class.
- The key slope on HEVC and on the layered presets (run for AV1 medium only).
- Whether a size model with the reference-step term changes J or the conformity table: build it
  default-off in `rate_control.rs` (`RateModel`), then `nceval.quick`.
- Why `rate.cadence_scale=0.5` loses more than no cadence.
- The 150-frame window has one drone clip and two texture clips; the 600-frame window has no videocall
  clip.
