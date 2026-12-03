# Filter-search effort by usage (2026-11-21)

**Question (owner, "nice, let's do it").** The loop-filter parameter searches cost 4-18 %
of the `medium` encodes (`docs/analysis/unused-tools-2026-11-21.md`, ceiling table), and most
searched units end with the filter off. Can a per-unit controller skip the searches whose
outcome is predictable?

## Mechanism

- **Counters** (`nc_encoder::OutcomeTracker`, `nanocodec encode --filter-stats FILE`): per
  picture and frame role, the searched units by outcome, and, under `"given"`, the
  `[units, off, unchanged]` of the searched units by their own history (off at their last
  1 / 2 / 4 searches, on, unchanged at the last 1 / 2) and content (quiet: at least
  `QUIET_SHARE` 75 % of the unit's area coded as skip). Since 8f4edcbd9, AV1 and AV2 CDEF
  count only filter blocks with a coded 8x8 unit as searched (the others cost nothing).
- **Gate** (`nc_encoder::UsageGate`, `filter_effort.rs`; params `filter.usage_*`): on
  inter frames (non-base only unless `filter.usage_base` 1), a CTB with a skip share of at
  least `filter.usage_quiet_share` (0: off) keeps SAO / ALF off without statistics,
  (`filter.usage_off_runs`, an extra off-run condition, was never shipped: removed 2026-12-03); every CTB is
  searched once per `filter.usage_refresh` frames (staggered by CTB index) and on keys.
  The engine decides per frame (`FilterEffort::usage`, `FrameContext::filter_effort`); HEVC SAO and
  VVC SAO + ALF merge its mask with their own all-skip rules (`merge_skips`). Default off:
  `preset_identity` 369/369. Conformance with the gate forced on (quiet 0.5, refresh 4,
  base 1): HEVC and VVC 82/82 bit-exact in every decoder.

## Predictability (step 1)

Each codec's `medium`, CBR 600, 120 frames, 720p, one clip per class (bodycam_bc1,
crowd_mot17_09, lowlight_city_night, pan_jaad_0223, static_cam22), base and non-base frames.
"Searched" = units with work; P(x | c) over searched units with a history.

| codec: tool | clip | searched | P(off) | off last: share, P(off) | off last 2 | quiet: share, P(off) | P(off \| on last) | unchanged last: share, P(unch.) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| AV1 CDEF | bodycam | 67 % | 30 % | 30 %, 41 % | 12 %, 44 % | 21 %, 39 % | 25 % | 37 %, 63 % |
| AV1 CDEF | crowd | 43 % | 7 % | 7 %, 33 % | 2 %, 49 % | 22 %, 10 % | 5 % | 78 %, 91 % |
| AV1 CDEF | lowlight | 31 % | 39 % | 38 %, 60 % | 22 %, 68 % | 37 %, 35 % | 26 % | 33 %, 81 % |
| AV1 CDEF | pan | 39 % | 27 % | 27 %, 39 % | 10 %, 42 % | 45 %, 34 % | 23 % | 34 %, 72 % |
| AV1 CDEF | static | 27 % | 25 % | 24 %, 64 % | 15 %, 71 % | 32 %, 23 % | 13 % | 52 %, 89 % |
| AV2 CDEF | bodycam | 50 % | 0 % | - | - | 23 %, 0 % | 0 % | 17 %, 35 % |
| AV2 CDEF | crowd | 40 % | 0 % | 0 % | - | 28 %, 0 % | 0 % | 19 %, 27 % |
| AV2 CDEF | lowlight | 26 % | 2 % | 2 %, 6 % | 0 % | 42 %, 2 % | 2 % | 8 %, 16 % |
| AV2 CDEF | pan | 30 % | 0 % | 0 % | - | 47 %, 0 % | 0 % | 14 %, 42 % |
| AV2 CDEF | static | 25 % | 1 % | 1 %, 0 % | - | 38 %, 1 % | 1 % | 15 %, 24 % |
| HEVC SAO | bodycam | 78 % | 83 % | 82 %, 87 % | 70 %, 87 % | 18 %, 92 % | 67 % | 2 %, 28 % |
| HEVC SAO | crowd | 47 % | 68 % | 67 %, 66 % | 43 %, 70 % | 20 %, 85 % | 72 % | 2 %, 26 % |
| HEVC SAO | lowlight | 30 % | 57 % | 55 %, 58 % | 31 %, 60 % | 41 %, 74 % | 56 % | 2 %, 17 % |
| HEVC SAO | pan | 46 % | 58 % | 57 %, 58 % | 33 %, 58 % | 47 %, 76 % | 59 % | 4 %, 34 % |
| HEVC SAO | static | 28 % | 55 % | 53 %, 60 % | 31 %, 66 % | 31 %, 74 % | 48 % | 7 %, 37 % |
| VVC ALF | bodycam | 74 % | 68 % | 67 %, 57 % | 38 %, 51 % | 15 %, 76 % | 91 % | 1 %, 0 % |
| VVC ALF | crowd | 40 % | 52 % | 51 %, 29 % | 14 %, 43 % | 15 %, 64 % | 77 % | 6 %, 30 % |
| VVC ALF | lowlight | 31 % | 69 % | 68 %, 67 % | 45 %, 62 % | 33 %, 87 % | 74 % | 0 % |
| VVC ALF | pan | 47 % | 77 % | 76 %, 74 % | 55 %, 73 % | 40 %, 94 % | 85 % | - |
| VVC ALF | static | 27 % | 69 % | 67 %, 62 % | 40 %, 60 % | 28 %, 86 % | 83 % | 0 % |
| VVC SAO | bodycam | 81 % | 94 % | 93 %, 96 % | 88 %, 96 % | 15 %, 98 % | 71 % | 1 %, 45 % |
| VVC SAO | crowd | 48 % | 90 % | 88 %, 89 % | 78 %, 88 % | 17 %, 98 % | 95 % | - |
| VVC SAO | lowlight | 33 % | 67 % | 66 %, 67 % | 43 %, 68 % | 35 %, 88 % | 68 % | 1 %, 21 % |
| VVC SAO | pan | 48 % | 75 % | 73 %, 72 % | 52 %, 74 % | 41 %, 92 % | 81 % | 1 %, 36 % |
| VVC SAO | static | 29 % | 72 % | 71 %, 71 % | 49 %, 74 % | 30 %, 91 % | 76 % | 2 %, 27 % |

