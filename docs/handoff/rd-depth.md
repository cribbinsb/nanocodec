# Mode-decision depth on phone video calls (rd-depth, 2026-11-18)

Branch `rd-depth` (worktree `~/nanocodec-data/worktrees/rd-depth`), scratch and logs in
`~/nanocodec-data/work/rd-depth/`. Question: why our H.264 is ~28 BD-J points behind x264 medium on
VC-1K phone calls ([vc1k-2026-11-18.md](../results/vc1k-2026-11-18.md)) when it is ahead on the pool.

## Tools

- `probe.sh TAG CLIP QP FRAMES ours|x264 [args]`: one fixed-QP encode from an ffmpeg pipe (no YUV
  files). It prints key and P bytes and the mean PSNR-Y / PSNR-YUV (6:1:1), over all frames and over P
  frames (`psnr.py`, `keybytes.py`). x264 is run as the chart runs it: medium, zerolatency,psnr, flat P.
- `bdrun.sh TAG CLIP FRAMES ENC [args]` runs QPs 30/33/36/39 into `probe.log`; `bd.py A B` gives
  the PSNR-YUV BD-rate. These rank ideas on one clip in about a minute. They are PSNR only, never J.
- `python3 -m nceval.fixedqp ab --clipset SPEC` (new) runs matched-QP J on a chosen clip set. Ledger
  rows go to level `fixedqp-clipset`; this ranks ideas and is never adoption evidence.
  `vc1k-worst6.json` holds the six worst clips of the VC-1K Fixed QP sample.
- `cg/cg.sh`, `cg/cgall*.sh`: callgrind instruction counts on the build box, from 30 frames of the
  public Johnny and KristenAndSara 720p (videoconference class), fixed QP 36.

## Causes (measured, 1da6bfbf, H.264 Default)

The worst clip is dark, with auto-exposure drift (mean luma 53 -> 33 over 30 frames). At equal QP x264
leads by about 2 dB Y on every P frame.

1. **Absolute intra gates.** The engine tries intra in P frames only when the inter residual's variance
   exceeds `decision.intra_gate_variance` per sample (16 for H.264). On dark or low-contrast video no
   block reaches it, so intra never competes: we code 4 % intra MBs, x264 18 %. The coding noise at
   the clip's QP is about 3.5 MSE, a fifth of the gate. The intra wins come through the DC-aware test
   (`decision.intra_test_dc`): with it off, opening the gate gains nothing.
   - Opening the gate: -30.6 % PSNR-YUV BD on the dark clip (x264 is -22 %) and -4.2 % on the
     good-light clip.
   - HEVC already runs gate 0.
2. **The ranking's winner is never refined.** Where it is used, `choose_inter_mode` refines two seeds
   before the exact ranking: the search vector and the best cheap vector. It refines them on bilinear
   distortion alone, under seed gates and move biases. The ranking's winner, often a cheap neighbour
   vector, is never refined, so we code 59 % whole-sample vectors where x264 codes 14 %.
   - The final 16x16 vector walked over its quarter-sample neighbours by exact variance + λ·bits gives
     -9.4 % on the good-light clip. A coded-cost walk (`h264.rd_refine` 1) gives -10.1 %, and a SATD
     walk -9.9 %. So the gain comes from walking the winner, not from coded cost or SATD.
   - Refining the seeds on the exact filter instead of bilinear gives only -1.9 % (-4.1 % with the
     seed gates and biases off).
   - The psy term (H.264 0.25) blocks most of a walk that includes it: the smoother sub-sample
     predictions lose to the whole-sample copy.

Ruled out on these clips:
- Weighted prediction: x264 `--weightp 0` stays within ±1 % on all six clips.
- x264 references, partitions and ME method: ref 1 and partitions none ≤ 0.1 dB; me dia 0.
- A full-pel window four times wider: -1 %.
- Split gates, transform-size RD, λ, chroma offset, rounding, trellis λ, elimination: each on the RD
  line.
- Re-encode bias from the stored x264 CRF16 copies: the gap is the same from the original phone files.

x264's own ladder on the good-light clip (P frames), against our Default:

