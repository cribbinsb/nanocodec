# Periodic-key cap study: where the bits go, oracle bounds, causal attempts (2026-11-27)

Owner request (2026-11-27, after landing the stillness-adaptive periodic-key cap e0b983f17):
"continue to investigate how to improve the loss from the 'gemini cap' ... set up a detailed
study to look at where the bits go in some failure case, if there is any oracular improvement,
and how to potentially get towards it if so."

Base: main with the cap (`rate.key_cap_buffer` 0.4 lifted by `fixed_camera(still_share)` to
`rate.key_cap_buffer_still` 1.0) against cap 1.0 at the same build. All runs on the build box;
no pool screens. Branch `feature/midkey-study` (study patches: CU bit trace, `persist.reuse_keys` 3, `rate.key_cap_inherit_*`; not landed); scripts and outputs in
`~/nanocodec-data/scratch/midkey-opus/` (scratch, not kept): `loop.py` / `tab.py` (fast loop),
`study.py` / `srep.py` (bits by class), `oracle_a.py`, `intra.py` / `irep.py`.

## 0. Summary

- **Where the loss is.** Two failure types.
  - **A, a fixed camera with a moving foreground** (pedestrians, FourPeople). The loss sits in the
    static background. The uncapped key codes it about 10 QP finer (the reuse offsets). The
    capped key is bound by the buffer, so it drops those offsets. Later P frames re-spend
    1.3x the saved static bits and recover only part of the quality: static −0.85 dB
    (FourPeople) and −2.5 dB (pedestrians) for the whole GOP.
  - **B, scenes whose key is inherited** (chad, otw_homes, drone, bus). Camera motion is
    about 0, and the frames' temporal/spatial complexity ratio is low (0.03–0.07). The cap
    cuts the key's moving-class bits by about 10 KB. P frames spend 2–2.4x that back, and
    quality is still −0.2..−0.3 dB in every class.
- **Oracle (a), the best key size per clip,** recovers the whole loss. HEVC goes from +1.97 / +1.10
  (losers / random, BD vs cap 1.0) to −0.40 / −0.01. The best size is 1.0 on every clip except
  type A (pedestrians, FourPeople, crowd_pp22), where 0.3 is neutral to better.
- **Main finding.** On these 14 clips the cap binds only where the key is inherited. Where the
  scene changes a lot (ratio 0.14–0.26), the key is the same size at cap 0.4 and 1.0. Where it
  binds, every byte it removes costs GOP quality. The one free case is type A.
- **Causal attempts.**
  - Keeping the long-still cells' offsets on a capped key (`persist.reuse_keys` 3) helps type A
    but loses on all-static clips. Overall +0.3 %; rejected.
  - Lifting the cap with the inheritance ratio (`rate.key_cap_inherit_*`, branch only, off)
    recovers most of the loss (HEVC +0.06 / +0.27, AV1 −0.28 / +0.01). It does so only by
    giving back the key size (0.98–1.01x uncapped).
  - No key-size or allocation rule gives smaller keys at no loss on these clips.
- **The remaining lever is a cheaper key at equal quality.**
  - The best references' intra keys are 5–10 % cheaper than our medium key (x264/x265
    veryslow), and 5–19 % for AV1 (SVT-AV1 presets 8 and 4).
  - Our own slowest settings recover 1–4 % of that.
  - That could roughly halve the cap's loss on AV1, not close it.

## 1. Setup

- **Clips.** Losers: external_pedestrians 540p ("ped"), otw_homes_00004, chad_1_093 720p,
  FourPeople 480p ("fp"), meva_bus_g506, static_chirla camera 7, crowd_pp22_027,
  meva_hospital_g301 (control: neutral to the cap). Random: six pool clips drawn by seed
  (crowd_mot20_04, drone_rounda c001, uvg_traffic 720p, mot20_03, lowlight_bdd_still,
  pan_bdd). The loser and random averages are reported apart. The random set predicts the
  pool's direction, but this loop has no VMAF: it reads the cap about 1 % more pessimistically
  than the pool's J did.
- **Conditions.** `nceval.fairness.own_conditions` CBR (strict buffer), the `nceval.rate_ladder`
  rungs, keys every 150, 600 frames (FourPeople 300), medium. BD-rate is the mean of
  PSNR-YUV BD and MS-SSIM BD (every 4th frame).
