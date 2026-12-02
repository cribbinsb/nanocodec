# Preset separation: Default = quality point, Fast = speed point (presets2 agent)

External preset survey and ranked levers/arms: [preset-toolsets.md](preset-toolsets.md).

Goal (Mark, 2026-11-08): Default must cost at least 1.5x Fast's single-core CPU
and buy real quality for it. Roles are in PROCEDURES "Preset roles". Work dir:
`~/nanocodec-data/work/presets2/` (screens/, costs.jsonl, study scripts).

## Where it stands (2026-11-09 00:10)

- **Before:** Default/Fast host P instructions differed by 2.6% (AV1, q180) and
  2.7% (HEVC, QP 36); 8% / 5% at q220 / QP 42. HEVC Default already carried
  every Fast setting except early merge.
- **AV1 Default landed (ad3a648):** sub-pel margins 1, ungated full-pel probe,
  cheap-vector refinement (gate 0.05), inter transform split (energy 0.25).
  - cqp proxy-6: PSNR-YUV / VMAF v1 -6.53% / -6.22%, every class better;
  - long GOP (300f, one key; crowd09, lowlight_city_night, pan0223): -6.89% / -6.51%;
  - J_real proxy-4 vs the old Default: J-full -4.0%, J-low -2.9%, worst-1%
    better, no guard; vs AV1 Fast: J-full -5.8%, J-low -3.9%;
  - +29.7% P instructions (q180), +20% (q220). Fast is pinned (byte-identical),
    so Default/Fast = 1.33 / 1.30. **Fast still has to come down ~12%.**
- **HEVC:** nothing landed. Param-level quality arms are nearly exhausted:
  seed 0 -0.93% at +4.8%; SAO row 1 -0.72% at +8%; the hevc-better planner
  is neutral; 8x8 inter blocks hurt; a 7-arm bundle gave only -1.1% at +36%.
  The HEVC pan agent is screening refine_cheap_vector + probe for HEVC Default
  (-3..-4.5% on pans, +11%); fold that in rather than duplicate it.
- **Param bundles for Fast lose too much** (AV1 seed .5/near 1/chroma skip 10/
  no probe/pretx 100: -14.5% CPU, +23% BD; HEVC with SAO off -12%, +8%; seed .5
  is the worst single lever, early merge .12 and 32x32 minimum blocks next). So
  Fast is being found by search.

## Pareto search (running, autonomous)

`nceval.tune search` per codec, spaces and seeds in
`work/presets2/{av1,hevc}_{space,seeds}.json` (24 / 23 params, including the
parked arms and the new speed params), 6 clips (bodycam_bc1, crowd_mot17_09,
crowd_pp22_027, lowlight_city_night, pan_jaad_0223, static_meva_hospital), 60
frames, class guard 6, surrogate every 3rd trial, warm start from the -e
studies. Driver: `work/presets2/loop_study.sh` (25-min resumable slices; stop
with `touch work/presets2/STOP.<study>`), progress `python3 prog.py <study>`.

- Studies: `presets2-hevc-f` (running), `presets2-av1-f` (starts when the
  `presets2-av1-e` slice exits). The -e studies used `--ladder` before the
  cost-QP fix (15a2af6): their CPU ratios are biased; divide by the default
  trial's ratio (HEVC e: 0.898).
- About 35-40 min per trial at load 30 (machine-bound), ~10 trials/h.
- Early HEVC-e data (CPU normalised by the default trial): seed 0 + SAO row 1
  -2.29% at x1.35; seed 0 -1.52% at x1.22; current Fast (early merge .03)
  +2.66% at x0.93, worst class +7.5%. At this coarse cost QP the HEVC
  Default/Fast ratio of seed0+SAO1 vs Fast is ~1.45.

## Speed-lever audit (2026-11-09)

P-frame callgrind profile by stage (crowd09; AV1 Default q220, HEVC Default
QP 42; 13-frame minus 1-frame, `work/presets2/prof/pdiff.py`). AV1: residual/tx
coding 34%, mode decision ~25% (sub-pel 8%), CDEF 15%, analysis 10%, planner
10%. HEVC: residual 26%, mode decision ~18%, planner 12%, analysis 11%,
filters ~13% (deblock 6.3%, SAO 7%). Every stage over 10% has registered
levers except HEVC deblocking, now `hevc.deblock_inter` (236eeab; in
`hevc_space.json` for the next HEVC study).

## Fast's bar (coordinator, 2026-11-09)

Fast's quality bar is the external anchor, not Default: every class's J_real
quality and quality_low <= 0 vs SVT M12 rtc (H.264: openh264), at <= SVT's
CPU, with the worst-1% / flicker / pulse guards vs that anchor, and worst-1%
BD at most +10% in every class (not only class-balanced). Pick the
cheapest front point meeting it, targeting <= 0.65x Default.
`work/presets2/fastcheck.py CODEC PRESET.toml [train6|clips] [frames]` runs
that check (CBR ladder, J_real terms; appends to fastchecks.jsonl). Current
AV1 Fast (train6, 60f): class J-full bodycam -14.4, crowd -10.8, lowlight
-24.9, pan -26.5, static -46.2%; J-low worst crowd -16.8%; flicker +0.04 dB
(guard 0.05). It FAILS the per-class worst-1% limit: bodycam worst-1%
PSNR-Y +24.7% vs SVT (crowd +2.3%).

