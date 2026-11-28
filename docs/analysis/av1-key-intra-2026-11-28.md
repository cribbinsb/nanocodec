# AV1 key frames against SVT-AV1: the gap, tool by tool (2026-11-28)

**Question (coordinator, owner mandate).** The periodic-key study of 2026-11-27
(`periodic-key-cap-study-2026-11-27.md` section 7) found SVT-AV1 preset 8 keys 4.7-12.2 %
smaller than our AV1 medium key at equal PSNR-YUV, and our slowest settings closing only
1.8-3.4 %. Where does SVT win, and what closes it?

**Answer.**

- **Against the benchmark's SVT-AV1 (v4.3.0, `SvtAv1EncApp`, one thread), preset 8's key is
  level with our medium key on J** (+0.4 %: PSNR-YUV -0.6, VMAF v1 +6.5, MS-SSIM -4.6) at 0.7-0.8x
  its CPU. The study's 4.7-12.2 % came from Ubuntu's ffmpeg, which links **SVT-AV1 v2.3.0**
  (p8 there: PSNR-YUV -3.4 at 2.2x our key CPU), scored on plane-pooled MSE; v4.3.0 moved its
  presets (its p5-p6 are v2.3's p8 in CPU).
- **SVT's real lead is at 1.4-3x our key CPU**: p7 J -2.7 (1.4x), p6 -3.5 (1.4-1.7x), p5 -4.6
  (2.4x), p4 -5.5 (2.6-3.2x); our slow -1.6 (1.6x), slower -2.2 (2.2-2.6x). It is all luma
  (PSNR-Y -9 to -12 %, MS-SSIM -7 to -10 %); on VMAF v1 every SVT preset is behind our medium.
- **Most of it is tools we already have, default off on the rungs**: the key transform-type
  estimate, key-only loop restoration (new: `av1.restoration` 2), the RD partition search with
  rectangles, 4-state key trellis; and one new tool, **key chroma modes by coded cost**
  (`av1.keyframe_chroma_modes`, landed default off, f2f627475): our keys coded chroma only DC or
  CfL (CfL by its prediction gain, which loses: switching CfL off is J -0.5), SVT codes it
  directionally on most of the picture. Stacked on medium: J -1.7 at 1.3x key CPU (no partition
  search), -2.9 at 1.9x, -3.8 at 2.7x: on SVT v4.3's front from 1.3x up, about 1 % short of it at
  1.5-3x; the speed rungs' keys gain -1.8 at 1.6x of their (cheap) key.

## Method: the fast key loop

`~/nanocodec-data/scratch/av1-key-intra/` (`kloop.py SPEC OUT`, `krep.py OUT`, `kstat.py OUT`,
`run.sh N`, `mk.py`): each clip's key frame coded alone at nine quantizers (ours qindex 70-230,
SVT CRF 18-58) on the build box (one iteration 10-60 s), scored PSNR-YUV (6:1:1 of the plane
PSNRs), PSNR-Y, MS-SSIM (`nceval.msssim`) and VMAF v1 (`vmaf_v1.0.16_3d0h`, the anchors'
libvmaf); BD-rate per clip against our medium key, J = thirds of PSNR-YUV, VMAF v1 and MS-SSIM
BD (not `nceval.bdj`: no envelope rule, full overlap of nine points). CPU is the encoder
process's user+sys seconds on the shared 96-vCPU build box (ours single-threaded, SVT `--lp 1`):
ratios within a run, startup included, not timings.

Clips (10): the study's five (chad_1_093 f184, otw_homes_00004 f353, drone roundabout f150,
meva_bus_g506 f457, external_pedestrians f159) and five drawn at random from the pool (seed
20261128): pan_jaad_video_0199, crowd_MOT20_mot20_08, chad_3_086, barscene (f100),
midnight_sun_pristine (f150 unless noted).

Tool statistics: `nanocodec stat` (analysis build) now tallies AV1's intra and transform tools per
frame (`decoder/tile/analysis.rs`: y and uv modes, angle deltas, filter intra, palette, CfL,
block and transform sizes, transform types, coefficient bits per plane, header tool flags),
area-weighted, over the loop's middle points (ours qindex 110-190, SVT CRF 28-48).