- **Bits by class** (`study.py`). A debug CABAC trace prints each HEVC CU's bits and residual
  bits (`NC_CU_TRACE`, study patch). Discarded re-codes are dropped by matching frame sizes.
  The 16x16 luma blocks of the analysed GOP (f150–299) are classed by how long they stay
  within noise of the key's source: static means the whole GOP, partial 15–148 frames,
  moving under 15. Arms:
  - `big`: cap 1.0 with `persist.reuse_keys` 2 (the old key);
  - `nocap`: cap 1.0 with main medium's `reuse_keys` 0;
  - `cap`: main.

## 2. Where the bits go (HEVC medium, key at f150)

Pedestrians, 296 kbps. Classes: static 20 %, partial 26 %, moving 54 %. Values per frame
segment: kB, residual share, mean QpY, skip share, PSNR-Y.

| segment | big: static | big: moving | cap: static | cap: moving |
|---|---|---|---|---|
| key | 3.4 kB, QpY 27.6, 40.00 dB | 12.4 kB, QpY 36.7, 32.69 dB | 1.2 kB, QpY 36.9, 35.45 dB | 8.4 kB, QpY 38.5, 31.29 dB |
| f+1 | 0.0 kB, 39.97 | 0.7 kB, 31.04 | 0.7 kB at QpY 33, 36.36 | 1.2 kB, 30.27 |
| f+15..40 | 0.2 kB, 39.67 | 29.2 kB, 29.73 | 0.8 kB, 36.99 | 29.5 kB, 29.55 |
| f+90..150 | 0.4 kB, 39.65 | 64.1 kB, 30.70 | 0.5 kB, 37.45 | 68.5 kB, 30.93 |

Keys: big 27.9 KB, nocap 16.6, cap 14.6 (frame QP 37–38 in all three). GOP sums, cap against big:

| class | key kB | P-frame kB | GOP-mean PSNR |
|---|---|---|---|
| static | −2.2 | +1.5 | −2.47 dB |
| partial | −7.0 | +4.1 | −1.20 dB |
| moving | −4.0 | +8.2 | +0.09 dB |

FourPeople, 272 kbps. Classes: static 48 %, partial 17 %, moving 35 %. Keys: big 19.3 KB,
cap 13.1 KB. Static: key −2.9 kB, P frames +3.7 kB, −0.85 dB over the GOP. The capped key's
static blocks sit at 37.4 dB, against 40.8 dB in the big key. They are refined at f+1 (2.0 kB at
QpY 30) and again around f+15..40, and they end the GOP 0.6 dB under the big key.

**The two-stage tax**, directly: re-coding a static block's detail in P frames costs 0.7x
(pedestrians) to 1.3x (FourPeople) the bits it cost in the key, and buys back only a fraction of
its quality. The static blocks are cheap to keep in the key: 3.4 kB of a 224 kB GOP on
pedestrians, 7 kB of 162 kB on FourPeople.

**Type B** (otw_homes 500 kbps: static 3 %, partial 37 %, moving 60 %; chad 500 kbps: 9 / 12 /
79 %):
- otw_homes: key 51.2 → 39.1 KB. Moving class −10.2 kB in the key, P frames +24.1 kB (the GOP
  overshoots 295 → 315 kB), −0.17 dB.
- chad: key 33.9 → 23.5 KB, −0.2..−0.3 dB in every class.
- Camera motion is 0.00 on both. The key content is inherited through motion compensation,
  which co-located classes cannot see.

Control (hospital, 98 % static): the capped key is not smaller (20.0 vs 17.2 KB), and the GOP
totals differ (74 vs 91 kB), so this is a rate-window effect, not a cap effect.

## 3. Oracle (a): best key size per clip

Flat cap sweep 0.3 / 0.4 / 0.5 / 0.6 / 0.8 / 1.0 (`rate.key_cap_buffer` = `_still`), main defaults.
BD % vs cap 1.0, losers / random:

| codec | stillness cap | per-clip best |
|---|---|---|
| HEVC | +1.97 / +1.10 | −0.40 / −0.01 |
| H.264 | +1.42 / +1.13 | −0.88 / −0.07 |
| AV1 | +1.34 / +0.26 | −0.41 / −0.11 |

Best size per clip:
- **1.0 (the old size):** drone (the cap +4.5 % HEVC), bus, chad (+4.4), otw_homes (+6.2), uvg_traffic,
  both mot20 crowds, and the static clips chirla and hospital (0.3 costs +15..+27 %; the
  stillness lift already saves them).
