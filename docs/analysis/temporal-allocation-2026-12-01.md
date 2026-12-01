# Causal temporal quality allocation (mb-tree without lookahead): inventory, prize check, verdict (2026-12-01)

**Question (owner).** Would one causal temporal-allocation mechanism (code blocks that later
frames reuse finer, blocks soon replaced coarser, from measured history) move the front,
especially on our weakest content, videocall and static?

**Answer: no measurable prize; nothing was built.**

- The area has had about fifteen attempts (section 1). The frame-level form (the QP cadence
  with inherited depth) is adopted and worth 5 to 7 % J. Every block-level form measured
  0.3 to 1 % at best before its CPU, and nothing on 64 clips.
- A free prize check on the weakest classes (section 3): the existing block-level terms,
  forced on at medium over a long single-key window, read 0 or worse on videocall in all three
  codecs tried (H.264 +1.1 to +3.3 %, AV1 +0.3 to +2.4 %, HEVC -0.3 to +0.1 %), and mixed on
  static.
- The reason (section 4): the allocation is already in place. On videocall clips the cells
  whose source has been still for 8 frames or more sit 6 to 14 dB above the moving cells and
  hold only 1 to 16 % of the squared error; 60 to 97 % of it is in the moving cells. That gap
  is what the `1/(1 + R)` rule asks for, and the still cells are near the sensor-noise floor.
  Removing *all* the long-still error would be worth at most 0.4 to 0.75 dB PSNR-Y on the
  stillest clips, for unbounded bits.
- So the loss on videocall (H.264 veryfast against our faster: 24 %) is in how moving content
  is coded, not in where the bits go between still and moving blocks. Two leads that are not
  block allocation are in section 6.

Nothing here changes a stream. Scratch: `~/nanocodec-data/scratch/temporal-alloc/`
(`ploop.py`, `spec1.json`, `out1.json`, `cls.py`, `split.py`).

## 1. Inventory of prior attempts

Sources: the ideas ledger (`nceval.levers ideas search` for persistence, propagation, reuse,
mbtree, tpl, mc aq, key aq, cadence, inherit, still, lambda, aq, refine, cyclic, forecast,
allocation, videocall, static), the code, `docs/handoff/block-aq.md`,
`docs/handoff/temporal-lambda.md`, `docs/analysis/persistent-region-coding-2026-11-14.md`,
`docs/analysis/frame-allocation-2026-11-21.md`,
`docs/analysis/perceptual-feature-audit-2026-11-30.md` and the commit log. The branches of the
unlanded attempts (`aq-rescreen`, `causal-tpl`, `temporal-lambda`, `analysis/persistence`) no
longer exist; their docs and ledger rows are the record.

"Idea or measurement" says whether the failure belongs to the idea or to how it was measured
(before 11-28 screens were 12 to 24 clips and CPU was unpriced).