**Weakness to route (in today's AV1 Fast):** under CBR the bodycam worst-1%
luma frames are +24.7% vs SVT M12 (bodycam_bc1) while bodycam J-full is
-14.4%: a few P frames collapse (suspect motion bursts or rate-control
starvation; not yet diagnosed). Every Fast candidate must pass it.
 Studies `presets2-{av1,hevc}-g`
(class guard 25, so the sampler is no longer held near Default; HEVC space
adds hevc.deblock_inter; warm start from -e/-f) start when the -f slices exit
(`chain_g.sh`).

## Inter transform split: regression, fix, status (2026-11-09)

ad3a648 enabled `av1.inter_tx_split` (energy 0.25) in the AV1 Default; the
scoreboard agent bisected a static regression to it (homes390 q146: P frames
4.45x for +0.6 dB; static class vs SVT -14% -> +38%). f408226 turned it off.
Cause: the split compared four coded quarters only against the *coded* whole
block, and its leaves bypassed `code_plane`'s residual drops, so noise the
unsplit path drops got coded. b41273d: a block the pre-transform skip drops
is never split, and a split must beat min(coded, uncoded = prediction SSE).
Re-screen (cqp 150f, proxy-6 + homes390): -1.38% / -0.90%, every clip
<= +0.30% (homes390 -0.50 / +0.30), +10.3% / +5.0% P instructions (q180 /
q220): J at k 0.2 about +0.9 / -0.1, so it stays off; it is a seed in the
AV1 study. homes390 is in every screening set from now on.

## Study infrastructure

Any change to `eval/nceval/tune.py` changes the study protocol hash and a
resumed study refuses to run ("anchor does not match"). Studies therefore
run from a frozen worktree, `~/nanocodec-data/worktrees/presets2-frozen`
(detached at ea7d7a3), with binary `targets/presets2-j`; `run_study.sh`
points there. Current studies: `presets2-av1-h` (running),
`presets2-hevc-h` (starts after the last HEVC-g slice; `chain_h.sh`). New
levers since then (analysis.* in 50aa8fd, `hevc.deblock_inter` is in
`hevc_space2.json`) need a new frozen build and study name.

**Current studies (2026-11-09 04:47):** `presets2-av1-j` / `presets2-hevc-j`,
binary `targets/presets2-l` (frozen worktree at aa98ae0: AV1 Default
deblocks), spaces `work/presets2/{av1,hevc}_space4.json` (adds the exact-rank
margin, cheap-vector cap, analysis HME range / window exit, `av1.loop_filter`,
`hevc.deblock_inter`, `hevc.sao_chroma`), warm start from -e..-h. Fast's
per-class worst-1% is judged relative to Default (`default_worst.json`; +5
points), everything else absolute vs SVT (`fastcheck.py`).

## Default arms at k 0.1 and the ratio (2026-11-09 06:50)

Default's CPU weight is k 0.1 (coordinator). Landed: HEVC inter TU split
(94f12451; J_real full TRAIN -1.1/-0.8, long GOP -0.99/-0.56, +8-10% CPU)
and the fixed AV1 inter transform split (b13beab8; J_real proxy-6 -1.2/-0.6,
long GOP -1.39/-1.03, +7-10% CPU). Fast presets pin both off. Rejected: HEVC
trial #59 (J_real -1.5/-0.7 for +13% CPU; its cqp gain is VMAF v1 only).

Default/Fast host P instructions (crowd09 + bc1): AV1 1.49x (q180) / 1.35x
(q220); HEVC 1.40x (QP 36) / 1.35x (QP 42). Parameter-level Fast levers
bottom out near 0.70x Default at 14-46% BD (cheap-region seeds in the -j
studies), so the rest must come from structural Fast-only levers on CDEF /
loop-filter apply and the coefficient path (coordinator routes them to the
SIMD and codec agents; add them to the next study space when registered).

## Conclusion of the parameter search (2026-11-09 09:00)

Studies -e..-j (stopped; Optuna data in `~/nanocodec-data/tuning/presets2-*`):
the parameter front is exhausted for Fast. AV1-j (150 trials): the cheapest
front points (#97 x0.726, #146 x0.742 of the study anchor, +13% BD, worst
class +21..24%) cost 83-85M P instructions on HEAD, slower than today's AV1
Fast (78.7M = 0.67x Default). Stacked speed levers stop near 0.70x Default at
14-46% BD. HEVC: the levers that pass the Fast bar are now in HEVC Fast
(e523a2cc: DC-only P intra + exact-rank 1.1); chroma SAO off fails it.

Ratios (host P instructions, crowd09 + bc1): AV1 1.49x (q180) / 1.35x
(q220); HEVC 1.48x (QP 36) / 1.44x (QP 42). The rest must come from the
structural Fast levers (Fast-levers agent: non-base effort cadence,
CDF-update skipping, cheap rate estimate, HEVC P-intra gating). Restart a
study only when they are registered (fresh frozen build, new study name,
spaces `{av1,hevc}_space4.json` plus the new params), then pick Fast with
`fastcheck.py` (decide the bodycam class at 150f on all three bodycam
clips: the 60f single-clip worst-1% swings by about 2 points).

## Structural Fast levers screened (2026-11-09)

- `nonbase.av1.cdef_local_search_period` 4 on AV1 Fast: P instructions
  -2.2% (q180) / -1.6% (q220), Default/Fast 1.52x / 1.37x; 150f J_real vs
  SVT unchanged (fast-levers agent), but long GOP (300f, one key, vs Fast)
  +1.47% / +0.51%, bodycam_bc1 +3.16% / +1.62%: CDEF strength reuse drifts
  over long P chains. Not landed (coordinator); a good lever once a periodic
  CDEF refresh (full search every N frames on non-base too) exists.
- HEVC Fast: DC-only P intra + exact-rank 1.1 landed (e523a2cc); chroma SAO
  off fails the bodycam bar. SAO skip on all-skip CTBs and coarse key intra
  (4ec13a89, 3acdc703) are under the 150f fastcheck.
- Fast-bar checks run at 150 frames: shipped AV1 Fast fails crowd at 150f
  (J-full +1.0% vs SVT; STATUS open item) although it passed at 60f.

## More Fast levers screened (2026-11-09, 150f train6 J_real vs shipped Fast)

- `av1.partial_forward` (low 16x16 of 32/64 transforms): J -1.0/-1.0 but
  worst-1% Y +6.1 (static +13.1, pan +10.3); with `partial_forward16_min_q`
  180: +12.4 (static +36). Both fail the worst-1% guard; needs a gate on
  energy outside the kept band (SIMD agent).
- `nonbase.av1.pre_tx_skip_score`: a step, not a curve. Host P instructions
  vs AV1 Fast (78.54M): 60/55/53.5/52 all -1.0%, 50 -6.1%. 50 fails the
  bodycam class guard (J-low +5.4% vs +3); the milder values buy ~1% only.
  Dropped.
- `decision.static_zero_vector` (fast-levers): crowd +7.3 (crowd backgrounds
  flagged static). HEVC L1T2: crowd +2.5, lowlight +2.0/+2.8. Not in Fast.
- `hevc.fast_forward32_columns`: quality-neutral pass, no Jetson CPU gain;
  not applied (removed 2026-12-02, param purge round 2). `hevc.sao_skip_unchanged`: neutral pass, shipped (05b3166a).
  `hevc.key_intra_coarse`: passes the SVT bar but the long GOP fails
  (lowlight Q_low +3.8%); off.

## Small low-risk Fast lever list (screen as one bundle when 3+)

Coordinator, 2026-11-09: levers under ~1-2% CPU are not screened alone.
AV1 Fast list (bundle screen queued after the HEVC intra-gate screen):
- `av1.partial_forward` 1 (RD trials only, 4c6eb0c0): PC -1.35%, Jetson -0.5%.
- `av1.coeff_rate_linear` 1 (fast-levers): Jetson -0.45%.
- `nonbase.av1.pre_tx_skip_score` 60: host -1.0% (50 failed bodycam).
Bundle 1 result (150f train6 J_real vs shipped AV1 Fast, dcpu -2.5 est.):
quality +0.9% / +1.6%, every class worse; bodycam J-low +4.4 (class guard
+3) -> FAILS. Same bodycam low-rate pattern as pre_tx score 50, so the
non-base pre-tx score is the likely culprit; dropped as a bundle.
HEVC Fast list: empty so far.

HEVC Fast `decision.intra_gate_variance` 64: dropped. 150f train6 J_real vs
shipped Fast: quality +1.1% / +1.0% (every class but static ~+1%), bodycam
worst-1% Y +6.4 (over the +5-point allowance), crowd vs SVT about -2.3 ->
-1.2. Its CPU saving mostly went away once Fast codes P-frame intra DC-only
(e523a2cc): host P instructions at QP 36 gate 32/64/128 -0.83/-0.86/-0.73%.

## Ratios after the trellis Defaults (2026-11-09, HEAD 7e0fe830)

Default/Fast: x86 callgrind P instructions (crowd09 + bc1) and Jetson CPU
(core 3, 150f, 3 rotated rounds, median, geomean crowd09 + bodycam_airport;
script `~/nanocodec-data/work/presets2-ratio_time.sh` on the Jetson), combined
2:1 Jetson:x86:
- AV1 q180: x86 1.67, Jetson 1.52 -> 1.57x; q220: 1.47 / 1.44 -> 1.45x.
- HEVC QP 36: 1.65 / 1.50 -> 1.55x; QP 42: 1.50 / 1.49 -> 1.49x.
AV1 Default q220 bundle (trellis_states 2, tx-split energy 0.1, CDEF row
step 2, refine_cheap_min 0; +6.9% q220): J_real 150f -0.7 / -0.0, no guard,
J at k 0.1 about +0.34: dropped (no subset can pass). Remaining AV1 Default
arm: the key-intra bundle (-0.4 J at k 0.1), pending Mark's key-spike call
(adopted 2026-11-09 under the Default's relaxed ~15x key/P guard; below).

## AV1 Default key-intra bundle (2026-11-09, presets3 agent)

Adopted into the AV1 Default: `av1.keyframe_directional` 1,
`keyframe_angle_deltas` 1, `keyframe_filter_intra` 1 (3 RD candidates, 8
directions); AV1 Fast pins them off. Coordinator: the key/P guard is ~15x
for the Default only (Fast keeps ~10x). Key/P x86 12.8-13.3x on crowd09 /
bc1 but 20.8x on bodycam_airport (Default 12.0x there); Jetson 9.8x /
13.3x. TRAIN-18 J_real −0.3 at k 0.1 (quality −0.6% / −0.4%), no guard;
long GOP better (PSNR-YUV −0.67%). Details in av1.md.
With the directional SIMD kernels (av1-angle-simd, identical streams) the
Default key/P is x86 12.2x / 11.4x / 16.2x (crowd09 / bc1 / airport, was
13.2 / 12.8 / 20.6) and Jetson 9.4x / 8.7x / 11.9x (was 9.8 / 9.1 / 13.2):
airport on x86 is the only clip still over ~15x (av1.md). With the smooth/Paeth SIMD
kernels as well: x86 11.7x / 10.9x / 14.9x, Jetson 9.2x / 8.6x / 11.7x, so
every clip is under the ~15x guard.

AV1 Default/Fast after it (HEAD 1e6c232d): x86 callgrind P instructions
(crowd09 + bc1, geomean) 1.61x (q180) / 1.43x (q220); Jetson CPU (core 3,
150 f incl. the key, 3 rounds, median, crowd09 + bodycam_airport geomean;
`~/nanocodec-data/work/presets3/ratio_time.sh` on the Jetson) 1.51x /
1.43x; combined 2:1 **1.54x / 1.43x** (was 1.57x / 1.45x at 7e0fe830; the
x86 P ratio fell from 1.67 / 1.47 with the commits in between, the key
intra adds only ~1% to a 150-frame Default run on the Jetson). q220 is
still under 1.5x.

Under the new CPU-cost protocol (57a13e74: COST_CLIPS adds static_cam22,
geometric mean per clip), same HEAD: static_cam22 Default/Fast is 2.80x
(q180) / 1.75x (q220) on x86 P instructions and 2.02x / 1.59x on the
Jetson (150 f). Three-clip geomeans: x86 1.93x / 1.53x, Jetson (crowd09,
bodycam_airport, static_cam22) 1.66x / 1.48x; combined 2:1 **1.75x
(q180) / 1.50x (q220)**. The static clip is where Default spends most
over Fast at q180.

## H.264 Fast (2026-11-09, presets3 agent)

`presets/h264/fast.toml` = today's H.264 Default with `quant.trellis` 0 (the
pre-trellis speed point: the trellis costs about 16% of Jetson P-frame time
for -2% quality; trellis.md). Byte-identical to the Default with `--param
quant.trellis=0` (crowd09, bodycam_airport; QP 30/38). It is the CLI's
`--codec h264 --preset fast`, the browser Fast option (replacing
`candidates/h264-joint-fast`) and a J_real board row (`rows.py`, bar
openh264). `h264-balanced` stays an alias of the Default.
**Superseded 2026-11-10:** H.264 `fast` now carries the two extra speed
levers of [h264-fast.md](h264-fast.md) (first landed as H.264 `faster`); this
trellis-only set was dropped.

Jetson (core 3, crowd09 720p, 150 f, 3 rounds, median user+sys,
`jetson-timed.sh`): QP 30 Default 50.0 fps, Fast 59.4 fps (1.19x); QP 36
66.7 / 74.2 fps (1.11x). H.264 is therefore still far from the 1.5x
Default/Fast ratio; more H.264 Fast levers need a study (step 4 below).

## Slow presets (2026-11-15, slow-preset agent)

Goal (owner): every codec gets a slow preset at the top of the ladder: better
compression at about 1.5-2.5x Default's CPU (Jetson first, x86 second, about
2:1), still real time and low delay (P frames only, no lookahead). Each
`presets/<codec>/slow.toml` (`--preset slow`) is Default plus the work
Default limits for speed.