- **0.3:** pedestrians (HEVC −2.1, H.264 −3.1), FourPeople (−0.3 / −1.7) and crowd_pp22 (−0.6 / −1.1).
  In medium (`reuse_keys` 0) the key's extra bits there go to people who are overwritten within
  frames.

## 4. Signals and the inheritance rule

Each signal is averaged over the 149 inter frames before each periodic key. Values below are
HEVC; H.264 and AV1 read the same.

| clip | wants | still share | fixed_camera | camera motion | temporal/spatial |
|---|---|---|---|---|---|
| crowd_pp22 | small | 0.65 | 0.00 | 0.10 | 0.125 |
| pedestrians | small | 0.79 | 0.00 | 0.03 | 0.071 |
| FourPeople | small | 0.81 | 0.05 | 0.07 | 0.069 |
| chad | 1.0 | 0.78 | 0.00 | 0.00 | 0.048 |
| otw_homes | 1.0 | 0.85 | 0.26 | 0.00 | 0.039 |
| drone c001 | 1.0 | 0.88 | 0.38 | 0.00 | 0.067 |
| meva_bus | 1.0 | 0.92 | 0.62 | 0.01 | 0.032 |
| mot20_04 / mot20_03 | 1.0 | 0.31 / 0.48 | 0 | 0.46 / 0.61 | 0.153 / 0.140 |
| uvg_traffic / pan / lowlight | 1.0 | 0.26–0.67 | 0 | 0.9–3.0 | 0.11–0.26 |
| chirla / hospital | 1.0 | 0.99 | 0.94 | 0.00 | 0.021 |

- **Signals that fail.**
  - Camera motion does not separate the groups.
  - The cap's own `fixed_camera` lift reaches only the fully static clips.
  - Still share overlaps between the groups.
  - The previous GOP's P/key bytes is a weaker form of the complexity ratio.