| # | Attempt | What it does | Result | Idea or measurement |
|---|---|---|---|---|
| 1 | Persistence AQ (`persist.strength`, 11-10) | moving average of each 8x8 cell's motion-search error; two-sided zero-mean log offset on every frame | 11-11: AV1 +3.8 to +7.7 %, H.264 +4.7 to +6.1 %; 11-30 six clips: H.264 +2.97, VP9 +1.42 | Idea. It measures predictability, not reuse, and coarsens the unpredictable blocks that carry the bits. AV1 delta-q signalling 118 -> 862 bits a P frame. The 11-11 figure was one or two clips; 11-30 repeats it |
| 2 | Causal TPL reuse-forecast AQ (`persist.forecast`, 11-11, not landed) | mb-tree's one-step propagation, a motion-compensated moving average, offset `strength * log2(1 - f)` (finer only) on every frame | AV1 +6.6 %, H.264 +6.2 / +4.2 % | Mixed. Never class-balanced (one or two clips, bodycam first). But the offset form is flawed too: it refines the same long-lived cells on every frame instead of once, and a block coded finer than the frame cannot take the static skip; the frame quantizer rose to pay (AV1 P qindex 163 -> 174.5) |
| 3 | Layer propagation, layered form (`layers.propagation`, 11-18) | mb-tree one layer period late; one-sided coarsening of unreused blocks on T0 frames; grid, self-gate, pre-key stop | AV1 faster L3 -1.32 %, final check -0.88 % (unpriced); other layered presets +0.3 to +0.9 or 0 | Real but small |
| 4 | Layer propagation, flat-cadence form (`layers.propagation_flat`, 11-21) | the same over QP-cadence cycles | long-window probes -0.3 to -2.1 % (unpriced, 6 to 24 clips); CPU +2 to +4 %; 11-30 64 clips: every flip, either way, fails the upper bound, single clips +9 to +51 %; medium "a wash" | Measurement corrected the old gain: priced and on 64 clips it is not there |
| 5 | λ-only propagation (11-18) | the offsets as λ only | about 0, removed | Idea |
| 6 | Base-frame MC-confidence AQ (`rate.base_mc_aq_qp`) | zero-centred, MC goodness x low-vector weight, cadence base frames | 64 clips: removing it costs HEVC medium +0.35, VVC faster +0.35, VP9 slow +0.31; on, H.264 medium +0.55, AV1 no monotone pass | Real, about 0.3 %, codec-dependent; hand constants, not λ-derived |
| 7 | Periodic-key persistence AQ (`rate.key_aq_qp`) | the same weighting on periodic keys | -0.1 to +0.1 in every codec | Idea: nothing there |
| 8 | Frame-level reuse-weighted levels, hindsight oracle (11-21) | every inter level weighted by measured reuse, with hindsight | -0.3 to +1.1 %, the opposite-sign control no worse | Idea, and an oracle: no prize at frame level beyond the cadence |
| 9 | QP cadence with inherited depth (`qp_cadence.rs`, `inheritance.rs`, 11-15) | every fourth or eighth frame finer, the depth from the measured inheritance | **adopted**; cadence off costs +5 to +7 % | This is the mb-tree idea at frame level, and it holds most of the prize |
| 10 | Reuse term (`persist.reuse`, 11-10) | refines a still cell that a coding left below its restore or inter-level quality, priced at `λ / (1 + R)` | **adopted** as a recovery mechanism (J +0.2 to +0.9 %, fixes static recovery) | It restores; it does not lift healthy still cells to a reuse-warranted quality |
| 11 | Planned still refinement with a loan, and the hold (`rate.refine`, `rate.hold_still`, 11-14, not landed) | refine still cells on purpose at `λ / (1 + R)`, funded by a loan; hold them otherwise | refine failed (H.264 rate 1.016 to 1.034, mean -0.94 to +0.19 dB); hold gains on H.264, fails on AV1 | Mostly implementation (planner saw one row in four, the cost model swung 5 to 20x, AV1's 64x64 delta-q pooled the hold); six still points under pre-benchmark conditions, never re-measured |
| 12 | Cyclic spatial cadence band (11-14) | a refresh band in place of whole base frames | 600-frame final +2.01 %, pan guard | Idea |
| 13 | Refinement after every periodic key (11-30); key-group per-block refinement (11-24); reuse offsets on keys, five variants (11-21 to 11-27) | per-block still refinement around keys | rejected or neutral | Idea |
| 14 | Variance AQ (several, 11-08 to 11-30) | not temporal; same plumbing | +0.5 to +11 % | Idea |
| 15 | What SVT-AV1 `--rtc` and libaom RT do (read 11-18) | no TPL or propagation in low delay; cyclic refresh and fixed layer offsets only | | The reference encoders do not have this lever either |

## 2. Diagnosis: what the fragments model and what a proper model would add

- **Persistence AQ** models predictability (low motion error), which is not reuse: a block can
  be predicted well and replaced next frame.
- **Layer propagation and base-frame MC AQ** model one period of reuse and act on base frames
  only, by coarsening or re-centring. Each has its own hand constants, gate and frame-role
  restriction, which is where the codec-dependent patchwork comes from.
- **The reuse term** prices at `λ / (1 + R)` but only restores damaged still cells.
- **Compared with mb-tree**, none carries a per-block lifetime forward across frames. A proper
  causal version would keep one per-cell survival state (content that has survived `n` frames
  along its motion is expected to survive `n` more), price every block at
  `3 * log2((1 + R_block) / (1 + R_frame))` QP units times one strength, and apply it only on
  the frames that refine (never as an every-frame finer shift, the flaw of attempt 2). That
  design would replace `layers.propagation*`, `rate.base_mc_aq_qp`, `rate.key_aq_qp` and
  `persist.strength`, and it would be cheaper than the period buffer and backward pass that
  cost propagation +2 to +4 % CPU.
- **Why it was not built:** such a mechanism only moves quality between long-lived and
  short-lived blocks. Sections 3 and 4 show that on the content it is meant for, that movement
  has already happened, through the static skip and the cadence's base frames: x264's 5 to
  15 % is against a flat-QP baseline that we do not have.

## 3. Prize check: the existing block terms forced on (free, build box)

- **Setup.** Head d1d67e393, medium rung of H.264, HEVC and AV1; 450 frames from frame 0, one
  key; the benchmark's CBR conditions and ladder (`fairness.own_conditions("cbr")`,
  `rate_ladder`), rungs under the 50 % cap; per clip BD-J (PSNR-YUV, VMAF v1, MS-SSIM in
  thirds, `nceval.bdj`); CPU-seconds on a shared box (noise about ±3 %).