Readings:
- **The CDEF ceilings were mostly empty blocks.** 50-75 % of AV1/AV2 filter blocks have no
  coded 8x8 unit and cost the search nothing; the earlier counters counted them as
  "searched, off". Among blocks with work, AV2 CDEF ends off in 0-2 % (its strength sets
  always include a filtering one for them) and keeps the previous set in 8-19 %, which its
  history predicts at 16-42 %: no controller saving. AV1 CDEF ends off in 7-39 %; its
  history predicts off at 33-64 %, and quiet blocks are mostly on (P(off) 10-39 %); a block
  predicted on must still be filtered (only the gain sum is saved). Both killed (realistic
  saving under 1 % of the encode at a 40-60 % miss rate).
- **History predicts little for SAO / ALF**: P(off | off last) is within a few points of
  P(off), and P(off | on last) is about as high. **Content does**: quiet CTBs end off in
  74-92 % (HEVC SAO), 88-98 % (VVC SAO), 64-94 % (VVC ALF), and are 15-47 % of the searched
  CTBs. Realistic saving before misses = search share x quiet share: HEVC SAO 0.8-1.9 %,
  VVC ALF 0.7-3.7 %, VVC SAO 0.3-0.8 % of the whole encode (x86 callgrind shares).

## Adoption

Stage 1 (`nceval.quick`, quality J without a CPU term; draw 2026-11-21) and whole-encode
cycles (`tools/dev/aws_cpu_ab.py`, 5 rounds, Graviton3 / Graviton4 / Zen 5; 720p CBR 600).
"q0.75": `filter.usage_quiet_share` 0.75 on non-base frames; "b": base frames too
(`filter.usage_base` 1); refresh 8, no off-run condition.