**Method.** The levers Default turned off or limited for speed (its
`DEFAULT_PARAMS` comments, the Fast-vs-Default diffs, the second-reference
handoffs) went into one bundle per codec, costed first (Jetson cycles,
`nceval.jetson` cost clips at fixed QP, 31 f; x86 callgrind instructions, 13 f
on crowd_mot17_09 / bodycam_bc1 / lowlight_city_night), checked on a 900-frame
single-key CBR run (chirla 300 kbps, crowd_mot20_02 600, pan_bdd 600; PSNR-Y
per third, same rate), then screened against the codec's Default on the pool
levels of the day's draw at k 0: CPU is the preset's budget, not a price
(PROCEDURES "Preset roles": Default is the quality point at k 0.1; the slow
point buys quality inside its CPU range). A lever that lost on the long run
was dropped before screening.

**Shared bundle** (`presets/slow.toml`, applied by `nc_encoder::presets`
before the codec's `presets/<codec>/slow.toml`; the eval reader
`nceval.encoders.nanocodec.read_preset` merges it the same way): the last
high-quality frame as a second reference on every frame with the full
decision (`refs.second` 1, `refs.second_full` 1, `structure.unified` 0), the
one lever that pays at the slow exchange rate for every codec that can signal
it (`docs/analysis/lever-gradients-2026-11-15.md`). H.264 cannot take it
beside its Default's temporal layers. Each codec's file adds the levers that
pay for that codec.

**HEVC (`presets/hevc/slow.toml`, re-picked 2026-11-20, slow-presets).** The 2026-11-15
bundle (exact staged transforms, SAO rows, full P intra, split/NxN gates, five merge
candidates, trellis 4 + chroma; L3 J -5.59% then) measured fixed QP J -1.7% [-2.3, -0.5]
against today's Default at x2.04 once the Default had taken whole-CU pricing. All-on:
-5.7% at x3.84. Components alone (21 clips): winner walk -2.2% / +15%, SAO on every row and
picture with band offsets -1.8% / +34%, trellis 4 + chroma 0.25 -1.1% / +47%, whole-CU
pricing on inter error -0.6% / +37%, second reference -0.6% / +22%, P intra widened (35
modes, 8 costed, NxN and TU-split gates open) -0.4% / +20%, sub-sample walk -0.1% / +1%,
exact transforms 0.0% / +8%; worse: split spread + five merges + TU16 chroma +0.6%, 8x8
inter CUs +0.3%. Shipped: second reference, walk, SAO, trellis, P intra: fixed QP J
**-6.6% [-7.3, -5.7] at x2.53** (without the intra -5.8% at x2.34; without the trellis
-4.6% at x1.85; with whole-CU pricing on top of the walk/SAO/trellis set -6.3% at x2.91);
CBR L1 -7.42% [-8.81, -6.12], L2 (ladder) -6.87% [-7.50, -6.23], no guard; final-check
against the old Slow J -2.83% [-3.29, -2.35], the pulse guard +0.71 dB on its worst clip
(pool_meva_hospital_g301: key -0.9..+0.6 dB by rung with erratic P frames; balanced pulse
+0.01 dB), judged no block. Evidence:
`~/nanocodec-data/work/slow-presets/hevc/`; the 2026-11-15 study:
`~/nanocodec-data/work/slow-preset/hevc/`.
Then (2026-11-21, `rd-split-carry`) the RD partition search with 8x8 inter CUs (`planner.rd_split`
1, `planner.inter_min_log2` 3): fixed QP J -7.8 % [-8.5, -7.0] at +105 % P instructions; CBR k 0
L1 -8.56 %, L2 -8.01 %; final-check against the Slow with the final stage J -8.37 % [-9.26,
-7.56], pulse guard overridden (better P frames, keys unchanged but on six clip-rungs;
docs/handoff/hevc.md "RD partition search").

**AV1 (`presets/av1/slow.toml`, re-picked 2026-11-19/20, slow-presets).** The old
Slow (2026-11-15 bundle: L3 J -2.07% then) measured fixed QP J +0.2% [-0.4, +0.9] against
the Default at x1.71 x86 P instructions: its luma residual check on every vector cost
+0.9%. Method as for H.264 below: all-on (second reference, trellis 4 + key + chroma,
sub-sample gates off, square winner walk, final stage, intra widened, every transform
split, no pre-transform or biased skip, 8x8 inter blocks, loop restoration) +1.7% at
x4.21. Components alone on the Default (fixed QP J, 23 clips / callgrind P
instructions): winner walk (row/column) -1.5% / +16% (square -1.7% / +31%),
`av1.pre_tx_skip` 0 -1.5% / +8%, `quant.trellis_key` 1 -0.9% / 0%, intra widened -0.8% /
+5%, second reference -0.6% / +21%, biased skip off -0.4% / +1%, sub-sample gates -0.4% /
+12%, trellis states 4 -0.3% / +20%, `av1.inter_tx_split_energy` 0 -0.2% / +7%; worse:
`decision.final_stage` +2.4%, `quant.trellis_chroma` 1 +2.5% (VMAF +6.5%),
`planner.inter_min_log2` 3 +2.4% (`rect_rd` and depth removal: no effect),
`av1.residual_rd_max_mv` 64 +0.9%, `av1.restoration` 1 +0.3% at +142%. Shipped: second
reference, row walk, intra widened, pre-transform and biased skip off, key trellis,
trellis 4: fixed QP J **-5.5% [-6.8, -4.5] at x1.89**; CBR (draw 2026-11-19, k 0) L1
-7.85% [-9.83, -5.93], L2 -6.50% [-7.56, -5.50]. Inside the bundle the sub-sample gates
added nothing (+18 points), the square walk and every split trial -0.1 J each for +12..+29
points: left out. Final-check against the old Slow (36 clips, 600 f, ladder): J -3.97%
[-4.37, -3.58]; the periodic-key pulse guard read +0.62 dB on its worst clip
(pool_otw_homes_00015: key PSNR-Y -0.5..-0.9 dB at every rung, all frames +0.01..+0.19 dB;
balanced pulse -0.10 dB). A direct 600-frame run reproduces it (key 26.62 -> 25.72 dB at
300 kbps); the still-damping pin does not change it, key-frame trellis off recovers 0.3 dB of
the 0.9; the rest is not located. Evidence: `~/nanocodec-data/work/slow-presets/av1/`.