- **Clips (8, dev sets only).** Four videocall (`vc1k_dev`: slow/good, slow/medium,
  medium/good, fast/good), three static (`pool_meva_hospital_g301`,
  `pool_static_chirla_s024c2_360p`, `pool_aboda_video6`), one bodycam control. A crowd control
  had fewer than three legal rungs and dropped out.
- **Arms**, against a base with all three terms off (`layers.propagation`,
  `rate.base_mc_aq_qp`, `rate.key_aq_qp` at 0): `prop` (propagation 1, flat form, grid 3,
  pre-key stop), `mcaq` (4), `both`.
- **Size.** 408 encodes, about 40 min on the build box (one spot reclaim re-ran it).

BD-J %, negative is better (n: videocall 4, static 3, bodycam 1):

| codec | arm | all | videocall | static | bodycam | CPU |
|---|---|---|---|---|---|---|
| H.264 | prop | +1.02 | +1.06 | +1.30 | +0.05 | +1.5 % |
| H.264 | mcaq | +0.92 | +1.69 | +0.28 | -0.23 | +2.0 % |
| H.264 | both | +1.83 | +3.27 | +0.49 | +0.11 | +3.7 % |
| HEVC | prop | +0.02 | +0.02 | +0.01 | +0.09 | +0.2 % |
| HEVC | mcaq | -0.07 | -0.27 | +0.28 | -0.32 | -1.5 % |
| HEVC | both | +0.11 | +0.05 | +0.29 | -0.21 | -0.0 % |
| AV1 | prop | +0.72 | +1.51 | -0.44 | +1.04 | +3.3 % |
| AV1 | mcaq | -0.23 | +0.25 | -0.84 | -0.29 | +0.4 % |
| AV1 | both | +1.06 | +2.39 | -0.63 | +0.87 | +3.4 % |

- **Videocall:** no arm gains in any codec; H.264 and AV1 lose 1 to 3 %. The worst clip
  (slow motion, medium light) loses 3.6 to 9.5 % in H.264 and AV1, mostly in MS-SSIM.
- **Static:** AV1 -0.4 to -0.8 with clips at -2.1 and +1.4; H.264 +0.3 to +1.3; HEVC 0. A
  single clip's noise at this size is 1.3 to 2.2 %, so these do not differ from 0.
- Eight clips rank and flag, they do not decide. What they say is that there is no multi-percent
  effect to find on the two classes the idea was aimed at, in either direction that the
  existing terms can push.

## 4. Why: the allocation already exists (free, PC)

`split.py`: 300 frames, one key, medium, the ladder's lowest and highest rungs. Every 8x8 luma
cell of every frame after the first 30 is classed by its **source**: long-still (mean
`|src_t - src_t-1|` under 1.5 for 8 frames or more), short-still, moving. Per class: share of
cell-frames, PSNR-Y, share of the luma squared error.

