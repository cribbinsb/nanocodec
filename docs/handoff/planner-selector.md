# Zero-trial split selector (`planner.split_selector`)

Owner priority 2026-11-21: the RD partition search (`rd_split.rs`) overturns about a quarter of
the planner's leaf-vs-split choices on the Slow presets; every other preset runs the planner
alone. Goal: a better zero-trial selector in the shared planner, with the RD search as the
offline label. Branch `planner-selector`; data and scripts in
`~/nanocodec-data/work/planner-selector/` (README.md there).

## What the planner used (before)

SVT-AV1 VLPD0 (`partition_plan.rs`): leaf cost = whole-sample MC residual variance at the
best of the search vector and zero (plus the mean up to `dc_bits` λ, capped at λ/8 per
sample) + λ·(partition + leaf bits); split = children + doubled split bits; keep the leaf
iff `bias · leaf ≤ 1000 · split`, bias 1100 − 150·q + a spread step, clamped 900..1200;
per-superblock size cap and depth removal from the motion-search SAD statistics; static
nodes never split. No source texture, transform, chroma or context term.

## Labels and how good the planner is

Diag build `planner-selector-diag` (rd-gate's dump + `NC_RDSPLIT_FULL`: every candidate
coded with no bound, so both costs are known; + residual/texture features). Default preset +
`planner.rd_split=1`, skip exit off, quad only, ±1 level; 56 pool clips (4 per stratum ×
family-hash half), 30 frames, 2 QPs; 4.03 M trialled nodes. Gain is counted recursively
(a split's cost includes its children at their best) as a share of the run's coded cost.

| codec | RD ±1 gain | planner agreement | always leaf | always split | co-located depth (planned / RD) | neighbour min / max (planned) |
|---|---|---|---|---|---|---|
| AV1 | 1.81 % | 0.75 | 0.65, -2.5× | 0.35, -1.6× | 0.71 -0.30× / 0.75 -0.20× | 0.65 -0.46× / 0.71 -0.85× |
| HEVC | 1.34 % | 0.72 | 0.61, -4.0× | 0.39, -1.0× | 0.68 -0.29× / 0.70 -0.61× | 0.63 -0.47× / 0.69 -0.97× |
| VVC | 1.12 % | 0.78 | 0.62, -5.4× | 0.38, -1.6× | 0.72 -0.65× / 0.73 -0.83× | 0.67 -0.89× / 0.71 -2.2× |

(agreement, then the share of the RD gain recovered: negative = worse than the planner.)
Nothing trivial beats the planner. Planned 32→16 splits are overturned to a leaf 35–42 %,
planned 64 splits 45–54 %, planned leaves to a split 9–16 %; the gain is larger at coarse
QP and on bodycam, smallest on static. It is not a global bias: a lower parent bias
(fewer splits) lost fixed QP J HEVC +7.1 / +13.0 %, AV1 +3.0 / +7.8 %, VVC +4.5 / +8.5 %
(`bias_base` 1000 / 925); a higher distortion cap (0.25 / 0.5 / 1) HEVC -0.4 / -0.1 / -0.1,
AV1 0 / +0.2 / +0.2, VVC +0.3 / +0.4 / +0.4.

## Feature ranking (fit half, gain-weighted AUC of "split is better")

Columns: planned leaf at 32 / 64, planned split at 32 / 64; strength = mean |AUC − 0.5|.

| feature | L32 | L64 | S32 | S64 | strength |
|---|---|---|---|---|---|
| residual variance / λ at the node vector | .86 | .77 | .73 | .72 | .27 |
| quadrants' variance at the node vector | .86 | .77 | .73 | .72 | .27 |
| quadrants at their own vectors | .85 | .76 | .69 | .64 | .24 |
| residual SATD | .83 | .68 | .72 | .64 | .22 |
| co-located RD depth (leaky) | .26 | .33 | .28 | .32 | .20 |
| source variance (pre-analysis energy) | .79 | .61 | .69 | .64 | .18 |
| planner margin | .23 | .27 | .57 | .64 | .18 |
| SAD to the previous frame | .75 | .72 | .61 | .62 | .17 |
| source gradient | .80 | .58 | .68 | .62 | .17 |
| left/above RD depth (leaky) | .27 | .36 | .34 | .38 | .16 |
| quadrant residual imbalance | .64 | .64 | .68 | .63 | .15 |
| SATD / vector gain of the quadrants | .34 | .47 | .32 | .31 | .14 |
| ME split / whole SAD | .44 | .40 | .38 | .36 | .10 |
| co-located planned depth | .41 | .37 | .42 | .39 | .10 |
| mean residual | .62 | .66 | .53 | .56 | .09 |
| left/above planned depth | .38 | .38 | .44–.46 | .45 | .08 |
| quadrant / sub-block variance gain | .60 | .43 | .60 | .53 | .07–.08 |
| quantizer, static share, MV spread, gradient direction | | | | | ≤ .08 |

Held-out ceilings (share of the RD gain recovered): gradient-boosted trees on content
features AV1 36.9 %, HEVC 17.0 %, VVC 12.4 %; adding planned neighbour / co-located depths
changes nothing (36.8 / 17.2 / 13.0); adding the RD-searched context (not deployable)
39.5 / 21.2 / 18.5. So context carries no deployable information here, and the selector is
content-only (no spatial or temporal feedback, no lock-in, wavefront-safe).

## The selector

`crates/nc-encoder/src/split_selector.rs`: keep the leaf iff `bias · e^(s·h) · leaf ≤ 1000 ·
split`, `h` linear in seven features the planner holds before it plans the children
(residual variance and mean energy per sample over λ at the node's search vector, the
quadrants' variance sum ratio and imbalance at that vector, the quadrants' search-vector
L1 distance, the motion search's split/whole SAD, 64x64), fitted by direct recursive-regret
minimisation (Powell) on the fit half, codecs weighted equally; `s` =
`planner.split_selector_scale`. Held out: AV1 26.7 %, HEVC 11.6 %, VVC -0.3 % of the RD gain.
It measures nothing extra: where the node's statistics came from its parent (no quadrant
split), the quadrant terms are left out (first version measured them: same fixed-QP J on
HEVC medium/fast, VP9 medium/fast, AV2 medium/fast, AV1 medium/faster, about 0.3-0.5 % fewer
ARM cycles without). Landed off in 246c50c2c (preset_identity 306/306).

Closed loop (DAgger, one iteration): a dump with the selector driving at s 0.5 left RD gain
AV1 1.38 %, HEVC 1.23 %, VVC 1.10 % (from 1.81 / 1.34 / 1.12); the refit correction
recovered ~5 % more offline and its encodes equalled the first fit at s 0.5, so the first
fit stays.

## Fixed QP (quick draw, n 23/24), s 0.5 against the same preset

| codec | medium | fast | faster | veryfast | slow (with rd_split) |
|---|---|---|---|---|---|
| AV1 | -0.9 [-1.1,-0.6] | -0.8 [-1.0,-0.5] | -1.5 [-1.8,-1.2] | -1.0 [-1.7,-0.5] | 0.0 [-0.1,+0.1] |
| AV2 | -1.3 [-1.7,-0.9] | -1.2 [-1.6,-0.9] | -1.7 [-2.0,-1.3] | - | -0.3 [-0.5,-0.2] |
| VP9 | -0.6 [-0.9,-0.1] | -0.8 [-1.1,-0.3] | -0.7 [-0.9,-0.3] | -0.3 [-0.6,+0.1] | +0.1 [-0.0,+0.3] |
| HEVC | -0.6 [-0.8,-0.3] | -0.3 [-0.6,0.0] | +0.2 [-0.1,+0.5] | - | -0.3 [-0.4,-0.1] |
| VVC | -0.3 [-0.6,-0.0] | +0.1 [-0.0,+0.2] | - | - | +0.1 [-0.1,+0.3] |

Scale (medium): AV1 0.25 / 0.5 / 0.75 / 1 / 1.5: -0.7 / -0.9 / -0.9 / -0.6 / -0.4; HEVC -0.5 /
-0.6 / -0.4 / -0.3 / +0.2; VVC -0.5 / -0.3 / -0.1 / 0.0 / +0.4.
H.264: not applicable (superblock = macroblock: no split decision).

## CPU (whole-encode cycles, `tools/dev/aws_cpu_ab.py`, zen5 / graviton3 / graviton4, s 0.5)

First version (with its own quadrant measurement), every rung that gained:

| rung | zen5 | graviton3 | graviton4 |
|---|---|---|---|
| AV1 medium | -1.35 % | +0.21 % | +0.11 % |
| AV1 fast | -2.05 % | -0.17 % | +0.05 % |
| AV1 faster | -0.13 % | +0.63 % | +1.07 % |
| AV1 veryfast | -0.45 % | -0.05 % | +0.30 % |
| AV2 medium / fast / faster / slow | +1.35 / +1.22 / +1.58 / +1.60 % | +1.32 / +1.71 / +1.00 / +1.76 % | +1.69 / +1.91 / +0.99 / +1.85 % |
| VP9 medium / fast / faster / veryfast | +2.04 / +2.66 / +2.45 / +2.78 % | +1.87 / +1.30 / +1.75 / +1.78 % | +2.12 / +1.58 / +1.61 / +1.82 % |
| HEVC medium / fast / slow | -0.08 / +1.46 / -1.78 % | +0.68 / +2.30 / -0.09 % | +0.85 / +2.68 / +0.12 % |
| VVC medium | -1.16 % | -0.15 % | +0.04 % |

Shipped version (no measurement of its own): AV1 medium -1.58 / -0.84 / -0.16 %, AV1 faster
-0.53 / +0.37 / +0.63 %, HEVC medium +0.09 / +0.48 / +0.42 %, HEVC fast +2.07 / +1.40 / +1.42 %,
VP9 medium +2.07 / +1.37 / +1.30 %, VP9 fast +2.44 / +1.24 / +1.57 %, AV2 medium +1.74 / +1.47 /
+1.45 %, AV2 fast +1.26 / +1.46 / +1.51 %. The remaining cost on AV2 / VP9 / HEVC fast is the
plans themselves (more coded leaves where the selector splits), not the selector's arithmetic.

## Pool results and what landed (s 0.5, draw 2026-11-21)

Stage 1 (`nceval.quick`, CBR L1 n 24 + long-window probe n 6, with the CPU credit at the
rung's k) and stage 3 (`nceval.train`, L3 n 108 and final-check 600 f n 34, against the
head named in the commit):

| rung | stage 1 L1 / probe | L3 | final-check | outcome |
|---|---|---|---|---|
| HEVC medium | -0.24 [-0.48,-0.01] / -0.76 | -0.30 [-0.51,-0.10] | -0.61 [-0.90,-0.43] | landed 09e3a2b18 |
| AV1 medium | -1.94 [-2.56,-1.35] / -0.69 | -1.30 [-1.58,-1.04] | -1.07 [-1.49,-0.71] | landed 1868599fd |
| AV1 faster | -2.34 [-3.03,-1.68] / -0.47 | -0.98 [-1.24,-0.72] | -1.40 [-1.74,-0.90] | landed 1868599fd |
| AV1 veryfast | -1.70 [-2.53,-0.92] / -1.01 | -0.93 [-1.23,-0.62] | -1.02 [-1.33,-0.60] | landed 1868599fd |
| VVC medium | -0.52 [-0.92,-0.12] / -0.48 | -0.20 [-0.38,-0.03] | -0.19 [-0.41,-0.00] | landed 1868599fd |
| AV1 fast | -2.25 [-2.67,-1.82] / -1.32 | -1.12 [-1.57,-0.68] | -0.80 [-1.07,-0.51] | landed 9743a30ee |
| AV2 medium | -1.16 [-1.62,-0.68] / -1.50 | -1.53 [-2.09,-0.99] | -1.40 [-1.62,-1.16] | landed 51aaaa305 |
| AV2 fast | -1.70 [-2.47,-0.99] / -1.16 | -1.14 [-1.44,-0.77] | -2.54 [-2.99,-2.16], pulse guard * | landed 51aaaa305 |
| AV2 faster | -2.40 [-3.18,-1.65] / -1.48 | -1.36 [-1.66,-1.02] | -2.98 [-3.52,-2.52], pulse guard * | landed 51aaaa305 |
| VP9 medium | -0.79 [-1.50,-0.18] / -0.84 | -0.55 [-0.78,-0.32] | -0.86 [-1.11,-0.69], pulse guard * | landed 51aaaa305 |
| VP9 fast | +0.06 [-0.89,+0.99] / -0.04 | | | not queued |
| VP9 faster | +0.81 [+0.06,+1.53] / -0.15 | | | not queued (CPU +1.6..2.5 %) |
| VP9 veryfast | +1.53 [+1.06,+2.02] WORSE | | | killed |
| HEVC fast | +0.17 [-0.55,+0.82] / +0.53 | | | not queued |
| HEVC slower (rd_split) | +0.12 [-0.25,+0.51] / +0.05 | | | not queued |
| AV2 slower (rd_split) | -0.15 [-0.45,+0.14] / -0.11 | | | dropped (neutral, +1.6..1.9 % CPU) |

\* The worst-clip periodic-key pulse guard (+0.60 / +0.74 / +0.58 dB > +0.50) is one clip,
`meva_bus_detail` (static): its 10 s keys code to the same PSNR-Y within 0.01 dB in both arms
at every rung while its P frames gain +0.06..+1.0 dB (J -3.4..-7.7 %); adopted on judgement
(coordinator agreed; better P frames, keys unchanged).

Under the RD search (the Slower rungs) the starting plan barely matters: fixed QP AV1 0.0,
VVC +0.1, VP9 +0.1, HEVC -0.3, AV2 -0.3, and the pool screens are neutral. H.264 has no
split decision (superblock = macroblock). The VVC Fast fixed-QP +0.1 and HEVC Faster +0.2
kept them off.

## Notes for whoever continues

- The remaining cost on AV2 / VP9 / HEVC Fast is from the plans (more coded leaves); a
  rung-specific scale (smaller s there) or the selector only at 64x64 might keep the gain
  for less CPU: not tried.
- Gradient-boosted ceilings (37 / 17 / 12 % for AV1 / HEVC / VVC) say a richer model could
  roughly add half again on AV1 and HEVC; the shipped linear shift is the cheap end.
- A shape-aware version (VVC BT/TT, AV1 rectangular) needs labels with `rd_split_shapes` on.
- Context depths were measured and add nothing deployable; the selector is content-only,
  so it has no feedback loop and no drift (DAgger iteration above).
- Scripts: `~/nanocodec-data/work/planner-selector/py/` (load, feats, score, fit*.py, box.sh,
  run_dump.py); fits run on the build box (`box.sh`).

## Intra (key frames), 2026-11-21

docs/analysis/intra-selection-2026-11-21.md. On exhaustive key RD labels (AV1 / HEVC / VP9
medium, 918 one-frame runs) the key plan agrees with the coded cost on 73-84 % of nodes;
HEVC and VP9 over-split (half their planned 16→8 splits lose), AV1 under-splits. A
zero-trial selector in this file's form recovers only 3-13 % of the gain held out (trees
16-29 %), and a constant `intra_bias` shift loses everywhere, so there is no intra selector.
What works is the margin gate: `planner.key_rd_margin` (default off) lets the key RD
search try the alternative only where the key plan nearly tied; at 1.10 it keeps 59-80 % of
the search's gain for about half its extra key time. Labels: branch `intra-selector-diag`
(`NC_KEYRD_DUMP`, never land); scripts `~/nanocodec-data/scratch/intra-selector/py/`.