**VVC (`presets/vvc/slow.toml`, re-picked 2026-11-20, slow-presets).** The old Slow
(8x8 inter CUs, the ISP residual gate, pins of the exact-rank margin 1.1 and tx64 0)
measured fixed QP J -0.2% [-1.0, +0.9] at x1.40. Components alone (24 clips): P-frame
intra widened (no coarse shortlist, chroma directions, ISP runner-up, 8 directions costed,
DC gate 16) -1.4% / +27%, second reference -1.1% / +20%, whole-CU pricing -1.0% / +53%,
winner walk -0.8% / +7%, SAO + ALF on every row and picture -0.8% / +66% (SAO -0.7% / +30%,
ALF -0.4% / +39%), 8x8 inter CUs + `planner.rect_rd` -0.6% / +20%, exact transforms -0.3% /
+7%, sub-sample gates off -0.3% / +5%; MTS 0.0% at +79%; worse: `vvc.dep_quant` 1 +6.6%,
`vvc.mtt` 2 +4.6%. Affine is refused beside the second reference; `vvc.isp_inter` 1
panicked on 360p clips (fixed: the residual-drop check skips ISP strips thinner than four
samples) and then added nothing. The all-on bundle (without affine, MTT, DQ) cost x3.65.
Shipped: second reference, intra widened, walk, gates off, exact transforms, 8x8 CUs with
shape RD: fixed QP J **-4.2% [-5.0, -3.1] at x2.13** (without the 8x8 CUs -3.4% at x1.74;
with whole-CU pricing -4.9% at x3.00; with the SAO part -4.5% at x2.44); CBR L1 -2.49%
[-4.04, -1.02], L2 -3.62% [-4.43, -2.80], no guard; final-check against the old Slow J
-3.37% [-3.76, -2.97] BETTER, no guard. Evidence: `~/nanocodec-data/work/slow-presets/vvc/`.
Then (2026-11-21, `vvc-rd-split`) the RD partition search (`planner.rd_split` 1, quadtree, one
level either side of the plan): fixed QP J -9.1% [-9.7, -8.7] at +99% P instructions (Slow now
about x4.2 the Default); CBR k 0 L1 -9.50%, L2 -9.65%; final-check against the previous Slow J
-9.26% [-10.20, -8.35], 0/34 worse, pulse guard overridden (better P frames;
docs/handoff/vvc.md "RD-checked partition search").

**VP9 (`presets/vp9/slow.toml`, re-picked 2026-11-20, slow-presets).** The old Slow
measured fixed QP J -0.4% [-1.0, +0.4] at x1.25. All-on (second reference, trellis 4,
gates off, winner walk, intra searched everywhere, transform search everywhere, 1/8-sample
vectors) -0.9% at x2.72. Components alone: second reference -1.0% / +11%, intra RD over
ten modes with trellis and every depth -0.8% / 0%, inter-frame intra search
(`vp9.inter_intra_dc_only` 0) -0.5% / +14%, transform search everywhere -0.5% / +19%,
sub-sample and search gates off -0.3% / +1%, trellis 4 -0.3% / +55%; worse: final stage
+5.6%, `vp9.high_precision_qindex` 256 +1.6%. The winner walk, whole-CU pricing, the
planner's shape RD and the second reference's margins leave VP9 streams unchanged (not
wired for VP9). The inter-frame intra search is left out: its chroma collapses on a dark
CBR clip (external_cevo_indoor_night_720p: J +14%, PSNR-YUV -4.4 dB at 89 kbps), which took
the first bundle's L2 to -1.55% [-3.17, +0.74] with a lowlight guard. Shipped: second
reference, gates off, intra RD, transform search, trellis 2: fixed QP J **-2.0% [-2.4,
-1.5] at x1.56** (without trellis 2: -1.7% at x1.30); CBR L1 -2.89% [-4.05, -1.82], L2
(ladder) -1.71% [-2.19, -1.29], no guard; final-check against the old Slow (36 clips, 600 f,
ladder) J -0.39% [-0.51, -0.27] BETTER, no guard. The knee sits below the 3-4 J aim: VP9
lacks the walk that carries AV1 and H.264. Evidence: `~/nanocodec-data/work/slow-presets/vp9/`.

**VP9 Slow re-picked again (2026-11-20, vp9-slow-walk): the walk wired.** The walk and
exact ranking only run when the backend hands the engine its luma filter
(`CodecBackend::luma_filter`); VP9 returned the default `None`, so it always took the
bilinear ranking and `decision.winner_walk_*` was inert. VP9's 8-tap kernels are now
shared filters (`nc_dsp::Filter::Vp9`/`Vp9Smooth`/`Vp9Sharp`, the existing `vp9_mc`
kernels behind the shared `ConvolveFn` contract, every ISA tier) and `vp9.exact_ranking`
1 returns the frame's filter (regular where blocks switch); compound ranking keeps AV1's
kernels (`Filter::has_compound`). Fixed QP against the Default (23 clips, draw
fixedqp-2026-11-20) / x86 callgrind P instructions: the previous Slow -2.6% / +61%;
+ exact ranking -3.4% / +84%; + walk 3 -4.8% / +110% (square walk 2: -4.8% / +131%;
walk gated at 0.25 λ: -4.1% / +95%). Knee: drop the transform search everywhere and
trellis 2 (each alone gave back ~0.2 J for 19-26 points): **-4.5% [-5.7, -3.5] at +58%**,
the old Slow's cost. CBR k 0 (draw 2026-11-20, single-point): L1 -2.68% [-3.89, -1.43],
L2 -3.62% [-4.36, -2.92]; final-check against the previous Slow (33 clips, 600 f, ladder)
J -1.44% [-1.95, -1.07] BETTER, no guard. Whole-CU pricing and the planner's shape RD
still need VP9 hooks (`begin_cu_trial`, `inter_leaf_cost`, as AV1 and AV2). Evidence:
`~/nanocodec-data/work/vp9-slow-walk/`.

**VP9 Default (same day):** exact ranking + winner walk 3 gated at 0.25 λ
(`DEFAULT_PARAMS`, the other VP9 rungs pin `vp9.exact_ranking` 0; Slow pins the gate 0).
Fixed QP J -2.1% [-3.0, -1.2] at +13.6% P instructions; whole encode (CBR 600, the three
chart timing clips, callgrind) +9.9%; pool k 0.1: L2 -0.78% [-1.23, -0.26], L3 -1.24%
[-1.69, -0.90] (with the CPU credit about -0.25); final-check -1.53% [-1.78, -1.24], its
periodic-key pulse guard (+0.57 dB) from better P frames with keys within -0.04..+0.13 dB
absolute (owner rule: not a block).