## 1. The fronts

| arm | J % | PSNR-YUV / VMAF v1 / MS-SSIM / PSNR-Y | key CPU |
|---|---|---|---|
| ours veryfast / faster / fast | +8.2 | +4.7 / +16.0 / +3.8 / +4.0 | 0.33x |
| ours medium | 0 | | 1 |
| ours slow | -1.6 | -1.9 / -1.6 / -1.1 / -1.3 | 1.6x |
| ours slower | -2.2 | -2.6 / -2.3 / -1.8 / -1.9 | 2.2-2.6x |
| SVT v4.3 p12 / p10 / rtc p10 | +8.5 / +5.6 / +6.8 | p10: +6.6 / +9.8 / +0.5 / +1.0 | 0.3x / 0.4x / 0.4x |
| SVT v4.3 p8 | +0.4 | -0.6 / +6.5 / -4.6 / -6.8 | 0.7-0.8x |
| SVT v4.3 p7 | -2.7 | -3.6 / +2.3 / -6.7 / -9.2 | 1.4x |
| SVT v4.3 p6 | -3.5 | -4.6 / +1.4 / -7.5 / -10.1 | 1.4-1.7x |
| SVT v4.3 p5 | -4.6 | -7.2 / +2.4 / -9.1 / -11.8 | 2.4x |
| SVT v4.3 p4 | -5.5 | -7.6 / +0.5 / -9.5 / -12.2 | 2.6-3.2x |
| SVT v2.3 (ffmpeg) p8 / p4 | +0.7 / -4.8 | p8: -3.4 / +13.3 / -7.8 / -9.9 | 2.2x / 7.4x |

## 2. Where SVT differs (tool statistics, our medium against SVT v4.3 p8 and p4)

| tool | ours medium | SVT p8 | SVT p4 | lever here (J %, key CPU) |
|---|---|---|---|---|
| chroma's share of coefficient bits | 7.7 % | 3.1 % | 2.9 % | key chroma coarser: `chroma_delta_q` 0 / +16 J +1.7 / +2.6 (VMAF +6 / +9): our split is right for J |
| luma transform types (area) | DCT_DCT 100 % | DCT 67 %, ADST 26 %, IDTX/V/H 6 % | DCT 66 % | `keyframe_tx_type_search` 1: -0.7 (-1.4 PSNR-YUV), 1.0-1.2x |
| transform size below the block (TX_MODE_SELECT) | never | 4x4 in 8x8 5 %, ~13 % of area split | ~10 % | built 2026-11-21, no gain on our partitions (key-frame-rdo section 6) |
| 8x8 blocks (area) | 59 % | 24 % | 13 % | bigger blocks by `planner.intra_bias` 900 / 950: J +7 / +3 |
| rectangular blocks (area) | 0 | ~1 % (NSQ off at CRF <= 48) | 25 % | `key_rect_partitions` with the RD search: -1.0 J for +0.8-0.9x |
| CfL (area) | 15 % | 11 % | 5 % | key CfL off: J -0.5 (all four metrics better), 0.98x |
| chroma directional modes | none (DC or CfL) | 58 % of area | 18 % | not built |
| filter intra / angle deltas / Paeth | on / ±3 / on | off / 0 / off | FILTER_DC / ±3 / on | ours already has them |
| intra edge filter | off | on | on | ledger: -0.36 % at +2.5 % (unused-tools queue) |
| CDEF strengths on the key (`cdef_bits`) | 0-1 (off / model per 64x64) | 2 (4 sets) | 1-2 | SVT's own CDEF worth PSNR-YUV -1.5 on its key (off: -3.4 -> -1.9, v2.3) |
| loop restoration on the key | off | Wiener, luma | Wiener, luma | `av1.restoration` 2 (keys only): J -0.1, PSNR-YUV -0.9, 1.07x |
| delta-q syntax | absent | present (TPL, about 0 on one frame) | present | - |