| clip | codec, kbps | all dB | long-still: cells / dB / SSE | moving: cells / dB / SSE |
|---|---|---|---|---|
| videocall slow, good light | H.264 300 | 39.76 | 39 % / 45.97 / 9.3 % | 34 % / 36.63 / 69.6 % |
| | H.264 1199 | 44.21 | 39 % / 48.67 / 13.9 % | 34 % / 41.60 / 61.7 % |
| | AV1 300 | 42.15 | 39 % / 47.72 / 10.8 % | 34 % / 39.19 / 66.8 % |
| | AV1 1199 | 45.17 | 39 % / 49.10 / 15.8 % | 34 % / 42.72 / 59.4 % |
| videocall slow, medium light | H.264 300 | 38.03 | 43 % / 45.02 / 8.6 % | 35 % / 34.51 / 77.6 % |
| | H.264 1200 | 41.32 | 43 % / 47.86 / 9.5 % | 35 % / 37.93 / 75.2 % |
| | AV1 300 | 39.17 | 43 % / 46.27 / 8.4 % | 35 % / 35.69 / 77.0 % |
| | AV1 1200 | 41.97 | 43 % / 47.95 / 10.8 % | 35 % / 38.69 / 73.4 % |
| videocall medium motion | H.264 300 | 25.67 | 11 % / 31.46 / 2.9 % | 63 % / 24.28 / 87.2 % |
| | H.264 1198 | 35.46 | 11 % / 43.29 / 1.8 % | 63 % / 33.75 / 93.8 % |
| | AV1 300 | 32.01 | 11 % / 44.43 / 0.6 % | 63 % / 30.17 / 96.7 % |
| | AV1 1198 | 36.91 | 11 % / 47.97 / 0.9 % | 63 % / 35.10 / 96.1 % |
| static (meva hospital) | H.264 106 / 424 | 37.62 / 45.44 | 99.9 % of cells | - |
| | AV1 106 / 424 | 38.89 / 47.08 | 99.9 % of cells | - |

(The short-still cells are the rest: 23 to 27 % of cells, between the two in quality.)

- **Long-lived cells are already 6 to 14 dB finer than moving ones.** A block reused by `R`
  frames warrants a step `sqrt(1 + R)` finer, about 3 dB per doubling of `1 + R`: 9.5 dB at
  R = 8, 15 dB at R = 31. The measured gap is in that range. It comes from the static skip
  (a copy costs nothing and keeps the base frame's quality) and the cadence's finer base
  frames.
- **They are near the noise floor.** These clips' sensor noise is 0.4 to 0.7 (pool
  `noise_sigma`); a copy of a noisy source cannot be better than about twice the noise
  variance, 48 to 53 dB. The long-still cells are at 45 to 49 dB.
- **The ceiling.** If the long-still cells' error vanished, PSNR-Y would rise by
  `-10 * log10(1 - share)`: 0.4 to 0.75 dB on the two still-background clips, 0.03 to 0.13 dB
  on the medium-motion one. The bits for it would have to come from the moving cells, which
  hold 60 to 97 % of the error.
- **Static scenes** have no second class to trade with: 99.9 % of the cells are long-still, so
  the question is the frame-level one the cadence and the key already answer (attempts 8, 9).

## 5. Verdict

- **No mechanism built, no default proposed, no paid screen requested.** A third block-level
  variant would be re-allocating between two classes of block whose quality ratio is already
  where the model puts it. The fragments stay as the 64-clip screens of 11-30 left them.
- **The unification the audit wants** (one setting per feature) is a separate, small question:
  the 11-30 screens already say MC AQ pays about 0.3 in HEVC, VVC and VP9 and that
  propagation's flips all fail. This study adds that neither helps videocall or static in
  H.264, HEVC or AV1 at medium.
- **Limits.** Eight clips, three codecs, one rung, CPU-seconds on a loaded box. The split in
  section 4 is three videocall clips and one static clip, luma only. The verdict rests on the
  size of the effect (nothing near the multi-percent prize hoped for) and on the mechanism in
  section 4, not on the sign of any one cell of the table.

## 6. Leads seen on the way (not pursued; neither is block allocation)

- **Where the videocall error is.** 60 to 97 % of the squared error is in moving cells, at 24
  to 42 dB. The 24 % loss to H.264 veryfast on videocall is therefore a question of how the
  moving region is predicted and coded at our rungs (motion search, partition and mode choice,
  residual coding), which a per-class comparison of the two encoders' streams would show.
- **Long-still cells whose reconstruction keeps changing.** Share of long-still cell-frames
  whose reconstruction differs from the frame before: H.264 14 to 47 %, AV1 37 to 77 % on
  videocall, 3 to 19 % on the static clip. Some of that is the loop filter touching a cell
  whose neighbour was coded, and some is noise being re-coded. The hold of attempt 11 aimed
  at the second part and failed on AV1's 64x64 quantizer pooling; a count of the bits spent in
  long-still cells would say whether it is worth another look.