**AV1 Slow + RD partition search (2026-11-21, `rd-split-carry`).** `planner.rd_split` 1 (quadtree
±1): fixed QP J -4.5 % at about +103..214 % P instructions; CBR k 0 L1 -4.24 %, L2 -3.77 %;
final-check -3.24 % [-4.22, -2.33], pulse guard overridden (docs/handoff/av1.md "RD partition
search").

**AV2 (`presets/av2/slow.toml`, re-picked 2026-11-20, slow-presets).** The old Slow (TCQ,
exact coefficient walk, exact-rank margin 1.1 and rate pins) measured fixed QP J -2.1%
[-2.6, -1.6] at x1.82. All-on: -2.9% at x8.42. Components alone (24 clips): TCQ -2.7% /
+63%, winner walk -1.9% / +17%, MV bank + DRL 5 + skip mode -1.9% / +31%, CDEF search on
every row with 8 sets -1.1% / +46%, CCSO -0.8% / +539%, gates off -0.7% / +7%, second
reference -0.4% / +18%, exact coefficient walk -0.3% / +3%, switchable filters -0.2% / +2%
(+0.4% worse inside the bundle); worse: every transform type and split (with
`av2.skip_estimate` 0) +5.4%, intra widened +0.5%, 8x8 inter blocks +0.2%; whole-CU pricing
leaves AV2 streams unchanged. Shipped: second reference, TCQ, exact walk, winner walk, gates
off, MV bank/DRL/skip mode: fixed QP J **-7.0% [-8.2, -6.0] at x2.46** (without the second
reference -6.5% at x2.29, without the gates -6.7% at x2.36); CBR L1 -10.00% [-12.10,
-8.07], L2 (ladder) -7.48% [-8.16, -6.86], no guard; final-check against the old Slow J
-3.12% [-3.51, -2.77] BETTER, no guard. The CDEF search would pay alone but
takes the bundle past x2.5. Evidence: `~/nanocodec-data/work/slow-presets/av2/`.

**AV2 Slow widened (2026-11-20, tools-hurt).** The re-pick's "every transform split" (+5.4%)
and "widened intra" (+0.5%) losses were settings, not tools: `av2.tx_split`/`p_tx_split` 2
force the split (the Default already searches it) and `av2.intra_modes` 4 is narrower than the
Default's 3. Corrected, against that Slow (fixed QP J / P instructions): the split gate off
(`av2.inter_split_min_nonzero` 0) -0.4% [-0.6, -0.3] / +11%, P-frame intra widened (every
direction, 4 RD candidates, 13 chroma, RD split, ADST retry, intra gate 16) -0.7% [-1.0, -0.5]
/ +14%; both +24.8% (about x3.07 of the Default, accepted for Slow). CBR k 0 against the old
Slow: L1 -1.04% [-1.57, -0.41], L2 -1.06% [-1.32, -0.78]; final-check (33 clips, 600 f,
ladder) J -1.08% [-1.28, -0.75] BETTER, no guard. Inter transform types stay off (+0.2%).
Evidence: `~/nanocodec-data/work/tools-hurt/av2vp9/`.

**H.264 (`presets/h264/slow.toml`, re-picked 2026-11-19, h264-spacing).** The old
Slow (RD vector refinement, RD transform size, residual RD) measured only fixed-QP J
-0.2% [-1.0, +0.7] against the Default once the Default took the winner walk and the
final stage. Method: everything heavy on at once, then trimmed by component. All-on
(`rd_refine` 2 with three square steps, widened intra, trellis states 4, intra trellis,
split search on every macroblock, ungated sub-pel, winner walk 3 square, final stage
margin 0.1 with chroma): fixed QP J -5.6% [-6.9, -4.3] (47 clips), CBR L1 -5.58%, L2
-4.22% (k 0) at x86 x5.7. Components alone on the Default (fixed QP, 22 clips, J /
callgrind P instructions): final stage widened -1.6% / +15%, intra search widened -1.3% /
+44%, winner walk widened -1.0% / +14%, `rd_refine` 1 -0.5% / +41%, RD transform size +
residual RD -0.3% / +16%, trellis states 4 0.0% / +15%, intra trellis + ungated sub-pel
0.0% / +9%, split search everywhere **+1.3% (worse)** / +60%. Shipped: the first four
without `rd_refine`: fixed QP J -4.4% [-4.7, -3.7] at x1.87 (with `rd_refine` 1: -4.5% at
x2.26; all-on minus split: -5.6% at x4.76), CBR L1 -3.89%, L2 -3.62% (k 0); final-check
against the old Slow (36 clips, 600 f) J -1.52% [-1.93, -1.10] BETTER, no guard. No second
reference: asking for it codes H.264 flat (all-on with it -5.1% against -5.6%). Evidence:
`~/nanocodec-data/work/h264-spacing/`; earlier study: `~/nanocodec-data/work/slow-preset/h264/`.

Tried and left out: `planner.inter_min_log2` 3 (8x8 inter CUs, +10% x86) is
the known pan loss (docs/handoff/hevc.md); it was not screened again.
Evidence: `~/nanocodec-data/work/slow-preset/hevc/` (screen JSON and log,
Jetson and single-key logs); the probe scripts (`cg.py` callgrind, `jcost.py`
Jetson, `longkey.py` single key) are in `work/slow-preset/`.

## Ladder spacing: the Default's cheap levers in every faster rung (ladder-spacing, 2026-11-19/20 night)

Method of docs/handoff/h264-fast.md "The Default's cheap levers", applied to HEVC, VVC,
AV2, VP9 and AV1 (H.264 was done the same day; Slow was another agent's). Per rung: every
parameter where the rung differs from the Default (`pdiff.py`), screened alone on pool L1
(single point, k 0.6), CPU from callgrind as the mean per frame with a key every 10 s
(P and key costs from `tune.instruction_cost`: key-only levers such as VVC ISP or AV1 key
intra modes cost +15..+60% of a key, which the P-only `fixedqp cost` hides), winners
bundled, then L2 → L3 and `levels final-check` (600 f, keys every 10 s) on a copy of the
landed binary beside the edited `presets/`, static_recovery for rate / structure levers.
Work dir `~/nanocodec-data/work/ladder-spacing/` (`l1.sh`, `keycost.py`, `cbrcost.py`,
`adopt.sh`, `fc.sh`, `mkarm.sh`, `summ.py`, `pulse_abs.py`, `levers-*.txt`, every JSON).

| rung | landed | levers | x86 instr. | L3 J (k 0.6) | final-check quality |
|---|---|---|---:|---:|---:|
| HEVC Faster | da018cbbf | rate set, structure, TU 32, zero bound 2 | +5.1% | -5.54% | -9.14%, 0/36 worse |
| HEVC Fast | 7733aa99a | rate set, structure, light planner / rank | +0.1% | -6.39% | -3.30% |
| VVC Fast | 4aa735418 | tx64, rounding 95, chroma -1, TMVP, zero bound 2, rate set, structure | -1.5% | -10.26% | -10.31%, 0/36 worse |
| VP9 Fast | d1ca656f0 | non-base intra by the mode estimate, DC only | -2.1% | -2.20% | -0.51%, no guard |
| VP9 Faster | 3d4464429 | intra gate 6.857, rate set, mode estimate, chroma | +1.4% | -3.67% | -7.63%, every clip better |
| VP9 Veryfast | f2c467632 | intra gate 6.857, chroma, planner lambda | +1.0% | -5.94% | -8.95%, no guard |
| AV2 Fast | 631f709a7 | light planner / no depth removal, non-base parity hiding | +0.75% | -0.26% | -1.19% |
| AV1 Fast | 6fd533500 | rate set | 0.0% | -1.91% | -1.87% |
| AV1 Faster | 1837dfc4f | rate set | 0.0% | -1.23% | -1.34% |
| AV2 Faster | (this commit) | rate set | 0.0% | -2.87% | -1.19% |

Fixed QP (`nceval.fixedqp ab`, pool quick draw 2026-11-20, new file against old, J):
HEVC Faster -5.5 [-6.9, -4.4], HEVC Fast -1.7 [-2.7, -1.0], VVC Fast -5.8 [-7.2, -4.5],
VP9 Faster -3.7 [-4.9, -2.8], VP9 Veryfast -6.7 [-9.0, -5.6], VP9 Fast -0.7 [-1.1, -0.5],
AV2 Fast -1.3 [-1.5, -0.5]; the AV1 / AV2 rate-set-only changes do not touch fixed QP.

Not landed (lever ledger rows of 2026-11-20): AV2 Faster's speed levers (with the rate set: with pre-analysis SADs / window exit the final-check lowlight class lost +4.1%,
without them quality +0.03% for -2.3%); AV2 Fast's Default chroma rounding / finer chroma
(final-check -3.39% but worst-1% luma frames +3.3%, 26/33 clips); AV1 Veryfast's rate set
(final-check -0.40%, drone guard); AV1 Faster's cheapest speed levers (-3.4% CPU,
final-check quality +0.93%, long pulse guard); VVC Fast speed levers (seed 0.3, quarter after half,
two cheap vectors: -4.8% CPU, L3 texture guard); HEVC Faster's L1-neutral speed levers
(SAO interval 8, non-base window 1, pre-analysis SADs / rows, half-sample only: -4.1% CPU,
final-check quality +2.5% with lowlight / pan / crowd guards). L1 single-point screens
flatter speed levers: three speed bundles neutral or better at L1 lost +0.7..+2.5% quality
(classes up to +4.8%) in the 600-frame final-check, so a speed bundle is judged there.

**New rungs (task 2): none proposed.** Below the new HEVC Faster the parameter speed levers
trade about 1:1 (SAO off quality +4.4% for -5.8% CPU, inter deblocking off +4.7% / -4.3%,
TU 16 +3.8% / -2.7%, layers +0.9% with pan / texture guards / -3.6%); a Veryfast at -15%
CPU would cost about the 9% Faster just gained. VVC's speed levers below the new Fast sum
to about -15% (layers -5.9%, seed 0.3 -3.2%, zero bound 3 -2.2%, ...) and the best bundle
tripped a guard at -4.8%: no rung with a clear Pareto gap. AV2 and VP9 Veryfast have the
same problem (AV2: CDEF off +14.6% for -10%; VP9 Veryfast: best pair -2.5%): their rung
gaps need code-level speed, not parameters.

**Periodic-key pulse.** Every rung that took the Default's rate set trips the
periodic-key pulse guard on one clip, external_uvg_volleyball_720p (static, 60 fps,
2 s keys in a 150-frame window): the key still boost codes the keys +2..+2.8 dB finer, the
P frames before them -1.5..-2.3 dB coarser, and overshoots the first 2.5 s by 3-9%
(HEVC Default 552 kbit/s at a 505 target, 510 with `rate.key_still_boost` 0; over 600
frames it stays within target). Every Default does the same; the rungs were adopted on
judgement as H.264's were. A rate-control item: the boost's first-seconds overshoot on
short key periods.

Spacing estimate (the 0.4.0 CBR chart's J vs x264 and x86 fps, moved by each landing's
final-check quality, composed multiplicatively, and fps divided by the instruction change;
estimates, not chart measurements):

| codec | Default | Fast | Faster | Veryfast |
|---|---|---|---|---|
| HEVC | -43.1 (201) | -37.0 (305) → ~-39.1 (305) | -27.4 (418) → ~-34.0 (398) | - |
| VVC | -47.0 (118) | -37.8 (221) → ~-44.2 (224) | - | - |
| AV2 | -45.1 (164) | -40.0 (223) → ~-40.7 (221) | -39.2 (255) → ~-39.9 (255) | - |
| VP9 | -39.9 (172) | -35.1 (227) → ~-35.4 (232) | -28.2 (354) → ~-33.7 (349) | -24.0 (391) → ~-30.8 (387) |
| AV1 | -41.4 (171) | -37.2 (280) → ~-38.4 (280) | -34.5 (313) → ~-35.4 (313) | -29.2 (425) |

## New rungs: HEVC Veryfast and VVC Faster (new-rungs, 2026-11-21)