Single settings on medium (other existing levers): `quant.trellis_states` 4 J -0.7 at 1.22x (also
P frames); `keyframe_mode_tx_type` with the estimate -0.85 at 1.08x; angle deltas 2, 8 RD
candidates, filter intra off, the loop filter's level and sharpness, CDEF per frame instead of per
64x64, the CDEF chroma search: all within ±0.3; λ (`lambda_per_step_squared` 0.10 / 0.18 / 0.25)
and key rounding (32 / 64) trade PSNR-YUV against MS-SSIM, no J gain.

## 3. Stacking the levers we have

On medium (key CPU against medium in the same run):

| set | J % | PSNR-YUV / VMAF / MS-SSIM / PSNR-Y | key CPU |
|---|---|---|---|
| M1: transform-type estimate, key CfL off, key-only restoration | -1.5 | -2.9 / -0.3 / -1.3 / -2.3 | 1.03-1.24x |
| K0: M1 + 4-state trellis | -2.0 | -3.4 / -1.0 / -1.7 / -2.7 | 1.17x |
| K1: K0 without the trellis states + key RD search 1/1 (margin 1.2) | -2.9 | -4.5 / -1.7 / -2.4 / -3.6 | 1.9x |
| K2: K1 + rectangles | -3.8 | -5.3 / -3.2 / -2.9 / -4.1 | 2.7x |
| K2, margin 1.1 / 1.05 | -3.2 / -2.8 | | 2.4x / 1.9x |
| K3: K2 + 4-state trellis | -4.3 | -5.9 / -3.5 / -3.5 / -4.7 | 3.5x |
| the 2026-11-21 best set + rectangles (search 2/2, 8 candidates, ...) | -4.4 | -5.3 / -4.3 / -3.5 / -4.4 | 32x |

### 3b. Key chroma modes (`av1.keyframe_chroma_modes`, new)

Chroma of each key intra block among DC, CfL and the luma block's mode (no angle delta, and with
luma's delta), each priced like the luma type estimate (both planes predicted, the type the mode
implies, quantised, coefficient bits with the real contexts, the error left) plus λ times the mode
bits (`crates/nc-av1/src/backend/key_chroma.rs`). Chroma edges take the luma block's availability
(`LumaIntra::subsampled_edges`). Landing conformance forced on: 254/254 AV1 streams bit-exact in
every decoder (alone, and with restoration 2, the key RD search with rectangles and the type
estimate); dav1d decodes every loop stream bit-exactly.

| set (base) | J % | PSNR-YUV / VMAF / MS-SSIM / PSNR-Y | key CPU |
|---|---|---|---|
| chroma modes 1 (edge-only modes) (medium) | -0.85 | -1.3 / -0.3 / -1.0 / -1.0 | 1.03x |
| chroma modes 2 (every luma mode) (medium) | -0.94 | -1.4 / -0.4 / -1.1 / -1.1 | 1.05x |
| 2, CfL off (medium) | -0.65 | | 1.02x |
| M2: type estimate + key restoration + chroma modes 2 (medium) | -1.68 | -3.2 / 0.0 / -1.8 / -2.9 | 1.28x |
| M2 with 5-tap luma restoration (medium) | -2.09 | -3.1 / -1.3 / -1.9 / -2.7 | 1.24x |
| the same (slower) / + rectangles | -2.11 / -2.86 | | 1.22x / 2.04x |
| the same (slow) / + rectangles | -1.92 / -2.62 | | 1.23x / 1.88x |
| type estimate (fast / veryfast) | -1.53 / -1.70 | | 1.5x of their key |
| key restoration (fast / veryfast) | -1.16 / -1.13 | -0.7 / -2.6 / -0.2 | 1.1x |
| type estimate + chroma modes 2 (fast / veryfast) | -1.80 / -1.76 | | 1.6x |

With chroma modes, CfL covers 5.5 % of the key's area (15 % before: its prediction-gain decision
took it where coding the residual recovered the gain) and chroma's share of coefficient bits falls
from 7.7 to 7.1 %.

## 4. Pool checks

Stage 1 (`nceval.quick`, draw 2026-11-28, head f2f627475, CPU not charged), the bundle
`keyframe_tx_type_search` 1, `restoration` 2, `keyframe_chroma_modes` 2 (slower: also
`key_rect_partitions` 1 with `key_rd_shapes` 1):