| codec preset: setting | L1 J | probe J | cycles G3 / G4 / Z5 | verdict |
|---|---:|---:|---|---|
| HEVC medium: q0.75 | +0.00 [-0.11, +0.12] | -0.05 | -0.34 / -0.48 / -0.36 % | train: PASS, landed |
| HEVC medium: q0.75 b | +0.32 [-0.10, +0.81] | -0.16 | -0.47 / -0.41 / -0.67 % | not queued (L1) |
| HEVC medium: q0.5 b | +0.45 [+0.06, +0.89] | +0.48 | -1.12 / -1.16 / -1.56 % | rejected (quality) |
| VVC medium: q0.75 | -0.16 [-0.33, +0.00] | +0.02 | -0.84 / -0.77 / -0.72 % | train: PASS, landed |
| VVC medium: q0.6 | +0.11 [-0.16, +0.37] | -0.21 | -1.04 / -1.00 / -0.70 % | not queued (q0.75 better on L1) |
| VVC medium: q0.75 b | -0.11 [-0.50, +0.29] | +0.24 | -1.57 / -1.67 / -1.17 % | not queued (probe) |
| VVC medium: q0.5 b | +0.18 [-0.17, +0.57] | +0.77 | -2.64 / -2.91 / -1.88 % | KILL (probe) |
| VVC fast: q0.75 | -0.31 [-0.57, -0.04] | -0.37 | -1.70 / -1.73 / -1.40 % | train: PASS, the alternative below won |
| VVC fast: q0.75 b | +0.32 [+0.08, +0.58] | -0.24 | -2.32 / -2.43 / -1.56 % | train: PASS (better net J), landed |
| VVC faster: q0.75 b | -0.02 [-0.30, +0.25] | +0.48 | -0.55 / -0.09 / -0.18 % | rejected (probe, tiny saving) |
| VVC faster: ALF on + q0.75 b | -4.65 [-5.99, -3.30] | -4.83 | +24.7 / +24.9 / +18.3 % | rejected (CPU, k 0.6) |
| VVC faster: cheap ALF + q0.5 b | (cloud failure) | | +18.1 / +18.9 / +13.3 % | rejected (CPU) |
| HEVC fast: q0.75 b | +0.34 [+0.07, +0.62] | +0.09 | -0.33 / -0.31 / -0.38 % | rejected |
| HEVC faster: q0.75 b | +0.18 [-0.07, +0.41] | -0.09 | -0.56 / -0.66 / -0.45 % | rejected (J_k about 0) |

nceval.train (base 1cb80965c, draw 2026-11-21; L3 n 108 single-point at the rung's k, final
check n 34, 600 f, keys every 10 s):

| codec preset (k): change | L3 J | final check J |
|---|---:|---:|
| VVC medium (0.1): q0.75 | -0.05 [-0.16, +0.05] BETTER | -0.24 [-0.37, -0.02] BETTER |
| HEVC medium (0.1): q0.75 | -0.17 [-0.44, +0.09] BETTER | -0.01 [-0.15, +0.19] AMBIGUOUS |
| VVC fast (0.6): q0.75 b | -1.64 [-1.92, -1.36] BETTER | -0.05 [-0.17, +0.08] BETTER |
| VVC fast (0.6): q0.75 | -0.98 [-1.47, -0.50] BETTER | -0.05 [-0.25, +0.15] BETTER |
| HEVC slower, now veryslow (0): `hevc.sao_skip_unchanged` 1 | -0.18 [-0.45, +0.08] BETTER | -0.01 [-0.29, +0.27] AMBIGUOUS |

HEVC slower's `sao_skip_unchanged` (left by the unused-tools agent; that rung was renamed
veryslow on 2026-11-21 by preset-ladder, and the new slower already sets it) is the existing
all-skip rule, not the gate: whole encode -3.52 / -3.47 / -3.67 % (G3 / G4 / Z5).

**Every codec and preset:**
- HEVC: medium q0.75 (landed); veryslow `sao_skip_unchanged` 1 (landed); fast and faster
  rejected (above); slow, slower and veryslow pin the gate at 0, not screened: slow is
  medium plus the RD search at k 0.1, where medium gained -0.2 % J at -0.4 % CPU; slower
  and veryslow are at k 0, where the CPU does not count and medium's quality effect was
  -0.17..-0.01 %. Candidates for a later train round, not a priority.
- VVC: medium q0.75 and fast q0.75 b (landed); faster rejected, its ALF stays off (the gate
  does not make ALF affordable there); slow and slower pin 0 (k 0.1 / 0: CPU barely counts,
  and the gate's quality effect at medium is within -0.24..+0.02 %).
- AV1, AV2: CDEF controller killed on predictability (above); no change.
- H.264, VP9: no searched loop-filter parameters per unit (deblocking only; VP9's frame
  filter level is one value per frame), nothing for the gate to skip.

**Why the realistic saving came in below the step-1 estimate:** step 1 estimated 0.8-1.9 %
(HEVC) and 1-4.5 % (VVC) from callgrind shares on 5 clips with every frame gated; the
landed medium settings gate non-base frames only (3 of 4) at the stricter q0.75, and the
cycles above are on the CPU A/B's quick clips. Measured: 0.4 % (HEVC medium), 0.8 % (VVC
medium), 1.6-2.4 % (VVC fast, base frames included).