Owner question: can a VVC Faster (target ~280-330 fps x86) and an HEVC Veryfast (~430-500)
land on or below our overall front (0.5.0 CBR chart, J vs x264 medium --tune psnr)?
**Neither was added.** Build 87fe15c9; data `~/nanocodec-data/work/new-rungs/` (`levers-*.txt`,
`cost-*.txt` x86 callgrind P/key/10 s-mean, `j*.txt` Jetson cycles 90 f CBR 600 on
crowd/bodycam/static/pan/lowlight, `l1-*.log` pool L1 of 2026-11-21, `fc-hevc-V2.log`,
`front.png`, `prof/` per-function P-frame profiles).

Where the time goes (x86 callgrind, P frame, crowd 720p CBR 600): VVC Fast 76.5 M against
HEVC Fast 57.9 M; the gap is block coding (23.0 vs 16.4 M; `quantize_rect` 11.8 M) and the
loop filters (11.8 vs 5.1 M; luma deblocking runs 4.1 vs 1.3 M, chroma deblocking ~3 M).

Structural and parameter levers (x86 10 s-mean / L1 quality, single point):

| lever | VVC (vs Fast) | HEVC (vs Faster) |
|---|---|---|
| min inter CU 32 (`planner.inter_min_log2` 5) | -12.2% / +9.6% | -3.6% / +3.0% |
| half-sample only | -4.0% / +4.7% | -0.8% / (+0.1% 2026-11-20) |
| no full-pel probe | -2.7% / +1.8% | 0 |
| planner lambda 6 | -2.6% / +0.8% | -0.9% / +1.6% |
| cheap keys (1 RD direction, no angular, key CU >= 16) | -2.3% / +1.2% | - |
| transform skip by residual energy (`vvc.zero_residual_texture` 2) | -1.6% / +0.6% | - |
| partial forward on 16x16 (`hevc.partial_forward` 2) | - | -4.1% / +3.3% (Jetson +0.9%) |
| early merge 0.1 / merge list 1 | - | -2.9% / +8.2%; -0.75% / +5.6% |
| static zero vector, HME pyramid decimation, merge 1 (VVC), TMVP off | ~0 | ~0 |
| HME from seed | +67% / +24% CPU (refines from poor seeds) | |

Bundles (x86 / Jetson cycles / quality) and chart estimates (J moved by the quality delta,
fps divided by the CPU change):

| candidate | x86 | Jetson | quality | x86 fps, J | Jetson fps, J | dominated by |
|---|---:|---:|---:|---|---|---|
| VVC VN (cheap search set) | -10.3% | -11.0% | +3.1% L1 | 229, -40.9 | 60, -40.9 | x86 AV2 Fast (231, -41.6) |
| VVC VA (+ cheap keys, 3 layers) | -17.8% | -19.9% | +8.1% L1 | 249, -38.1 | 66, -38.1 | AV2 Faster, HEVC Fast |
| VVC VC (+ min CU 32) | -29.5% | -27.3% | +21.0% L1 | 291, -30.7 | 73, -30.7 | HEVC Fast (293, -39.4) |
| HEVC V2 (layers, DC P intra, search cuts, min CU 32, zero bound 3, SAO off) | -20.7% | -18.0% | +21.4% final-check | 459, -18.2 | 110, -18.2 | (x86: none; Jetson: H.264 Fast 119.5, -16.1 nearly) |

- **VVC Faster:** no bundle reaches the front in 280-330 fps; levers trade 0.5-1.2:1. To be a
  front point VA needs about 15% less time from exact code speed (to pass HEVC Fast's 293
  fps), VC would need +5.8% bits instead of +21%. The gap is code: VVC block coding and
  deblocking, not decisions. VN (-10% CPU, +3.1% quality, J -3.0% at k 0.6 on L1) is a VVC
  Fast re-point candidate rather than a rung (its subset seed 0.3 / quarter after half / two
  cheap vectors tripped an L3 texture guard on 2026-11-20).
- **HEVC Veryfast:** V2 at L1 (ladder) J +2.78% [+0.01, +5.59] at k 0.6 (dCPU -18.9, Jetson
  2:1), quality ~+14%; the final-check (34 clips, 600 f, keys every 10 s) lost +21.4%
  [+20.4, +25.0] (lowlight +47%, pan +39%, crowd +29%, static +9%) and failed the
  periodic-key pulse outright (+0.84 dB, worst clip +3.0 dB: the P frames decay, keys do
  not). It would sit only in the empty segment between AV1 Veryfast (431 fps, -30.1) and
  H.264 Faster (460, -8.0) on x86, and next to H.264 Fast on the Jetson. Below HEVC Faster
  every lever costs about 1:1 or worse over long windows (as 2026-11-20 found); an HEVC
  Veryfast worth shipping (Jetson >= 120 fps at J <= -25) needs about 25% less time at HEVC
  Faster's decisions for <= 11% bits: code speed in block coding (36% of a P frame),
  analysis/search (16%) and the loop filters (12%), not parameters.
- The multi-objective tuner was not run: every lever in the registry trades >= 0.65:1 at L1
  and worse at the final-check, so a search over them cannot produce the 1:3 trades needed.
- Ledger: `vvc-faster-rung-structural-parameter-bundles-below-vvc-fast`,
  `hevc-veryfast-rung-structural-parameter-bundles-below-hevc-faster`.

**Follow-up 1: VVC Fast cheap search set (landed).** VN against VVC Fast on the pool
(draw 2026-11-21, k 0.6, dCPU -10.8 with Jetson 2:1): L1 -3.35%, L2 -2.72% (pan / videocall
guards +6.0 / +6.7), final-check quality +4.20% with lowlight +8.0% and the periodic-key pulse
(worst clip +0.54 dB, P frames worse): rejected. Today's singles (quality / x86 instructions)
named the lowlight and pan cost: planner lambda 6 +0.76 / -2.6 (lowlight +1.3, pan +2.3),
window exit +0.57 / -0.5 (lowlight +1.4), non-base window +0.43 / -0.8, pre-analysis SADs
+0.27 / -0.3. VN3 keeps seed 0.3, quarter after half, two cheap vectors and the
residual-energy transform skip: x86 -6.7%, Jetson cycles -8.2%; L1 -2.74%, L2 -2.69%, L3
-2.89% [-3.47, -2.31] BETTER (n 108; videocall class +3.75%: single-point outliers on
slow-motion VC-1K dev clips at the lowest rungs, +14 / +17.7%; adopted on judgement);
final-check quality +1.43% [+1.21, +2.00], no guard, no pulse. preset_identity: only VVC
Fast's 9 streams change (297/306 identical); the preset file codes exactly the screened
parameters; static_recovery passes (13/13). Ledger `vvc-fast-cheap-search-set-vn` (rejected) and `-vn3` (adopted).

**Follow-up 2: where VVC Fast's extra time is (exact work, not changed).** Same clip and
build (ControlledBurn 720p, 31 f, CBR 600, x86 callgrind; Jetson pcsample crowd 90 f):

| area | VVC Fast | HEVC Fast | gap |
|---|---:|---:|---|
| deblocking, x86 (31 f) | 203 M | 72 M | 2.8x: luma runs 81.5 M vs 26.8 M (22.5k runs, ~3.6k instructions each); per-edge strength path 86 M vs ~41 M (`deblocking_edge` 50 M incl. `segment_motion`); chroma 30 M in 69k calls (~435 each) vs 3.8 M in 31k (~123) |
| 32-point forward, x86 P frames (crowd) | 12.5k calls, 114 M | 6.8k calls, 58 M | same cost per call (~9k); VVC transforms twice as many 32x32 blocks (64x64 leaves checked against four 32x32 by `planner.zero_out_gate`, plus `vvc_forward64`): decisions, not waste |
| CABAC bins written, x86 | ~66 instructions / bin | ~51 / bin | dual-rate probability update; more bins per frame |
| Jetson share of samples (crowd, 90 f) | 6628 samples | 4751 | staged32 456 vs 187; deblocking >= 396 vs >= 101; quantize_rect 224 vs code_residual 157; amvp_coding 95; encode_bin 97 |