| rung | L1 J % [90 % CI] | probe 1/150 | probe 1/300 | pulse 1/150 / 1/300 dB |
|---|---|---|---|---|
| veryfast | -0.67 [-0.88, -0.41] | -0.58 | -0.35 | -0.07 / +0.00 |
| faster | -0.30 [-0.51, +0.13] | -0.31 | -0.51 | -0.02 / -0.01 |
| fast | -0.55 [-0.82, -0.34] | -0.69 | -0.29 | -0.06 / -0.00 |
| medium | -0.43 [-0.82, -0.08] | -0.63 | -0.21 | -0.09 / -0.00 |
| slow | -0.65 [-0.98, -0.14] | -0.68 | -0.48 | -0.15 / +0.01 |
| slower (+ rectangles) | -0.59 [-0.88, -0.11] | -0.61 | -0.79 | -0.07 / -0.03 |

All CONTINUE. The loop then found restoration's luma filter better at 5 taps on keys (SVT's key
Wiener is 5-tap too): `restoration_luma_taps` 5 on the medium bundle J -2.09 against -1.68 in the
loop (VMAF -1.3 against 0.0; 3 taps -0.87; unit 64 worse, 256 and λ x0.5-2 level), key restoration
alone -0.61 against -0.13. The same quick with 5 taps, same draw and clips:

| rung | L1 J % [90 % CI] | probe 1/150 | probe 1/300 | pulse 1/150 / 1/300 dB |
|---|---|---|---|---|
| veryfast | -0.51 [-0.83, -0.14] | -0.39 | -0.34 | -0.08 / -0.00 |
| faster | -0.51 [-0.73, -0.21] | -0.26 | -0.11 | -0.08 / -0.01 |
| fast | -0.97 [-1.37, -0.52] | -0.43 | -0.37 | -0.04 / +0.00 |
| medium | -0.66 [-1.07, -0.29] | -0.52 | -0.40 | -0.06 / -0.01 |
| slow | -0.88 [-1.11, -0.32] | -0.72 | -0.77 | -0.05 / -0.02 |
| slower (+ rectangles) | -0.75 [-1.05, -0.39] | -0.71 | -0.93 | -0.13 / -0.03 |

The 5-tap bundle went to stage 3 (the 7-tap queue entries were dropped). Earlier, with key CfL
off instead of chroma modes: medium L1 -0.74 [-1.16, -0.28]
(probes -0.84 / -0.30), slow -0.24, slower with rectangles -0.02.

Stage 3: the full-pool `nceval.train run` was stopped by the owner (06:52) after its CPU
measurement (aws_cpu_ab, both key shares, whole encode: veryfast -0.6 / +1.2 %, faster +1.2 /
+2.1 %, fast +1.8 / +1.2 %, medium +0.7 / +0.2 %, slow +3.3 / +2.9 %, slower +7.1 / +4.8 %) and
replaced by a stratified long-window subsample: 12 pool clips across static, crowd, moving camera,
lowlight, drone and bodycam (no 600-frame videocall clip in the pool), 600 frames with a key every
150, the benchmark's CBR conditions and ladder, base and candidate on one binary on the build box
(`kwin.py`), per-clip BD-J (thirds of PSNR-YUV, VMAF v1, MS-SSIM):

| rung | J % [90 % CI, bootstrap over clips] | clips worse |
|---|---|---|
| medium | -0.66 [-0.99, -0.37] | 1 of 12 (fightclub +0.07) |
| fast | -0.75 [-1.28, -0.27] | 3 of 12 (lowlight_bdd_drive +0.51, chad_3_086 +0.17, fightclub +0.05) |

