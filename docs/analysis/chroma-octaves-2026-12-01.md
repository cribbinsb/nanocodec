# One chroma step ratio for every codec, and the camera fit's still test (2026-12-01)

Two free tests, both run as 150-frame CBR windows under the benchmark's conditions
(`nceval.fairness.own_conditions`), the full rate ladder (`nceval.rate_ladder`), our
reconstruction scored by libvmaf (VMAF v1, PSNR-YUV 6:1:1, float MS-SSIM on every 5th
frame), BD-J per clip (`nceval.bdj`) averaged over clips. CPU is user time from the same
encodes on the shared build box (busy: read it as a sign, not a measurement). Scripts:
`~/nanocodec-data/scratch/chroma-gm/` (`fj.py`, `replay.py`); results
`worktrees/chroma-gm/remote-out/out_{med,ends,gm}.jsonl`. Clips: medium 20 (dev-wide-a
plus four dev-screen clips: crowd 3, static 3, pan 2, call 3, lowlight 2, bodycam 3,
texture 1, drone 3); end rungs 12 of them. Never an adoption: these rank ideas.

## 1. Chroma step ratio in octaves (`chroma.policy` 2, `chroma.octaves`)

Where each codec really sits (chroma step over luma step, log2, on the ladder's
quantisers), from its tables and settings:

| Codec | setting | octaves |
|---|---|---|
| H.264, HEVC, VVC | −3 QP on the chroma QP table | −0.5 below QP 30, −0.67 at QP 35, −1.0 at 40, −1.33 at 45 |
| AV1 | −32 qindex, faded linearly to 0 at noise sigma 2 | −0.58 (qindex 100) .. −0.86 (200); 0 on noisy clips |
| AV2 | −16 (step doubles per 24), coarse extra −12 over its ramp, ±16 by error gap, noise fade | −0.67 base, to −1.17 coarse, ±0.67 gap |
| VP9 | −14 (veryfast −11); `delta_q_uv` is 4 bits + sign, so ±15 is the syntax limit | −0.25..−0.38 (−15: −0.27..−0.41) |

So H.26x is not at −0.5 on the ladder, and VP9 cannot reach −0.5 at all.

BD-J (%) of the constant policy against each codec's own settings (negative is better):

| Codec | rung | −0.5 | −0.67 |
|---|---|---|---|
| H.264 | veryfast / medium / slower | +1.66 / +0.11 / +0.98 | −0.37 / −0.55 / −0.44 |
| HEVC | faster / medium / veryslow | +1.48 / +1.05 / +1.61 | +0.39 / −0.07 / −0.23 |
| VVC | faster / medium / veryslow | +1.47 / +1.00 / +1.60 | +0.51 / −0.16 / −0.17 |
| AV1 | veryfast / medium / slower | +1.72 / +0.16 / +1.14 | +0.33 / −0.12 / +1.06 |
| VP9 | veryfast / medium / slower | +0.68 / +0.83 / +1.31 | +0.66 / +0.85 / +1.47 |
| AV2 | faster / medium / slower | +5.03 / +6.91 / +6.97 | +3.98 / +5.15 / +5.29 |

Standard errors 0.2 to 0.9 (AV2 1.1 to 2.1). −0.67 beats −0.5 everywhere it can be
coded. For H.264, HEVC, VVC and AV1 it is within noise of each codec's tuned setting
(best H.264, −0.4 to −0.55; worst AV1 slower +1.06 ± 0.77, its VMAF +3.5). VP9 and AV2
lose under the policy because it replaces more than the offset: it switches off their
adaptive chroma weight (`chroma_weight_adapt`) and the error-gap offset, and AV2's chroma
then lands about 1 dB below its Default (dC −1.0 dB at −0.67).

The codec-local extras, each switched off on its codec's medium:

| Extra | BD-J off | keep? |
|---|---|---|
| AV1 noise fade (`av1.chroma_noise_scale` 0) | −0.18 ± 0.24 | drop (neutral) |
| AV2 noise fade (`av2.chroma_noise_scale` 0) | −0.22 ± 0.17 | drop (neutral) |
| AV2 coarse extra (`av2.chroma_delta_q_coarse` 0) | +0.06 ± 0.19 | drop (neutral) |
| AV2 error-gap offset (`av2.chroma_delta_gap_slope` 0) | +1.01 ± 0.34 | keep: share it |
| VP9 error-gap offset (`vp9.chroma_delta_gap_slope` 0) | −0.02 ± 0.27 | neutral; keep for uniformity |
| VP9 −15 instead of −14 (medium) | −0.05 ± 0.15 | neutral |
| VP9 veryfast −14 instead of −11 | +0.06 ± 0.12 | unify (neutral) |

### Extended policy: the error gap and the adaptive weight shared (`3abf84a88` + follow-up)

Policy 2 now also carries AV2's two adaptive controls as engine settings:
- **Error gap:** `chroma.gap_slope` 0.083 octave per dB beyond `chroma.gap_pivot`
  10 dB, at most 2/3 octave. This is AV2's 2 qindex per dB, and VP9's 3 per dB is
  about the same.
- **Adaptive weight:** `chroma.weight_adapt` 0.67, the weight taken from the previous
  frame's `MSE_Y / MSE_C`.