## Screen content: the motion-gated 8x8 floor (2026-11-22, default off)

`planner.inter_floor_motion_gate` = 1 with `planner.inter_floor_sad_ratio` = 0.1 lets a 16x16
at the inter floor split to 8x8 only where its quadrants' motion-search vectors differ by at
least one whole sample AND their own SADs sum to at most a tenth of the block's (the 16x16
field's `split_sad` against `whole_sad`). It serves screen text whose line pitch is not a
multiple of 16: each line snaps by 0 or 1 px on its own frame, so one 16x16 holds lines that
moved differently, which H.264 follows with its 8x8 partitions and the other codecs could
not. On the demo's scrolling-text scene (854x480, QP 34, 59 P frames) it removes 74-80 % of
the P-frame bytes at +3.5 to +5 dB luma in HEVC, VVC, AV1, VP9 and AV2 (HEVC 309 -> 82 KB);
on the camera pool it is neutral (nceval.train 2026-11-22, L3 within +-0.25 %, every medium
rung ejected, HEVC Slow/Slower and AV2 Slower passed within noise) at +0.05..+0.72 % cycles
(graviton4, zen5). So no camera preset enables it; a screen-content mode should. The ratio
matters: the vector test alone opens on camera noise and texture (L1 J +0.25..+1.06 %, cycles
+3..+15 %). Ledger: `motion-gated-inter-floor`.