| x264 setting | PSNR-YUV BD vs ours |
|---|---:|
| medium | -20.8 % |
| subme 4, trellis 0 | -6.4 % |
| subme 2, trellis 0 | +6.6 % |

x264's RD mode decision (subme 4 -> 7) is still about 15 % of its lead after our fixes. On top of the
bundle below, `h264.rd_refine` 2 adds -5.3 % on that clip, and the cross, 1-step form adds -3.5 %.

## What landed: the winner walk in the H.264 Default (engine, shared)

Landed: `decision.winner_walk_steps` 2, `winner_walk_min_lambdas` 0.25 in H.264's `DEFAULT_PARAMS` (Fast, Faster,
Veryfast and Slow pin it off). Pool L3 (2026-11-18 draw, ladder, n=108): J -0.33 % [-0.50, -0.18] BETTER; worst clips
fit_static_otw283 +6.9, london_bus +3.2, chirla +2.6 (still cameras: the next thing to look at). The λ intra gate
stays off: with it, L3 was -0.18 % [-0.47, +0.09] with otw283 +8.9, meva_admin +3.6 and a +0.92 pulse.

## The bundle as screened (engine, shared; values in H.264's `DEFAULT_PARAMS`)

- `decision.intra_gate_lambdas` 0.03: the intra gate as a multiple of λ per sample, replacing the fixed 16.
- `decision.winner_walk_steps` 2 and `winner_walk_min_lambdas` 0.25: the ranking's winner is walked by exact
  distortion + λ·bits (`decision::walk_winner`, the shared `rd_refine_vector`), with no psy term. Only winners whose
  residual is at least 0.25 λ per sample are walked, and the walk never moves:
  - the codec's skip vector. Walked, pool_chad_3_086 lost J +7.2 % at fixed QP; kept, -0.3 %.
  - a block pre-analysis marks static. Walked, still-camera clips lost up to 0.7 dB in final-check's long windows.
    On chirla at 40 kbps the loss grew within the second key period (-0.34 -> -0.73 dB), with no drift from the
    first key.
- `h264.intra_nxn_gate_lambda` stays 0: -0.8 J for +17-21 % CPU (it opens I_NxN in key frames).
- H.264 Fast, Faster and Veryfast pin the gate and the walk off.

Measured:
- VC-1K worst six, fixed QP, matched QP: J -6.2 %.
- CPU, callgrind on public Johnny / KristenAndSara 720p, 30 frames: gate ~0, walk +1 %. The ungated walk is +46 %.
- final-check on the day's L3 (600 frames, keys every 10 s, n=33):

  | variant | J [90 %] | clips worse |
  |---|---|---|
  | full bundle | -2.13 % [-2.26, -1.61] | 3 |
  | walk only | -1.89 % | 2 |
  | gate only (before the static exclusion) | -0.25 % | 12 |

  - The full bundle trips the periodic-pulse guard on crowd_MOT20_mot20_08 (+0.65). That clip's quality is -2.59
    and its worst frames are -5.5 %, so the pulse comes from better P frames.
- HEVC: the gated walk gives J -0.1 to -0.3 on the worst six (ungated, square, -2.3 at about +45 % CPU). It is not
  enabled for HEVC.
- Flatness (`flatshare.csv`): VC-1K median 46 % against 23-25 % for the fresh set and the pool. Per clip it does not
  predict our VC-1K gap (r 0.06) or x264's rdval (r -0.37).

## The λ intra gate on top of the walk: held (2026-11-19)

The bundle's still-camera losses were not a gate mechanism. On otw283 and meva_admin (150 f CBR, the L3 windows):
- The gate adds 0.1-0.4 % intra MBs in P frames; at 150/600/1200 kbps the streams are within ±0.2 % bytes.
- At 300 kbps, bytes per 15-frame window swing ±100 % either way with equal intra share.
- A near-no-op change (`winner_walk_min_lambdas` 0.25 -> 0.26) moves otw by -6.7 % bytes at 150 kbps: the rate
  controller's path through a still scene was unstable. The still-scene damping landed separately as 891c3f8a0.

The gate alone on top of the walk (candidate e4bf4166, not landed):