Making VVC deblocking as cheap per frame as HEVC's would save about 4 M instructions per P
frame (~5.5%); the rest of the gap is spread over the coefficient path, AMVP bit
estimates (`amvp_coding` tries 3 AMVR precisions x 2 predictors) and grid lookups (`mv_at`,
`split_contexts`), none above ~1.5%. The ~15% a VVC Faster rung needs is not there as
plain extra work: it needs the deblocking restructured like HEVC's (strengths in one grid
pass, chroma edges batched as luma runs are; a kernel task) plus decision changes.
Tried: chroma edge pieces joined into eight-line kernel calls (exact, VVC preset_identity
27/27; branch `vvc-chroma-queue`, a025cb9b): x86 deblocking -7% crowd / -2% pan, but Jetson
cycles -0.09..+0.55% (4 of 5 clips slower, instructions -0.15..-0.88%): not landed. So the
chroma kernel's per-call overhead is not where the Jetson time goes; the next step is the
luma run kernel (~3.6k x86 instructions per 4-line run against HEVC's) and the strength
derivation, with Jetson cycles as the measure.

Then (2026-11-21, e27dc64dd, exact): the strength step reads each edge's two 8x8 cells once;
when neither is affine, one comparison of their vectors and references decides both 4-line
segments (§8.8.3.5), instead of `segment_motion`'s four grid lookups. VVC preset_identity
27/27; x86 callgrind encode crowd -0.90%, pan -0.98% (VVC Fast, 31 f), decode -2.85%;
Jetson cycles VVC Fast -0.37 / -0.92 / -0.61 / -0.62 / -0.64% (crowd / bodycam / static /
pan / lowlight, 5 rounds), decode -1.59%. The luma run kernel is already HEVC's: the short
filters go through the shared `deblock/short_runs.rs` tiles (one kernel, codec clipping
limits as the parameter); what stays VVC-only is the long (up to 7-sample) filter for sides
of 32 or more (§8.8.3.6.7, `vvc_deblock/inplace.rs`), which HEVC has no counterpart of, and
which VVC Fast's 64x64 CUs use on most edges: that is where the 3x luma cost is.
The 64-vs-four-32x32 zero-out trial (twice HEVC's 32-point forwards): raising
`planner.zero_out_gate` to 0.4 / 0.7 saves 1.8 / 3.1% x86 for L1 quality +0.6 / +0.9%, all of
it static (+3.6 / +6.0%), the case the trial exists for; rejected, and no exact gate found
(the trial already stops once the split's running cost passes the leaf's).

## The ladder (preset-ladder, 2026-11-21)

Owner direction (2026-11-21): the names do not matter as long as a codec's presets are
reasonably spread along its speed/quality front, ideally about equally spaced in
log(speed). A point joins a codec's ladder when it is on the front and improves the
spacing, not by beating one named preset at an exchange rate. Work dir
`~/nanocodec-data/work/preset-ladder/`.

**Rename (5d7a54a8e and its follow-up):** the rung called `slow` up to 0.5.0 is `slower`
from 0.6 in every codec (same parameters, same streams: `preset_identity --renamed
slow=slower`). `slow` is the new rung between `medium` and `slower` (the RD partition
search with its context gate, where it is on the front). The rename covers all six codecs
so that a name is one tier everywhere and the shared engine bundle
(`presets/slower.toml`) stays on one rung. Every codec has the middle rung
since the same day (below), so `--preset slow` is never refused. Frozen builds: `encoders.nanocodec`
codes a pre-rename build's `slow.toml` as `slower` (PRE_SLOWER). Published results: the
0.5.0 data keep their `@slow` / "Slow" labels (they name what the 0.5.0 binary calls
it); `docs/results/not-measured.json` marks every view's `@slower` family as measured
in 0.5.0 under `slow`, until the next release re-measures every rung. Every rename is in
`encoders.nanocodec.RUNG_RENAMES` (a frozen build's rung that took its name later is
reported absent, not mapped to the older file); `preset_identity --renamed OLD=NEW`
and `--added STEM` check a rename and a new rung.

**Method.** Speed: whole-encode fps from `tools/dev/aws_cpu_ab.py` (user CPU time, 720p
CBR 600, the four quick clips x 150 f, 5 rounds; graviton3, graviton4, zen5), "comb" =
sqrt(ARM x zen5), ARM the geometric mean of the two Gravitons; runs on different days
are scaled by their own base rung. Quality: J against the codec's medium in the final
check's protocol (34 clips, 600 f, keys every 10 s, the 2026-11-21 draw), one screen per
point (`work/preset-ladder/mkfront.py`, `front/`). **Front test:** an interior rung is
off the front when its J is worse than the log-fps chord of its two neighbours by more
than 1.0 J (about the final check's 90 % half-width). Tables: `work/preset-ladder/
table1.md` (front), `mid.py` (mid-gap candidates).

The front on 16a104a1b (before the new rungs; "slow" = medium + gate, J vs medium;
spacing = time ratio to the next slower rung):

| codec | veryfast | faster | fast | medium | slow (gate) | slower |
|---|---|---|---|---|---|---|
| H.264 | 454, +34.8 (1.10) | 412, +28.8 (1.30) | 317, +13.4 (1.88) | 168, 0 (1.74) | – | 96.5, -3.75 |
| HEVC | – | 272, +24.3 (1.32) | 205, +10.6 (1.56) | 131, 0 (1.34) | 97.8, -3.64 (3.30) | 29.6, -13.9 |
| VVC | – | – | 164.5, +16.3 (2.07) | 79.5, 0 (1.35) | 58.9, -3.71 (2.33) | 25.3, -13.1 |
| AV1 | 311, +36.5 (1.35) | 230, +15.8 (1.21) | 189, +7.9 (1.38) | 137, 0 (1.39) | 98.7, -2.92 (2.16) | 45.6, -8.9 |
| VP9 | 310.5, +36.5 (1.13) | 275, +28.6 (1.68) | 163, +15.0 (1.58), off front +1.7 | 104, 0 (1.38) | 75.2, -4.54 (2.08) | 36.2, -10.4 |
| AV2 | – | 186, +18.9 (1.13) | 165, +9.2 (1.56) | 105.5, 0 (1.32) | 80.0, -4.39 (4.26) | 18.8, -13.3 |

The gated `slow` is 0.3-2.3 J better than the medium-slower chord on every codec. The
medium -> slower time ratios here are larger than on the 0.5.0 Jetson chart because the
slower presets were re-picked on 2026-11-20/21. Rejected as rungs (ledger
`preset-ladder-rejected-faster-end-points-as-rungs`): VVC VN/VA/VC above fast (1.03x
/ 1.16x / 1.36x faster for +3.0 / +7.6 / +29.5 J), HEVC V2 above faster (1.27x for +26.5
J), AV2 MV bank + DRL 3 on fast/faster (dominated by +0.65 / +5.0 J). The selector
(scale 0.5) is better than its rung by 0.6-4.4 J on AV1, AV2 and VP9, neutral on HEVC
fast/faster and VVC fast/medium, inert on H.264 (planner-selector lands it).

**Landed:** `slow` = medium + the gated RD partition search on HEVC, VVC (deeper splits
ungated), AV1, VP9, AV2 (ff40ad7bf; AV1/VP9 on the common-draw final check, no train
round; landing conformance with the gate forced on at every AV1/VP9 preset 242/242,
230/230); H.264 `slow` = medium + slower's final stage and winner walk (151ac8ab8:
1.31x medium's time, J -2.57, 0.73 above the chord).

**Mid-gap structured candidates (slow -> slower)** on medium: the full RD search, gate +
the shared second reference, full search + second reference. All lie within -0.4..+1.4 J
of the slow-slower chord (the stretch is close to a straight line with these
components): AV1 full + 2nd ref 69.5 fps, -5.04 (+0.59); VP9 full + 2nd ref 51.4, -7.04
(+0.54); AV2 full + 2nd ref 58.9, -6.30 (-0.03); HEVC full 83.7, -5.03 (-0.05); VVC full
52.8, -4.44 (+0.49). The second rename (a mid becomes `slower`, today's slower
`veryslow`) lands once, when every codec's mid is picked (studies S1-S3, below).

**VVC fast -> faster:** the old VVC fast is `faster`; the new fast = faster + ALF +
trellis: 1.30x faster's time, medium 1.59x its; final check +9.35 vs medium (1.0 above
the chord), L3 (108 clips) +10.14 [+8.97, +11.55] against faster's +17.84 (1.2 above the
chord).

**AV1 / VP9 slow re-pointed (a9c5cb5b8):** gate + bg-ref's held second reference
(`structure.unified` 0, `refs.second` 2, `refs.second_hold` 5, `_rearm` 1, `_moving` 1).
On 151ac8ab8: AV1 1.36x medium's time / -2.36 -> 1.48x / -4.45, VP9 1.33x / -3.99 ->
1.40x / -4.70 (final check vs medium, no guard; 1.3 / 1.4 J above the chord); short
windows (L3 108 clips, 150 f, against gate-only slow) AV1 -1.96 [-2.63, -1.27], VP9
-0.47 [-1.17, +0.23]; conformance with the hold forced on at every AV1/VP9 preset
472/472. Medium + hold alone (1.10x / -1.41 AV1, 1.06x / -1.02 VP9) is too near medium
for a rung. bg-ref: hold is neutral on HEVC/AV2 slower, worse on H.264 (keep off).

**Fast end re-pointed (this landing):** H.264: veryfast stays (the fastest point of the
cross-codec front), `faster` := the old fast's settings (streams identical under the
new name), the old faster settings (412 fps, 1.10x from veryfast) retired, `fast` := study
pl-s8k-h264-fast trial 5 (faster + trellis, cheap-vector refinement, full-pel probe, all
Intra_4x4 modes, both 8x8 intra sizes, no non-base HME from the seed): 250.9 fps, 1.26x
faster's time, J +8.82 vs medium (faster +13.44), 0.32 from the chord. AV2 `fast` :=
pl-s10k-av2-fast trial 56: 131.1 fps (1.25x the old fast's time; faster 1.42x faster,
medium 1.24x slower), J +4.11 vs medium (old fast +9.46), 0.52 above the chord. VVC: the
S6 study's best near the target (120.9 fps, J +10.40, +0.93 vs chord) is worse than the
landed structured fast (126 fps, +9.35, -1.01), which stays.

**Names are per-codec positions (coordinator, 2026-11-21).** A name marks a position
on that codec's ladder, always ordered veryfast < faster < fast < medium < slow <
slower < veryslow; a codec may lack the outer names (the owner: names don't matter and
can change later). The shared engine bundle (`presets/slowest.toml`) lies under each
codec's slowest rung. Ladders now:

| codec | rungs, fastest first |
|---|---|
| H.264 | veryfast, faster (old fast), fast (new), medium, slow, slower |
| HEVC | faster, fast, medium, slow, slower (new), veryslow (old slower) |
| VVC | faster (old fast), fast (new), medium, slow, slower (new), veryslow (old slower) |
| AV1 | veryfast, faster, fast, medium, slow (gate + hold), slower |
| VP9 | veryfast, faster, fast, medium, slow (gate + hold), slower |
| AV2 | faster, fast (re-pointed), medium, slow, slower |

**Mid rungs between slow and the old slower.** Final check (600 f) against the slow-
slower chord, then L3 (108 clips, 150 f, k 0, every point against medium on its own
binary) against the same chord:

| codec | candidate | fps | final check J / vs chord | L3 J / vs chord | |
|---|---|---|---|---|---|
| HEVC | pl-s2-hevc-slow #39 | 57.3 (1.71x slow's time, veryslow 1.94x) | -7.52 / +0.41 | -6.79 / +0.71 | landed as slower |
| AV2 | pl-s1k-av2-slow #12 | 35.6 (2.25x / 1.89x) | -8.32 / +0.86 | -6.64 / +1.95 | not landed (short window) |
| AV1 | medium + full RD search + held 2nd ref | 2.00x medium's time (slow 1.48x) | -5.63 / +0.72 | -5.23 / +1.12 | not landed (short window, the hold's weak spot) |

| VVC | pl-s3k-vvc-slow #78 | 42.3 (1.39x slow's time, veryslow 1.67x) | -10.41 / -2.55 | -9.05 / -2.15 | landed as slower |

L3 of the neighbours: VVC slow -4.37, veryslow -10.82; HEVC slow -3.23, veryslow -12.77; AV2 slow -4.26, slower -11.98;
AV1 slow -4.18, slower -9.27. Not yet: VP9 (full + second
ref + hold +1.5 against the hold slow). AV2 candidate for another try: S1k trial 21
(26.4 fps, final check -11.65, -0.76).

**VP9 faster re-pointed:** study pl-s11t-vp9-faster (seeded from faster, fast and
veryfast) trial 59: 224.9 fps, 1.22x the old faster's time (veryfast 1.38x faster than
it, fast 1.38x slower), J +20.48 vs medium (old faster +28.56), 2.23 better than the
medium-faster chord. VP9 fast (163.4 fps, +15.03) stays about 3 J above the new
medium-faster chord: no point of S9 (fast, seeded from medium and faster) reached it.

**The ladder at the end of 2026-11-21** (combined fps as measured, each rung on the
build it was measured on; time ratio to the next faster rung in brackets):

| codec | veryfast | faster | fast | medium | slow | slower | veryslow |
|---|---|---|---|---|---|---|---|
| H.264 | 454 | 317 (1.43) | 251 (1.26) | 168 (1.49) | 128 (1.31) | 96.5 (1.33) | - |
| HEVC | - | 272 | 205 (1.32) | 131 (1.56) | 97.8 (1.34) | 57.3 (1.71) | 29.6 (1.94) |
| VVC | - | 164.5 | 126 (1.31) | 79.5 (1.59) | 58.9 (1.35) | 42.3 (1.39) | 25.3 (1.67) |
| AV1 | 311 | 230 (1.35) | 189 (1.21) | 137 (1.38) | ~94 (1.48) | 45.6 (~2.05) | - |
| VP9 | 310.5 | 225 (1.38) | 163 (1.38) | 104 (1.57) | ~74 (1.40) | 36.2 (~2.05) | - |
| AV2 | - | 186 | 131 (1.42) | 105.5 (1.24) | 80 (1.32) | 18.8 (4.26) | - |

Open: AV2 slow -> slower (4.26x; S1k trials 12 and 21 pass the final check, #12 failed
L3's chord by 1.95), AV1 and VP9 slow -> slower (~2.05x; the full search + held second
reference failed L3's chord by 1.12 on AV1, the final check's by 1.5 on VP9), VP9 fast
(about 3 J above the new medium-faster chord), AV1 faster-fast (1.21x) and AV2
fast-medium (1.24x) slightly crowded, no HEVC/VVC/AV2 veryfast (no front point; needs
code speed, new-rungs 2026-11-21). The other agents' landings of the day move several
rungs' fps (selector on medium, filter usage, flat propagation, rd_trim): re-measure
the table before the next release.

Ladder candidates between medium and slow (pframe-transfer, 2026-11-22; held, not landed:
a point that costs a rung's CPU goes on the ladder, never into medium): the one-way P-frame RD
partition search, `planner.rd_split` 1, `rd_split_shallower` 0, `rd_split_margin` 1.2 on top of
medium (docs/handoff/rd-split-gate.md "Direction and margin on the Default"). nceval.train
against 2c78d00e3 (draw 2026-11-22, k 0.1); whole-encode cycles zen5 / graviton4 (CBR 600):

| codec | L3 J (n 108) | final check J (n 39) | cycles | train |
|---|---:|---:|---:|---|
| VP9 | -0.30 [-0.62, -0.03] | -2.04 [-2.41, -1.67] | +16.9 / +15.0 % | PASS (L3 drone class quality_low +3.92 > +3.00) |
| VVC | -0.50 [-0.72, -0.30] | -2.06 [-2.47, -1.68] | +15.4 / +12.8 % | PASS |
| HEVC | +0.27 [-0.01, +0.54] | -1.76 [-2.08, -1.44] | +15.9 / +14.5 % | AMBIGUOUS (ejected) |

Medium to slow is about 1.35x today, so a ~1.15x point sits close to medium: re-pointing slow
or inserting a rung is the owner's call. The preset change (VP9 / VVC DEFAULT_PARAMS with every
other rung pinned) is commit ec2cdb020 on branch `pframe-ladder-held` (pframe-transfer worktree;
not identity-checked, not landed).

**Study lessons.** (1) The stage-1 stop judges J + k dCPU: a study that buys quality
with CPU at its base rung's k (0.6 on a fast rung, 0.1 on slow) stops nearly every
trial toward the slower neighbour (S6 42/44, S1 40/46 stopped); the tool now takes k
from the chord between `--preset` and `--seed-preset` (c2a9af239). (2) The cloud
tools' stale-tree check runs between slices, so any landing ends a running study at
its next slice; resume with the same command and `NC_ALLOW_STALE_TOOLS=1`.

**Studies** (`nceval.tune search`, cloud, 150 trials, <= $5 each, binary ff40ad7b,
spaces `work/preset-ladder/spaces/`, each seeded from both neighbours with
`--seed-preset`): S1 AV2 slow <-> slower, S2 HEVC slow <-> slower, S3 VVC slow <->
slower, S6 VVC fast <-> medium, S8 H.264 fast <-> medium (the ~235 fps rung: veryfast
stays, faster := today's fast, today's faster retired, coordinator 2026-11-21), S9 VP9
fast (seeded from medium and faster), S10 AV2 fast <-> medium. A study's CPU objective
is callgrind on the box (a ranking only): a picked point gets aws_cpu_ab cycles and the
final check before it lands.

## Next steps

1. When each front has ~40+ trials: pick Fast at about 0.65x Default's CPU with
   the smallest BD loss (no class over ~+6%). The search-infra agent's fidelity
   data says 60f flatters lossy settings (high chroma_skip_sad_num and
   intra_gate_variance drift most): confirm each candidate at 150f (screen
   proxy-6, then TRAIN), then J_real real-use, then a long-GOP run.
2. Land Fast presets via land.sh (update the nc-cli AV1 Fast pin test), record
   the frontier data in docs, update STATUS. Confirm the ratio on the Jetson.
3. HEVC Default: seed 0 + SAO row 1 (+ the pan agent's refine/probe if it
   passes) is the candidate; judge it under J_real at k ~0.2.
4. H.264 Default/Fast is far below 1.5x (h264-fast.md, "Default/Fast ratio");
   widen it from the Default side (quality arms) and with a faster Fast.

Gotchas: `pgrep -f`/`pkill -f` with a pattern that appears in your own command
line kills your shell (exit 144); select PIDs by `ps -eo comm,args` with
`comm ~ python`. `nanocodec params` without `--codec` lists engine defaults,
not the codec's (fixed in tune by 40b21e1).