They apply where a backend measures that ratio: the gap in AV1, VP9 and AV2, the weight
in VP9 and AV2. H.264, HEVC and VVC measure no ratio, so their streams under policy 2
are the ones measured above.

BD-J (%) of policy 2 with its defaults (−0.67 octave, gap, weight) against each codec's
own settings, same windows and clips as above:

| Codec | fast end | medium | slow end |
|---|---|---|---|
| H.264 | −0.37 | −0.55 | −0.44 |
| HEVC | +0.39 | −0.07 | −0.23 |
| VVC | +0.51 | −0.16 | −0.17 |
| AV1 | −0.35 ± 0.68 | −1.03 ± 0.42 | +0.07 ± 1.02 |
| VP9 | −0.01 ± 0.21 | −0.10 ± 0.24 | −1.04 ± 0.47 |
| AV2 | +1.03 ± 0.74 | −0.06 ± 0.22 | −0.25 ± 0.23 |

The adaptive weight is what VP9 and AV2 needed. Without it (`chroma.weight_adapt` 0)
VP9 scores +0.64 / +0.77 / +1.49 and AV2 +4.92 / +2.91 / +2.77. With the gap and the
weight, every codec sits within noise of its own tuned chroma or better.

AV1 slower (+1.06 with the plain −0.67 policy) is one clip.
`pool_meva_hospital_g301` reads VMAF BD +29.8 % on a flat VMAF curve while its luma
and chroma PSNR both gain 0.2 dB and its VMAF moves −0.4 points. Without that clip,
AV1 slower's mean VMAF BD is about +1 % and its BD-J about +0.2. With the gap
term, AV1 slower is +0.07.

Under policy 2 the codecs' own offsets, noise fades and coarse extras are not read, so
adopting it retires them all; the separate drops above apply only to policy 0.

### Adoption screen (`--unify --stage1-only`, draw 2026-12-01, 16 clips, both chips)

All 18 arms ran stage 1 only. A codec lands where all three of its rungs pass: the score
(dJ + k·dCPU) must be below the +0.3 unification allowance with its 95 % upper bound and
each chip's mean also below it, so that stage 2 is not needed. Stage 1 cost about $4.7
(per-codec plans $0.67 to $1.07). No stage 2 was taken: no other codec could land all
three rungs.

| Codec | fast end | medium | slow end | landed |
|---|---|---|---|---|
| AV1 | −0.58 (upper +0.22) | −1.20 (−0.44) | −1.12 (−0.35) | yes: policy 2, AV1's own offsets retired |
| VP9 | +0.38, fails | −0.42 (+0.22) | −0.42 (+0.43) | no |
| AV2 | +0.83, fails | +0.11 (+0.55) | +0.14 (+0.64) | no |
| H.264 | +0.36, fails | −0.03 (+0.92) | +0.36, fails | no |
| HEVC | +1.03, fails | +0.87, fails | +1.44, fails | no |
| VVC | +0.97, fails | +1.13, fails | +0.68, fails | no |

The free windows did not predict the pool. On the draw's clips, HEVC and VVC are clearly
worse, and both are flagged on `pool_pan_jaad_video_0128` (dJ +9 to +12.5 %). These are
the codecs whose policy has no error gap or adaptive weight: they measure no plane errors,
so they get only the constant ratio. Next for them: measure the plane error ratio in
H.264, HEVC and VVC (one row-subsampled pass per frame, as AV1, VP9 and AV2 already do),
then screen again. VP9 and AV2 fail only at the fast end; H.264 misses at both ends by
+0.06.

## 2. Camera fit: consensus fit, and the still test by translation

A consensus fit (`~/nanocodec-data/scratch/chroma-gm/consensus-fit.patch`, not
landed) tries the zero model and the most common vector of all blocks and of the border
ring, border blocks counted twice. When one explains at least 60 % of the votes it
replaces the trimmed least-squares fit, else least squares stands. It was replayed
offline on the dumped 64x64 fields of 57 clips (30 calls, 16 static, 11 pans), with the
fine field's border columns as the truth (`replay.py`). The border truth fails on JAAD
and BDD pans: a static overlay or bonnet at the edge reads still while the camera moves.
For the same reason, a border prior alone wrongly calls `pool_pan_jaad_video_0194`
still in 95 % of frames.

| fit | static: still frames called still | calls: same | 0194 called still |
|---|---|---|---|
| least squares, corner peak (shipped) | 87 % | 10 % | 0 % |
| least squares, translation | 96 % | 23 % | 12 % |
| consensus ≥ 0.6, corner peak | 96 % | 21 % | 12 % |

The zero-vector share in frames whose edges are still is 0.99 (median) on static
clips, 0.45 on calls (the person), 0.43 on pans with a static overlay. A call's
background and a dashcam's overlay cannot be told apart from the field alone.

J (`analysis.global_fit` 1, 20 clips: 7 pans, 6 static, 7 calls; AV1 / H.264 medium):
+0.09 / +0.25 % (worst clip +1.6 / +4.1 on a call). It does not improve the front, so it
was not landed. The still test by translation, with `decision.noise_skip` 2:
−0.04 / −0.08 % against the corner peak (calls −0.1 / −0.3, `vc1k` darklight −1.4 /
−1.8, 0194 0.00 on both). It lands default off as
`decision.noise_skip_still_translation`, to go with any noise-skip screen.