| level | J [90 %] | n | notes |
|---|---|---|---|
| L1 | -0.85 % [-1.43, -0.03] | 24 | |
| L2 | -0.61 % [-0.95, -0.29] | 48 | |
| L3 (ladder) | -0.04 % [-0.27, +0.18] | 108 | 47 clips worse; videocall -1.33, lowlight -0.68, static +0.26, drone +1.14 |
| final-check | -0.26 % [-0.43, -0.09] | 33 | pulse from better P frames |

L3's pulse guard trips on crowd_mot20_06: +1.00, quality -0.08, worst frame +0.7 %, so the pulse is not from better P
frames. Held (coordinator, 2026-11-19): the RD-stage candidates deliver the same dark/videocall intra gain with a clear
pool gain. `decision.intra_gate_lambdas` stays a parameter, off.

## The fixed-QP moving-camera key in AV1 / VP9 Default (2026-11-19)

Harvest of tonight's shared levers for AV1, AV2 and VP9 (branch `vc1k-harvest`). Ranking: `nceval.fixedqp ab
--clipset` on each codec's six worst clips of the VC-1K Fixed QP sample (ours minus the reference per clip: AV1
and AV2 against SVT-AV1 M8, VP9 against x265 medium; built by `work/vc1k-harvest/mkset.py`), Default, matched QP,
J %:

| lever | AV1 | AV2 | VP9 |
|---|---|---|---|
| winner walk 2, min 0.25 λ | -0.3 [-0.6, -0.1] (square -0.5) | -0.0 | +0.0 (no effect) |
| `intra_gate_lambdas` 0.03 | -2.2 [-3.3, -1.3], VMAF +1.4 | -3.1, VMAF +7.7 | -0.7 [-2.3, +0.5] |
| `intra_gate_variance` 0 | | -5.4 [-8.5, -2.8], VMAF +10.2 | -2.6 [-6.0, -0.3] |
| `intra_test_dc` 1 (AV1 runs 0) | -0.6; with gate 0.03 -2.6, VMAF +6.1 | | |
| `fixed_qp_moving_key` 6 (plain threshold) | -4.4 [-5.2, -3.6] | -4.6 [-5.7, -3.5] | -4.3 [-5.8, -3.1] |

The sub-pel biases do not apply: AV1, AV2, VP9 and VVC already run 1.0. The intra gates were not screened (VMAF
loss; neutral for H.264 at L3).

Landed: `rate.fixed_qp_moving_key` 6 in the AV1, VP9 and AV2 Default, with the HEVC agent's ramp (offset from 0 at 1
sample per frame to full at `rate.cadence_max_camera_motion`, fading on a fixed camera). Pool fixed-QP adopt level
(draw fixedqp-2026-11-19, 48 clips, the ramp): AV1 J -1.5 % [-2.3, -0.9], VP9 -1.9 % [-3.5, -0.8], AV2 -1.5 % [-2.1, -0.9]; no
clip worse for AV1 or VP9, one for AV2 (pool_bodycam_bc1 +1.3); 19 clips changed each, static clips unchanged. With the plain threshold the quick level was AV1 -0.9 [-1.4, -0.6],
VP9 -0.9 [-1.5, -0.5]. preset_identity (build with AV1, VP9 and AV2 set): 303/306 streams identical; the three differences
are those Defaults at fixed QP (pan clip). All other presets pin it 0. H.264 and VVC were screened on 2026-11-19 (fixed-QP adopt, draw fixedqp-2026-11-19: VVC J -0.8 [-1.2, -0.5], H.264 -0.9 [-1.8, -0.3]) and 6 is now the engine default (585a09daf); the codecs' own settings are gone.

## Next

- The winner walk's still-camera losers (fit_static_otw283 +6.9 at L3); re-check them after the still-scene rate
  control damping (891c3f8a0).
- An RD final stage for every codec: price the ranking's top candidates (winner, skip vector, best
  split, intra) by the codec's coded cost through `CodecBackend`. That is x264's subme 6/7; HEVC and AV1
  first need a coded-cost estimate (`inter_leaf_cost`, which only VVC has).
- Intra in P costs VMAF (+3-4 % on the worst six) while PSNR and MS-SSIM gain 11-13 %. It is not known
  yet why; x264's intra share is higher and its VMAF better.