**Decision** (landing rule set by the owner: a confident quick win, no WORSE on the subsample,
CPU within the rung's front slope k, net = L1 J + k x mean dCPU):

| rung | L1 J | k x dCPU | net | decision |
|---|---|---|---|---|
| veryfast | -0.51 | 0.57 x 0.29 = +0.17 | -0.34 | adopted |
| faster | -0.51 | 0.43 x 1.65 = +0.70 | +0.19 | pinned off at first; adopted after re-evaluation (below) |
| fast | -0.97 | 0.15 x 1.49 = +0.23 | -0.74 | adopted (subsample BETTER) |
| medium | -0.66 | 0.14 x 0.47 = +0.07 | -0.59 | adopted (subsample BETTER) |
| slow | -0.88 | 0.08 x 3.07 = +0.25 | -0.63 | adopted |
| slower (+ rectangles) | -0.75 | 0.08 x 5.9 = +0.47 | -0.28 | adopted |

The layered presets (l2/l3) pin the old values (not screened). Landed 519034459 (07:20);
`preset_identity` against 8afabe626: veryfast, fast, medium, slow, slower change, faster and the
layered presets identical (45/90). Landing conformance at 2c49590c4: 725/725 streams bit-exact in
every decoder (the first verify at 519034459 failed 17 streams on "Disk quota exceeded": this
study's long-window runs had filled the build box's /tmp tmpfs; `kwin.py` now writes under the
job's own directory).

Long windows after landing, same 12 clips and protocol:

| rung | J % [90 % CI] | clips worse |
|---|---|---|
| veryfast | -0.72 [-1.06, -0.40] | 1 of 12 |
| slow | -0.46 [-0.78, -0.17] | 2 of 12 |
| slower (+ rectangles) | -0.81 [-1.20, -0.45] | 1 of 12 |

Every adopted rung is BETTER on its long windows.

**Faster, re-evaluated (owner: no ladder holes).** Long windows on the same clips at both key
shares (1/300 on the 9 clips with 900 frames), the full bundle and a cheaper variant without the
transform-type estimate (the piece that costs the key CPU at the speed rungs: 1.5x of their key in
the loop):

| faster | 1/150 long windows | 1/300 long windows | quick L1 | quick probes 1/150 / 1/300 |
|---|---|---|---|---|
| full bundle | -0.64 [-1.14, -0.17] | -0.14 [-0.61, +0.29] | -0.51 [-0.73, -0.21] | -0.26 / -0.11 |
| without the type estimate | -0.48 [-0.84, -0.19] | -0.20 [-0.83, +0.24] | -0.48 [-0.69, -0.13] | +0.40 / -0.08 |

The full bundle's net is marginal (+0.19 on L1 at k 0.43, within the +0.3 rule), its long windows
are not WORSE, and the cheaper variant gains no quality over it: faster takes the full bundle, so
every rung from veryfast to slower codes the same key tools.

AWS: about $5 of the $20 cap (quick screens ~$0.4, the stopped train rounds' CPU boxes and warm
boxes ~$3, build-box share ~$1).

## 5. Not done, next

- **A key-only trellis state count** (`quant.trellis_states` 4 on keys: J -0.7 at 1.22x key CPU in
  the loop, but the parameter is shared with P frames, where it costs every frame): a shared
  `TrellisSettings` field read through a `states_for(key)` like `lambda_scale_for`, in every
  codec's trellis call sites.
- **Cheaper rectangles**: on medium they add J -0.9 for +0.8x key CPU (K2 against K1); SVT's p6-p7
  prune NSQ by its `nsq_search_level` thresholds. Our rectangles need the key RD search under
  them.
- **CDEF strength sets on keys**: SVT codes 4 sets on its p8 keys (ours off / model per 64x64; per
  frame instead changes nothing), and its CDEF is worth PSNR-YUV -1.5 on its own key. AV2's
  multi-set search (`nc-av2/src/cdef.rs`, the shared `select_strength_sets`) is the pattern.
- **Larger blocks with transform splits**: SVT p8 codes 24 % of the key's area in 8x8 blocks
  (ours 59 %) and splits the transform inside larger blocks (~13 % of the area); our plan at a
  lower `intra_bias` loses (+3 to +7 % J), and the transform split alone gained nothing on our
  partitions (key-frame-rdo section 6).
- **Intra edge filter**: the ledger's earlier estimate is -0.36 % for +2.5 %; not rebuilt.
- **The chroma/luma split**: our keys spend 7 % of coefficient bits on chroma, SVT 3 %; coarser key
  chroma raises PSNR-Y and MS-SSIM but loses more on PSNR-YUV and VMAF (J +1.7 to +2.6): our split
  is right for J.
- Other codecs (considered, not changed): HEVC and VVC already choose key chroma among explicit
  modes (HEVC's four by coded cost in the leaf search, `vvc.chroma_search`), H.264 by SATD, VP9
  codes a (y, uv) pair and AV2 its chroma list (`nc-av2/src/intra_modes.rs`). Only AV1 coded every
  key chroma DC or CfL. The type estimate and key-only restoration are AV1 syntax.

## 6. The follow-ups (key-followups, 2026-11-28)

Code landed default off at 880d72eb0 (`preset_identity` 387/387 identical): `quant.trellis_key_states`
(shared, `TrellisSettings::states_for`, read by H.264, HEVC, AV1, VP9 and AV2), `av1.cdef_key_sets`
(AV2's multi-set CDEF search on AV1 keys; the candidate grid and the joint luma x chroma selection now
live in `nc_encoder::cdef_search`, called by both), `planner.key_rd_shape_leaves` and
`av1.keyframe_tx_type_ranked`. Key loop (`~/nanocodec-data/scratch/key-followups/`, same ten clips;
J % against the rung's own key, key CPU x):

| idea | rung | key J | key CPU |
|---|---|---|---|
| key trellis states 3 / 4 / 8 | AV1 medium | -0.99 / -1.01 / -0.93 | 1.13 / 1.19 / 1.53 |
| key trellis states 4 | AV1 slow / AV2 medium, slow, slower | -0.71 / -1.02, -0.41, -0.53 | 1.20 / 1.23, 1.29, 1.29 |
| key trellis states 4 / 8 | HEVC medium | -0.29 / -0.43 | 1.44 / 1.96 |
| key trellis states 4 | VP9 medium | -0.21 | 1.34 |
| key trellis states | H.264 medium | identical (no intra trellis; with `h264.trellis_i*` 1 a further -0.4 at 2x) | |
| CDEF key sets 2 / 4 / 8 | AV1 medium | -0.66 / -0.68 / -0.69 | 1.07 / 1.09 / 1.12 |
| CDEF key sets 4 | veryfast / fast / slow / slower | -0.63 / -0.72 / -0.67 / -0.63 | 1.04 / 1.06 / 1.03 / 1.03 |
| key rectangles: all / plan's leaves / leaf-split margin 0.1 | slow | -0.75 / -0.38 / -0.96 | 1.55 / 1.18 / 1.44 |
| plan's leaves only | slower | +0.27 | 0.72 |

dav1d decoded every multi-set CDEF stream of the loop bit-exactly.

Pool checks. `nceval.quick` (draw 2026-11-28): medium states 3 + CDEF sets 4 L1 -0.78 [-0.93, -0.39],
probe -0.44; states 3 alone -0.27 [-0.49, -0.02]; CDEF sets 4 alone -0.26 [-0.48, +0.05], probe -0.39
[-0.63, -0.03]; fast CDEF sets 4 L1 -0.04, probe +0.12; slower CDEF sets + plan's-leaf rectangles L1
-0.03, probe +0.20 [+0.04, +0.32]; AV2 medium states 4 L1 -0.37 [-0.82, +0.05], probe +0.02. Long windows
(12 clips, 1 in 150 at 600 f / 1 in 300 at 900 f): medium states 3 + CDEF -0.02 / -0.12, slow +0.13 /
+0.53, the loss from the trellis states on static content (meva_admin_g326 slow 1/300: states 3 J +7.9,
VMAF +21.6; CDEF sets -0.06); CDEF sets alone medium -0.03 / -0.58, slow -0.32 / -0.15, none worse.

Decision: `av1.cdef_key_sets` 4 in the Default (medium, slow); the speed rungs, slower (not screened
alone) and the layered presets pin 0. The key trellis states are not adopted anywhere (static-content
long-window loss on AV1; AV2's probe flat; HEVC and VP9 under their key CPU). Cheaper rectangles,
the cheaper speed-rung bundle (in the key loop the bundle's key CPU there is mostly the type
estimate, 31 % of the key; restoration 7 %, chroma modes 5 %; ranking 3 types +0.2-0.35 J at 0.90x,
unit 256 -0.02 at 0.97x) and larger blocks with transform splits (not rebuilt) are recorded in the
idea ledger.