- **Best signal: the temporal/spatial complexity ratio** (rate control's own complexity hints).
  It orders the cap's loss: the clips it hurts most are those whose P frames are cheapest
  relative to intra. No threshold puts pedestrians and FourPeople (0.07) apart from chad and drone
  (0.048–0.067).

**Rule tested:** the cap lifts towards `key_cap_buffer_still` as the ratio falls, from `_from` down
to `_full`, taking the larger of this lift and the stillness lift (`rate.key_cap_inherit_from`,
`rate.key_cap_inherit_full`; branch only, off).

| codec | cap | iA 0.15→0.05 | iB 0.10→0.04 | iC 0.20→0.06 |
|---|---|---|---|---|
| H.264 | +1.42 / +1.13 | +0.44 / +0.72 | +0.40 / +1.00 | +0.35 / +0.53 |
| HEVC | +1.97 / +1.10 | +0.22 / +0.47 | +0.25 / +0.86 | +0.06 / +0.27 |
| AV1 | +1.34 / +0.26 | −0.34 / −0.07 | −0.24 / +0.15 | −0.28 / +0.01 |
| VP9 | +1.69 / +0.78 | +0.58 / +0.24 | +0.45 / +0.70 | +0.52 / +0.14 |
| VVC | +3.62 / +1.22 | +0.38 / +0.59 | +0.77 / +1.19 | +0.06 / +0.39 |

Mean periodic key against cap 1.0 (all clips and rates): cap 0.73–0.79x, iC 0.98–1.01x. The rule
recovers the loss by restoring the size; FourPeople under iC is identical to cap 1.0.

## 5. Main finding

On these 14 clips the cap's key saving and its quality loss are the same thing.
- **Where the scene changes a lot** (ratio 0.11–0.26), keys are the same size at cap 0.4 and 1.0:
  the cap does not bind, and saves nothing.
- **Where it binds** (ratio ≤ 0.07), the key is inherited. Every byte removed comes back as more P
  bits, with lower quality, for the rest of the GOP.
- **The only free case** is a fixed camera with large moving foregrounds (type A, in medium with
  `reuse_keys` 0). There the cut bits would have gone to foreground that is overwritten within
  frames.

Smaller keys at no loss therefore need a cheaper key at equal quality, not another size or
allocation rule.

## 6. Causal attempt: keep long-still offsets on a capped key

`persist.reuse_keys` 3 keeps a key cell's reuse offset only if the cell has been still for at
least `persist.reuse_keys_run` frames. 64x64 grid (HEVC CTB groups), stillness cap, BD % vs the
cap, losers / random:

| codec | r150 | r60 | r30 |
|---|---|---|---|
| H.264 | +0.99 / +0.12 | +0.59 / +0.35 | +0.20 / +0.29 |
| HEVC | +0.28 / −0.07 | +0.29 / −0.14 | +0.75 / −0.19 |
| AV1 | +0.29 / −0.08 | +0.32 / −0.01 | +0.27 / −0.03 |
| VP9 | +0.92 / +0.26 | +1.05 / +0.38 | +0.72 / +0.30 |
| VVC | −0.27 / +0.37 | −0.48 / +0.25 | −0.26 / +0.43 |

- **Where it helps:** type A (pedestrians HEVC −0.9, H.264 −2.6; FourPeople −0.2..−0.4).
- **Where it loses:** clips that are almost all long-still (chirla HEVC +4.5, H.264 +10.8;
  hospital HEVC +1.7). A bound key keeps every offset, so its frame QP rises to pay for them.
  This is the `reuse_keys` 1 failure recorded in `ReuseTerm::key_cells`.
- Rejected.

Earlier, finer quantizer grids alone did not help either: HEVC 16x16 quantization groups cost
+1.2 % by themselves, and AV1 `av1.segment_qp` costs +2.1 % (ledger rows of 2026-11-27).

## 7. Intra headroom bound

Each clip's periodic key frame is coded alone at a QP sweep. BD-rate % vs our medium key,
PSNR-YUV / MS-SSIM; negative means fewer bytes at equal quality. References: x264/x265 with
`-tune psnr`, SVT-AV1 at its defaults. Clips: chad, otw_homes, drone, bus, pedestrians.

| codec | ours slowest | ours maxed key RD | reference medium / fast | reference slow |
|---|---|---|---|---|
| H.264 | −0.8..−3.9 / −1.6..−5.9 | = slowest | x264 medium −0.8..−4.7 / −2.7..−10.0 | x264 veryslow −2.7..−8.0 / −3.9..−12.4 |
| HEVC | −1.4..−3.9 / −1.6..−3.8 | = slowest | x265 medium −2.1..−6.0 / −1.1..−4.7 | x265 veryslow −4.6..−9.2 / −3.4..−6.9 |
| AV1 | −1.6..−2.7 / −1.2..−2.1 | −1.8..−3.4 / −1.3..−2.6 | SVT preset 8 −4.7..−12.2 / −4.0..−12.3 | SVT preset 4 −8.1..−19.0 / −7.1..−18.9 |

- **Size of the lever.** The best references' keys are 5–10 % cheaper (H.264, HEVC) and 5–19 %
  cheaper (AV1) than our medium key at equal quality; our slowest settings reach 1–4 %. A key at
  the references' efficiency would cut the keys by roughly 5–12 % at equal quality, against the
  cap's 21–27 %. On the inherited clips it would recover part of the cap's loss, most on AV1.
- **Where to look.**
  - AV1: SVT's intra toolset (filter intra, CfL, palette, smooth and Paeth, intra edge
    filtering, wider partition search).
  - H.264: x264 veryslow's MS-SSIM margin (4–12 %) suggests intra mode and partition RDO
    plus trellis.

## 8. Ledger rows

`python3 -m nceval.levers ideas search key` (2026-11-27):
- `midkey-fast-loop-clip-loop-on-build-box` (tool);
- `gemini-stillness-adaptive-periodic-key-cap-in-the-fast-loop`;
- `stillness-adaptive-periodic-key-cap-as-engine-default` (adopted, owner);
- `keep-long-still-reuse-offsets-on-a-capped-periodic-key` (rejected);
- `per-clip-oracle-periodic-key-cap-size` (held: oracle bound);
- `periodic-key-cap-lifted-by-inheritance-temporal-spatial-complexity-ratio` (held: recovers the
  loss only by restoring the key size);
- `av1-segment-id-block-qp-for-post-key-refinement` and
  `hevc-16x16-quantization-groups-for-post-key-refinement` (rejected);
- `key-quality-match-off-for-periodic-keys` and
  `reuse-offsets-kept-on-bound-keys-plus-cap-0-6` (rejected).

Not done (coordinator, 2026-11-27): oracles (b), per-block QP from future persistence inside the
capped key, and (c), perfect post-key refinement. Type A, the only place they could help, is a
narrow case.
