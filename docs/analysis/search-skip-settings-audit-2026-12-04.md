# Search and skip settings across codecs and presets (audit, 2026-12-04)

The motion search (`analysis.*`) and the skip, static and sub-sample gates (`decision.*`) are
shared engine mechanisms. This audit lays the effective value of each one side by side at every
shipped single-layer rung of every codec. It finds the values that differ between codecs at the
same rung, or that break monotonicity along a codec's ladder, and the reason each file gives.
Layered files (`l2-*`, `l3-*`) are left out.

**How the values were resolved:** engine default, then the codec's `DEFAULT_PARAMS` (`nanocodec
params --codec C`, build 044698cca), then `presets/slowest.toml` on a codec's slowest rung, then
the preset file. A `nonbase.` value that is not set takes the base value. The only parameter
change on `main` since then (dfb8bfb25) deletes `decision.early_skip_quantizer_zone`, which
was 1 everywhere.

**Legend:** `*` the preset file pins it; `^` slowest.toml; `c` codec `DEFAULT_PARAMS`; `b`
(nonbase tables) the base value; no tag, the engine default. `!` differs from the value most
codecs take at that rung; `~` the codec's ladder reverses direction there (non-monotone).
A table appears only where some value differs.

## The largest unexplained differences (biggest expected effect first)

"Reason" is what the preset or DEFAULT_PARAMS comment says. A measured codec reason is a
syntax or tool difference; "tuned here" is a screen on that codec only; "none" means no comment
or "not screened on this rung". Prior evidence is from `nceval.levers ideas`.

| # | setting | where it differs | reason given | prior evidence |
|---|---|---|---|---|
| 1 | full-pel window: `analysis.window_half_width` 2 (vf) / 3 (faster, fast), `nonbase.analysis.window_half_width` 1, `analysis.hme_range_x` 8 (vf) | H.264 vf/faster/fast narrow; VP9 vf takes nonbase 1 and HME 8 but base 4; AV1 vf/faster, HEVC faster/fast, VVC faster, AV2 faster, VP9 faster all at 4/4/16 | tuned here (H.264 nceval.train 2026-11-22) | AV1 vf window 2 alone 2026-11-25 (old build): J +0.50 %, instr x0.978; VVC faster nonbase 1 was left out of a 2026-11-21 bundle (lowlight/pan) |
| 2 | `analysis.zero_gate_cell` | 64 at H.264 vf/faster, HEVC faster/fast/**slow**, VP9 faster/fast; 32 at AV1 and AV2 faster/fast; 0 at VVC throughout, **VP9 vf**, **H.264 fast**; non-monotone in VP9 (0/64/64/0), H.264 (64/64/0) and HEVC (64/64/0/64/0) | none: "not screened on this rung" at H.264, HEVC fast end, VP9; AV1/AV2 32 tuned here; HEVC slow 64 measured | the 2026-12-03 uniform screen is VOID (source-analysis path); H.264 vf 0: score +0.36 (keeps 64) |
| 3 | `decision.static_zero_vector` | on at H.264 vf, VP9 vf/faster, HEVC **fast**; off at HEVC **faster** (non-monotone), AV1, VVC, AV2 (AV2 fast pinned 0 after it landed on) | tuned here per rung (2026-11-21), several "weak at L1" | HEVC faster rejected 2026-11-21 (pool L1 +0.00); overlaps agent (b)'s static-cell bypass |
| 4 | `decision.codec_fullpel_probe` | off at H.264 vf/faster and HEVC faster; on at AV1 vf/faster, VVC faster, AV2 faster, VP9 vf/faster | H.264: "the Default's speed levers before its quality set (2026-11-10), pinned"; HEVC faster tuned here | AV1 faster off 2026-11-11 J +4.1 % (stale); AV2 faster light frames off 2026-11-21 J -0.22 [-0.58, +0.17] |
| 5 | `decision.refine_cheap_vector` | off at H.264 vf/faster, HEVC faster, AV1 **vf**, VVC faster/fast; on at AV1 faster, AV2 faster, VP9 vf/faster | tuned here per codec | VVC fast off 2026-11-10 J -1.5 %; AV1 faster off 2026-11-20 rejected (ceiling guard) |
| 6 | `decision.subpel_quarter_needs_half_move` | on at the fast rungs of H.264, HEVC, VP9 (not fast), VVC; off at AV1 and AV2 everywhere | AV1 uses `adapt.quarter` (an adaptive form of the same cut), AV2 copies AV1; no codec reason | AV1 2026-11-08 rejected (pan guard, old build); walk honours it since 332be8fdb |
| 7 | `decision.subpel_quarter_predict` | 2 at AV1 vf/faster, HEVC faster/fast, AV2 faster; 1 at VP9 vf..fast, VVC faster/fast; 0 at AV1 fast, AV2 fast, H.264 | tuned here per codec | HEVC fast 2 adopted 2026-11-23; AV2 faster inert |
| 8 | `decision.exact_rank_margin` | 1.1 at AV1 vf..fast, 1.5 at HEVC faster, 1.0 (inert) at VVC faster/fast, 0 at AV2, HEVC fast | tuned here | AV2 faster 1.1 rejected 2026-11-19 (static periodic key -0.93 dB) |
| 9 | `decision.max_cheap_vectors` 2 | HEVC faster, VVC faster/fast; 16 elsewhere | tuned here | AV2: lists already ~4 long (inert); AV1 has `av1.near_count` |
| 10 | sub-sample move biases (`subpel_move_bias`, `_nonzero`, `subpel_fractional_bias`) and `skip_no_refine_lambdas` | H.264 1.20/1.07/1.1 and 0.21 (vf 0.105); HEVC 1.1 and 0; VP9 1.1 at vf/faster, `skip_no_refine` 0 at vf..fast; AV1 1.1 at vf only; VVC, AV2 1.0 and 0.25 | codec DEFAULT_PARAMS fitted per codec; VVC 1.1 rejected 2026-11-10 (pan) | none across codecs |

Excluded from testing here, already measured or owned by others:
`decision.early_skip` and `decision.static_skip` (H.264 only; many 2026-12-03/04 screens, being
extended by other work), `analysis.predict` (H.264 medium only, partial adoption 2026-12-03),
the slow-end settings (agent (a)), static-cell search bypass (agent (b)).
The fitted linear shifts (`*_shift_*`) are set only in the H.264, HEVC and VVC `DEFAULT_PARAMS`,
so they act at medium alone; every other rung of those codecs pins them to 0. This is
unexplained, but it is a medium-only question.

## Tests (16-clip instruction fast loops)

`nceval.quick --fast-loop --local`: 16 clips (8 from the fixed hard list, 8 from the 2026-12-04 draw),
CPU = instructions, score = dJ + k x dinstr, with k taken from `front_k.json`. Ranking only, never
an adoption. Builds dfb8bfb25 (and d4ad7f55 for the first batch, same code). W = `window_half_width 2`,
`nonbase.window_half_width 1`, `hme_range_x 8` (H.264 veryfast's values).

| params | rung | dJ % | instr % | score [95 %] | worst clips (score) |
|---|---|---|---|---|---|
| W | AV1 veryfast | +1.45 | -3.16 | -0.36 [-1.33, +0.73] | antare_intruder +5.8, drone_roundabout +2.4 |
| W | AV1 faster | +1.98 | -2.53 | +0.90 [-0.02, +1.86] | antare_intruder +5.3, lowlight_pp22_093 +4.3 |
| W | HEVC faster | +0.97 | -2.56 | +0.19 [-0.63, +1.10] | antare_intruder +4.9, drone_roundabout +2.9 |
| W | HEVC fast | +1.00 | -2.03 | +0.49 [-0.03, +1.13] | antare_intruder +4.0, lowlight_pp22_093 +2.0 |
| W | VP9 faster | +1.59 | -2.28 | +0.95 [+0.17, +1.80] | lowlight_pp22_093 +4.4, antare_intruder +4.3 |
| W | VVC faster | +1.11 | -1.99 | +0.91 [+0.38, +1.50] | antare_intruder +4.0, drone_roundabout +2.5 |
| W | AV2 faster | +1.64 | -2.51 | +1.22 [+0.19, +2.41] | antare_intruder +6.5, lowlight_pp22_093 +5.8 |
| window_half_width 2 | VP9 veryfast | +0.46 | -0.76 | +0.15 [-0.17, +0.47] | pan_jaad_0128 +1.2, lowlight_pp22_093 +1.0 |
| reverse: window 4, nonbase 4, hme_range_x 16 | H.264 veryfast | -0.80 | +3.14 | +0.30 [-0.38, +0.81] | ducks_take_off +1.9, vc1k_outdoor_slowmotion +1.4 |
| reverse: window 4, nonbase 4 | H.264 fast | -0.39 | +1.82 | +0.11 [-0.11, +0.30] | lowlight_bdd_drive +0.8, vc1k_outdoor_slowmotion +0.7 |
| reverse: nonbase 4, hme_range_x 16 | VP9 veryfast | -1.31 | +2.93 | -0.10 [-0.93, +0.45] | vc1k_outdoor_slowmotion +1.1, ducks_take_off +1.1 |
| zero_gate_cell 64 | VVC faster | +0.59 | -1.94 | +0.40 [-0.10, +1.01] | vc1k_indoor_darklight +4.1, static_otw283 +1.4 |
| zero_gate_cell 64 | VP9 veryfast | +0.24 | -1.53 | -0.39 [-0.81, +0.08] | vc1k_indoor_darklight +2.2, lowlight_bdd_drive +0.7 |
| codec_fullpel_probe 0 | AV2 faster | +0.48 | -2.54 | +0.06 [-0.41, +0.50] | meva_hospital_g301 +1.9, antare_intruder +1.5 |
| codec_fullpel_probe 0 | AV1 veryfast | +0.67 | -1.47 | -0.17 [-0.64, +0.34] | meva_hospital_g301 +2.7, antare_intruder +1.2 |
| zero_gate_cell 64 (was 0) | H.264 fast | +0.09 | -1.82 | -0.41 [-0.96, +0.07] | vc1k_indoor_darklight +1.9, pan_jaad_0128 +0.6 |
| zero_gate_cell 0 (was 64) | H.264 faster | -0.24 | +2.37 | +0.44 [-0.05, +1.02] | lowlight_bdd_drive +3.9, pan_jaad_0202 +1.2 |
| zero_gate_cell 32 (was 64) | HEVC faster | -0.25 | +2.26 | +0.45 [+0.03, +0.94] | static_otw283 +3.4, pp22_crowd +1.5 |
| zero_gate_cell 32 (was 64) | HEVC fast | +0.02 | +1.88 | +0.49 [+0.05, +0.95] | static_otw283 +2.5, drone_roundabout +2.4 |
| zero_gate_cell 32 (was 64) | AV1 veryfast | -0.26 | +1.28 | +0.47 [+0.14, +0.85] | lowlight_bdd_drive +2.3, lowlight_pp22_093 +1.7 |
| subpel_quarter_needs_half_move 1 | AV1 veryfast | -0.00 | -0.24 | -0.14 [-0.42, +0.02] | crowd_mot20_04 +0.1 |
| subpel_quarter_needs_half_move 1 | AV1 fast | -0.60 | -0.37 | -0.66 [-1.48, -0.05] | ducks_take_off +0.1 |
| subpel_quarter_predict 2 (was 0) | AV1 fast | 0.00 | 0.00 | 0.00 (streams identical: it acts only where the quarter stage is skipped) | - |
| refine_cheap_vector 1 (was 0) | AV1 veryfast | -0.68 | +5.96 | +2.74 [+2.04, +3.18] | crowd_mot20_04 +4.4, vc1k_indoor_darklight +3.9 |

Stopped by the coordinator (PC load 155) before they finished: AV1 faster and fast at zero_gate_cell 64,
and AV2 faster and fast at subpel_quarter_needs_half_move 1.

**The gate cell finding:** 64 (the superblock average, the value most fast rungs pin) beats both other
values wherever both were tried. Going from 64 to 32 costs +0.45 to +0.49 at HEVC faster and fast and
at AV1 veryfast. Going from 64 to 0 costs +0.44 at H.264 faster, and going from 0 to 64 gains -0.41 at
H.264 fast and -0.39 at VP9 veryfast. VVC faster is the one exception, at +0.40 [-0.10, +1.01]. So 64
across the fast range is the uniform candidate. AV1 and AV2 (32 at faster and fast) still need testing.

**The sub-pel finding:** `subpel_quarter_needs_half_move 1`, the value H.264, HEVC, VP9 and VVC use at
their fast rungs, is neutral at AV1 veryfast and better at AV1 fast (dJ -0.60 % with fewer
instructions). It is the strongest whole-range candidate. AV1 veryfast's `refine_cheap_vector 0` is
justified: 1 costs +2.74.

### Whole-range arms next, in order (expected direction)

Each arm sets one value for every fast rung of the codec and is tested at both ends in one call.

1. AV2 faster and fast: `subpel_quarter_needs_half_move 1` (expected better, as at AV1).
2. AV1 faster (the middle rung) with the same value, then a fresh draw at veryfast and fast to confirm
   (expected neutral to better).
3. AV1 faster and fast: `zero_gate_cell 64` (direction unknown: 32 was tuned there, but 64 beats 32
   at AV1 veryfast and at HEVC).
4. AV2 faster and fast: `zero_gate_cell 64` (same reasoning as AV1).
5. H.264 veryfast and fast: `zero_gate_cell 64`, which only changes fast (expected neutral to better,
   -0.41 measured); then VVC faster and fast at 64 (expected neutral to worse, +0.40 at faster).
6. HEVC faster: `codec_fullpel_probe 1`, which makes faster match fast and every other codec
   (expected: quality better, CPU worse, about neutral).
7. HEVC faster: `max_cheap_vectors 16` and `exact_rank_margin 0`, which make faster match fast
   (expected neutral, so a clean-up).
8. VVC faster and fast: `subpel_quarter_predict 2` with `quarter_needs_half_move` kept on (the value
   HEVC and AV1 take; expected neutral).
9. AV1 faster and fast: `refine_cheap_vector 0`, which matches AV1 veryfast and four other fast rungs
   (expected worse, since 1 was tuned there).

**The window finding:** the narrow window pays at H.264 and is a loss at every other codec tested.
The two directions agree. Narrowing costs +1.0 to +2.0 % J for 2.0 to 2.5 % of instructions at
AV1, HEVC, VP9, VVC and AV2 (worst on antare_intruder, which moves fast), and only AV1 veryfast
is near neutral. Widening H.264 buys 0.4 to 0.8 % J for 1.8 to 3.1 % of instructions, a loss too.
So this difference is measured, not a missed gain. A plausible codec reason, not proven: H.264's
16x16 macroblocks and short vector prediction gain less from a wider full-pel window than the
64x64 and 128x128 codecs do. Nothing changes: H.264 and VP9 veryfast keep their values and the
others keep the engine default. The preset comments should cite these rows.

## Effective values

### analysis.hme_range_x  (engine 16.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 8* | - | 16 ! | 8* | - | - |
| faster | 16 | 16 | 16 | 16 | 16 | 16 |
| fast | 16 | 16 | 16 | 16 | 16 | 16 |
| medium | 16 | 16 | 16 | 16 | 16 | 16 |
| slow | 16 | 16 | 16 | 16 | 16 | 16 |
| slower | 16 | 16 | 16 | 16 | 16 | 16 |
| veryslow | - | 16 | - | - | 16 | - |

### analysis.mixed_motion  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* ! | - | 1 | 1 | - | - |
| faster | 1 | 1 | 1 | 1 | 1 | 1 |
| fast | 1 | 1 | 1 | 1 | 1 | 1 |
| medium | 1 | 1 | 1 | 1 | 1 | 1 |
| slow | 1 | 1 | 1 | 1 | 1 | 1 |
| slower | 1 | 1 | 1 | 1 | 1 | 1 |
| veryslow | - | 1 | - | - | 1 | - |

### analysis.one_position_sad_per_pixel  (engine 0.8333333)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0.833333* | - | 0.833333 | 0.833333 | - | - |
| faster | 0.833333* | 0.833333 | 0.833333 | 0.833333 | 0.833333 | 0.833333 |
| fast | 0.833333* | 0.833333 | 0.833333 | 0.833333 | 0.833333 | 0.833333 |
| medium | 0c ! | 0.833333 | 0.833333 | 0.833333 | 0.833333 | 0.833333 |
| slow | 0c ! | 0.833333 | 0.833333 | 0.833333 | 0.833333 | 0.833333 |
| slower | 0c ! | 0.833333 | 0.833333 | 0* ! | 0.833333 | 0.833333 |
| veryslow | - | 0.833333 | - | - | 0.833333 | - |

### analysis.predict  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0 | 0 | 0 | 0 | 0 |
| fast | 0* | 0 | 0 | 0 | 0 | 0 |
| medium | 1c !~ | 0 | 0 | 0 | 0 | 0 |
| slow | 0* ~ | 0 | 0 | 0 | 0 | 0 |
| slower | 0* | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### analysis.quadrant_min_sad_per_pixel  (engine 3.5)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0* | 0* | - | - |
| faster | 0* | 0* | 0* | 0* | 0c | 0* |
| fast | 0* | 0* | 0* | 0* | 0c | 0* |
| medium | 3.5 | 3.5 | 3.5 | 3.5 | 0c ! | 3.5 |
| slow | 3.5 | 3.5 | 3.5 | 3.5 | 0c ! | 3.5 |
| slower | 3.5 | 3.5 | 3.5 | 3.5 | 0c ! | 3.5 |
| veryslow | - | 3.5 | - | - | 0c | - |

### analysis.skip_hme_sad_per_pixel  (engine 1.5)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.5* | - | 1.5 | 1.5 | - | - |
| faster | 1.5* | 1.5 | 1.5 | 1.5 | 1.5 | 1.5 |
| fast | 1.5* | 1.5 | 1.5 | 1.5 | 1.5 | 1.5 |
| medium | 0c ! | 1.5 | 1.5 | 1.5 | 1.5 | 1.5 |
| slow | 0c ! | 1.5 | 1.5 | 1.5 | 1.5 | 1.5 |
| slower | 0c ! | 1.5 | 1.5 | 0* ! | 1.5 | 1.5 |
| veryslow | - | 1.5 | - | - | 1.5 | - |

### analysis.static_sad_per_pixel  (engine 0.5)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0.5* | - | 0.5 | 0.5 | - | - |
| faster | 0.5* | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |
| fast | 0.5* | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |
| medium | 0c ! | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |
| slow | 0c ! | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |
| slower | 0c ! | 0.5 | 0.5 | 0.5 | 0.5 | 0.5 |
| veryslow | - | 0.5 | - | - | 0.5 | - |

### analysis.window_exit_shift_bias  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.174682c !~ | -0.051831c !~ | 0 ! | 0 ! | -0.051831c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.window_exit_shift_lambda  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.039995c !~ | -0.145617c !~ | 0 ! | 0 ! | -0.145617c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.window_exit_shift_noise  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.077486c !~ | 0.197149c !~ | 0 ! | 0 ! | 0.197149c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.window_exit_shift_nonbase  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.271229c !~ | 0.222294c !~ | 0 ! | 0 ! | 0.222294c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.window_half_width  (engine 4.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 2* ! | - | 4 | 4 | - | - |
| faster | 3* ! | 4 | 4 | 4 | 4 | 4 |
| fast | 3* ! | 4 | 4 | 4 | 4 | 4 |
| medium | 4 | 4 | 4 | 4 | 4 | 4 |
| slow | 4 | 4 | 4 | 4 | 4 | 4 |
| slower | 4 | 4 | 4 | 4 | 4 | 4 |
| veryslow | - | 4 | - | - | 4 | - |

### nonbase.analysis.window_half_width  (engine 4.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1* | - | 4b ! | 1* | - | - |
| faster | 1* ! | 4b | 4b | 4b | 4b | 4b |
| fast | 1* ! | 4b | 4b | 4b | 4b | 4b |
| medium | 4b | 4b | 4b | 4b | 4b | 4b |
| slow | 4* | 4b | 4b | 4b | 4b | 4b |
| slower | 4* | 4b | 4b | 4b | 4b | 4b |
| veryslow | - | 4b | - | - | 4b | - |

### analysis.zero_gate_cell  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 64* | - | 64* | 0 ! | - | - |
| faster | 64* ! | 64* ! | 32* ! | 64* ! | 0 ! | 32* ! |
| fast | 0 ! | 64* ! | 32* ! | 64* !~ | 0 ! | 32* ! |
| medium | 0 | 0 ~ | 0 | 0 ~ | 0 | 0 |
| slow | 0 | 64* !~ | 0 | 0 | 0 | 0 |
| slower | 0 | 0 ~ | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### analysis.zero_gate_shift_bias  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.124463c !~ | -0.0209617c !~ | 0 ! | 0 ! | -0.0209617c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.zero_gate_shift_lambda  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.0871525c !~ | 0.23367c !~ | 0 ! | 0 ! | 0.23367c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.zero_gate_shift_neighbour_mv  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.221902c !~ | -0.061071c !~ | 0 ! | 0 ! | -0.061071c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.zero_gate_shift_noise  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.769533c !~ | -0.521622c !~ | 0 ! | 0 ! | -0.521622c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### analysis.zero_gate_shift_nonbase  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.937521c !~ | 0.749672c !~ | 0 ! | 0 ! | 0.749672c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.codec_fullpel_probe  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* ! | - | 1 | 1 | - | - |
| faster | 0* ! | 0* ! | 1 | 1 | 1 | 1 |
| fast | 1 | 1 | 1 | 1 | 1 | 1 |
| medium | 1 | 1 | 1 | 1 | 1 | 1 |
| slow | 1 | 1 | 1 | 1 | 1 | 1 |
| slower | 1 | 1 | 1 | 1 | 1 | 1 |
| veryslow | - | 1 | - | - | 1 | - |

### decision.codec_fullpel_probe_min_lambdas  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 | - | 0 | 0 | - | - |
| faster | 0 | 0 | 0.0094* ! | 0 | 0 | 0.0094* ! |
| fast | 0 | 0 | 0.0094* !~ | 0 | 0 | 0 |
| medium | 0 | 0 | 0 ~ | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.codec_subpel_seed_lambdas  (engine 0.03)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* ! | - | 0.1* ! | 0.05* ! | - | - |
| faster | 0.1c ! | 0.3* ! | 0.2333* !~ | 0.009689* ! | 0.3* ! | 0.03 ! |
| fast | 0.1c ! | 0c ! | 0.1* !~ | 0c ! | 0.3* ! | 0.03 ! |
| medium | 0.1c ! | 0c ! | 0.03 ! | 0c ! | 0.05c ! | 0.03 ! |
| slow | 0.1c ! | 0c ! | 0.03 ! | 0c ! | 0.05c !~ | 0.03 ! |
| slower | 0.1c ! | 0c ! | 0.03 ! | 0c ! | 0.07408* !~ | 0* ! |
| veryslow | - | 0c | - | - | 0* ~ | - |

### nonbase.decision.codec_subpel_seed_lambdas  (engine 0.03)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0b ! | - | 0.1b ! | 0.05b ! | - | - |
| faster | 0.1b ! | 0.3b ! | 0.2333b !~ | 0.009689b ! | 0.3b ! | 0.1* ! |
| fast | 0.1b ! | 0b ! | 0.1b !~ | 0b ! | 0.3b ! | 0.06701* ! |
| medium | 0.1b ! | 0b ! | 0.03b ! | 0b ! | 0.05b ! | 0.03b ! |
| slow | 0.1b ! | 0b ! | 0.03b ! | 0b ! | 0.05b !~ | 0.03b ! |
| slower | 0.1b ! | 0b ! | 0.03b ! | 0b ! | 0.07408b !~ | 0b ! |
| veryslow | - | 0b | - | - | 0b ~ | - |

### decision.early_skip  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 1* ! | 0 | 0 | 1c ! | 0 |
| fast | 0* | 1* ! | 0 | 0 | 1c ! | 0 |
| medium | 1c ! | 0 | 0 | 0 | 1c ! | 0 |
| slow | 1c !~ | 0 | 0 | 0 | 0* | 0 |
| slower | 0* ~ | 0 | 0 | 0 | 0* | 0 |
| veryslow | - | 0 | - | - | 0* | - |

### decision.exact_finalists  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 2* | - | 0 ! | 2* | - | - |
| faster | 0 | 0 | 0 | 0 | 0 | 0 |
| fast | 0 | 0 | 0 | 0 | 0 | 0 |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.exact_rank_margin  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 | - | 1.1* ! | 0 | - | - |
| faster | 0 ! | 1.5* ! | 1.1* ! | 0 ! | 1* ! | 0 ! |
| fast | 0 | 0 | 1.1* ! | 0 | 1* ! | 0 |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.max_cheap_vectors  (engine 16.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 16 | - | 16 | 16 | - | - |
| faster | 16 | 2* ! | 16 | 16 | 2* ! | 16 |
| fast | 16 | 16 | 16 | 16 | 2* ! | 16 |
| medium | 16 | 16 | 16 | 16 | 16 | 16 |
| slow | 16 | 16 | 16 | 16 | 16 | 16 |
| slower | 16 | 16 | 16 | 16 | 16 | 16 |
| veryslow | - | 16 | - | - | 16 | - |

### decision.refine_cheap_min_lambdas  (engine 0.05)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0c ! | - | 0.05 | 0.05 | - | - |
| faster | 0c ! | 0.05* | 0.05 | 0.05 | 0.05 | 0.05 |
| fast | 0c ! | 0c ! | 0.05 | 0.05 | 0.05 | 0.05 |
| medium | 0c ! | 0c ! | 0.05 | 0.05 | 0.05 | 0.05 |
| slow | 0c ! | 0c ! | 0.05 | 0.05 | 0.05 | 0.05 |
| slower | 0c | 0c | 0.05 ! | 0* | 0.05 ! | 0* |
| veryslow | - | 0c | - | - | 0* | - |

### decision.refine_cheap_vector  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0* | 1 ! | - | - |
| faster | 0* ! | 0* ! | 1 ! | 1 ! | 0* ! | 1 ! |
| fast | 1 | 1 | 1 | 1 | 0* ! | 1 |
| medium | 1 | 1 | 1 | 1 | 1 | 1 |
| slow | 1 | 1 | 1 | 1 | 1 | 1 |
| slower | 1 | 1 | 1 | 1 | 1 | 1 |
| veryslow | - | 1 | - | - | 1 | - |

### decision.seed_refine_ratio  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 | - | 0* | 0 | - | - |
| faster | 0 | 0 | 1.1c ! | 0 | 0 | 1.1c ! |
| fast | 0 | 0 | 1.1c ! | 0 | 0 | 1.1c ! |
| medium | 0 | 0 | 1.1c ! | 0 | 0 | 1.1c ! |
| slow | 0 | 0 | 1.1c ! | 0 | 0 | 1.1c ! |
| slower | 0 | 0 | 1.1c ! | 0 | 0 | 1.1c ! |
| veryslow | - | 0 | - | - | 0 | - |

### decision.skip_no_refine_lambdas  (engine 0.25)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0.105* ! | - | 0.25 ! | 0* ! | - | - |
| faster | 0.209951c ! | 0.25* | 0.25 | 0* ! | 0.25 | 0.25 |
| fast | 0.209951c ! | 0c ! | 0.25 ! | 0* ! | 0.25 ! | 0.25 ! |
| medium | 0.209951c ! | 0c ! | 0.25 | 0.25 | 0.25 | 0.25 |
| slow | 0.209951c ! | 0c ! | 0.25 | 0.25 ~ | 0.25 | 0.25 |
| slower | 0.209951c ! | 0c ! | 0.25 ! | 0* !~ | 0.25 ! | 0* ! |
| veryslow | - | 0c | - | - | 0* | - |

### decision.skip_no_refine_shift_bias  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.0287115c !~ | 0.0491521c !~ | 0 ! | 0 ! | 0.0491521c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.skip_no_refine_shift_lambda  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.0428747c !~ | -0.0429776c !~ | 0 ! | 0 ! | -0.0429776c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.skip_no_refine_shift_noise  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.0706535c !~ | 0.0211403c !~ | 0 ! | 0 ! | 0.0211403c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.skip_no_refine_shift_nonbase  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.0527179c !~ | -0.0568535c !~ | 0 ! | 0 ! | -0.0568535c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.static_skip  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1c ! | - | 0 | 0 | - | - |
| faster | 1c ! | 0 | 0 | 0 | 0 | 0 |
| fast | 1c ! | 0 | 0 | 0 | 0 | 0 |
| medium | 1c ! | 0 | 0 | 0 | 0 | 0 |
| slow | 1c ! | 0 | 0 | 0 | 0 | 0 |
| slower | 1c ! | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.static_skip_chroma_scale  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.56* ! | - | 1 | 1 | - | - |
| faster | 1 | 1 | 1 | 1 | 1 | 1 |
| fast | 1 | 1 | 1 | 1 | 1 | 1 |
| medium | 1 | 1 | 1 | 1 | 1 | 1 |
| slow | 1 | 1 | 1 | 1 | 1 | 1 |
| slower | 1 | 1 | 1 | 1 | 1 | 1 |
| veryslow | - | 1 | - | - | 1 | - |

### decision.static_zero_vector  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1* | - | 0 ! | 1* | - | - |
| faster | 0 | 0 | 0 | 1* ! | 0 | 0 |
| fast | 0 | 1* !~ | 0 | 0 | 0 | 0* |
| medium | 0 | 0 ~ | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.subpel_fractional_bias  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.1c | - | 1.1* | 1.1* | - | - |
| faster | 1.1c ! | 1.1* ! | 1* ! | 1.1* ! | 1 ! | 1 ! |
| fast | 1.1c ! | 1.1* ! | 1 | 1* | 1 | 1 |
| medium | 1.1c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slow | 1.1c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slower | 1.1c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| veryslow | - | 1.1c | - | - | 1 | - |

### nonbase.decision.subpel_fractional_bias  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.1b | - | 1.1b | 1.1b | - | - |
| faster | 1.1b | 1.1b | 1b ! | 1.1b | 1b ! | 1.1* |
| fast | 1.1b ! | 1.1b ! | 1b ! | 1b ! | 1b ! | 1.051* ! |
| medium | 1.1b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slow | 1.1b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slower | 1.1b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| veryslow | - | 1.1b | - | - | 1b | - |

### decision.subpel_half_only  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 | - | 0 | 1* ! | - | - |
| faster | 0 | 0 | 0 | 0 | 0 | 0 |
| fast | 0 | 0 | 0 | 0 | 0 | 0 |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### nonbase.decision.subpel_half_only  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1* | - | 0b ! | 1b | - | - |
| faster | 1* ! | 0b | 0b | 0b | 0b | 0b |
| fast | 1* ! | 0b | 0b | 0b | 0b | 0b |
| medium | 0b | 0b | 0b | 0b | 0b | 0b |
| slow | 0* | 0b | 0b | 0b | 0b | 0b |
| slower | 0* | 0b | 0b | 0b | 0b | 0b |
| veryslow | - | 0b | - | - | 0b | - |

### decision.subpel_move_bias  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.20124c ! | - | 1.1* | 1.1* | - | - |
| faster | 1.20124c ! | 1.1* ! | 1* ! | 1.1* ! | 1 ! | 1 ! |
| fast | 1.20124c ! | 1.1* ! | 1 | 1* | 1 | 1 |
| medium | 1.20124c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slow | 1.20124c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slower | 1.20124c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| veryslow | - | 1.1c | - | - | 1 | - |

### nonbase.decision.subpel_move_bias  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.20124b ! | - | 1.1b | 1.1b | - | - |
| faster | 1.20124b ! | 1.1b ! | 1b ! | 1.1b ! | 1b ! | 1.1* ! |
| fast | 1.20124b ! | 1.1b ! | 1b ! | 1b ! | 1b ! | 1.1* ! |
| medium | 1.20124b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slow | 1.20124b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slower | 1.20124b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| veryslow | - | 1.1b | - | - | 1b | - |

### decision.subpel_move_bias_nonzero  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.06673c ! | - | 1.1* | 1.1* | - | - |
| faster | 1.06673c ! | 1.1* ! | 1* ! | 1.1* ! | 1 ! | 1 ! |
| fast | 1.06673c ! | 1.1* ! | 1 | 1* | 1 | 1 |
| medium | 1.06673c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slow | 1.06673c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| slower | 1.06673c ! | 1.1c ! | 1 | 1 | 1 | 1 |
| veryslow | - | 1.1c | - | - | 1 | - |

### nonbase.decision.subpel_move_bias_nonzero  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1.06673b ! | - | 1.1b | 1.1b | - | - |
| faster | 1.06673b ! | 1.1b ! | 1b ! | 1.1b ! | 1b ! | 1.1* ! |
| fast | 1.06673b ! | 1.1b ! | 1b ! | 1b ! | 1b ! | 1.1* ! |
| medium | 1.06673b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slow | 1.06673b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| slower | 1.06673b ! | 1.1b ! | 1b | 1b | 1b | 1b |
| veryslow | - | 1.1b | - | - | 1b | - |

### decision.subpel_quarter_needs_half_move  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1* | - | 0 ! | 1* | - | - |
| faster | 1* | 1* | 0 ! | 1* | 1* | 0 ! |
| fast | 1* ! | 1* ! | 0 ! | 0* ! | 1* ! | 0 ! |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.subpel_quarter_predict  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 ! | - | 2* ! | 1* ! | - | - |
| faster | 0 ! | 2* ! | 2* ! | 1* ! | 1* ! | 2* ! |
| fast | 0 ! | 2* ! | 0 ! | 1* ! | 1* ! | 0 ! |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 0 | 0 | 0 | 0 | 0 | 0 |
| slower | 0 | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.subpel_seed_shift_bias  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.0868404c !~ | -0.0157777c !~ | 0 ! | 0 ! | -0.0157777c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_seed_shift_lambda  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.0330413c !~ | -0.028532c !~ | 0 ! | 0 ! | -0.028532c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_seed_shift_noise  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.0449226c !~ | 0.0119113c !~ | 0 ! | 0 ! | 0.0119113c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_seed_shift_nonbase  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.13465c !~ | 0.0466947c !~ | 0 ! | 0 ! | 0.0466947c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_seed_shift_size  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | -0.0143166c !~ | -0.00550283c !~ | 0 ! | 0 ! | -0.00550283c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_seed_shift_zero_mv  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 0 | - | - |
| faster | 0* | 0* | 0 | 0 | 0* | 0 |
| fast | 0* | 0* | 0 | 0 | 0* | 0 |
| medium | 0.170256c !~ | 0.0416859c !~ | 0 ! | 0 ! | 0.0416859c !~ | 0 ! |
| slow | 0* ~ | 0* ~ | 0 | 0 | 0* ~ | 0 |
| slower | 0* | 0* | 0 | 0 | 0* | 0 |
| veryslow | - | 0* | - | - | 0* | - |

### decision.subpel_walk  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 2* ! | 0 | - | - |
| faster | 0* | 0 | 2* ! | 0 | 0 | 2* ! |
| fast | 0* | 0 | 2* ! | 0 | 0 | 2* ! |
| medium | 1c ! | 0 | 0 | 0 | 0 | 0 |
| slow | 1c ! | 0 | 0 | 0 | 0 | 0 ~ |
| slower | 1c | 0 ! | 0 ! | 1* | 1* | 1* ~ |
| veryslow | - | 0 | - | - | 1* | - |

### decision.subpel_walk_max_noise_sigma  (engine 127.5)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 127.5 | - | 0.5* ! | 127.5 | - | - |
| faster | 127.5 | 127.5 | 0.5* ! | 127.5 | 127.5 | 0.5* ! |
| fast | 127.5 | 127.5 | 0.5* ! | 127.5 | 127.5 | 41* ! |
| medium | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 |
| slow | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 |
| slower | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 | 127.5 |
| veryslow | - | 127.5 | - | - | 127.5 | - |

### decision.winner_walk_keeps_skip  (engine 1.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 1 ! | - | 0c | 0c | - | - |
| faster | 1 ! | 1 ! | 0c ! | 0c ! | 1 ! | 0c ! |
| fast | 1 ! | 1 ! | 0c ! | 0c ! | 1 ! | 0c ! |
| medium | 1 ! | 1 ! | 0c ! | 0c ! | 1 ! | 0c ! |
| slow | 1 ! | 1 ! | 0c ! | 0c ! | 1 ! | 0c ! |
| slower | 1 ! | 1 ! | 0c ! | 0c ! | 1 ! | 0c ! |
| veryslow | - | 0* | - | - | 1 | - |

### decision.winner_walk_min_lambdas  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0.25c | - | 0 ! | 0.25c | - | - |
| faster | 0.25c ! | 0 | 0 | 0.25c ! | 0 | 0 |
| fast | 0.25c ! | 0 | 0 | 0.25c ! | 0 | 0 |
| medium | 0.25c ! | 0 | 0 | 0.25c ! | 0 | 0 |
| slow | 0* | 0 | 0 | 0.25c ! | 0 | 0 |
| slower | 0* | 0 | 0 | 0* | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.winner_walk_square  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0 | - | 0 | 0 | - | - |
| faster | 0 | 0 | 0 | 0 | 0 | 0 |
| fast | 0 | 0 | 0 | 0 | 0 | 0 |
| medium | 0 | 0 | 0 | 0 | 0 | 0 |
| slow | 1* ! | 0 | 0 | 0 | 0 | 0 |
| slower | 1* ! | 0 | 0 | 0 | 0 | 0 |
| veryslow | - | 0 | - | - | 0 | - |

### decision.winner_walk_steps  (engine 0.0)
| rung | h264 | hevc | av1 | vp9 | vvc | av2 |
|---|---|---|---|---|---|---|
| veryfast | 0* | - | 0 | 3c ! | - | - |
| faster | 0* | 0 | 0 | 3c ! | 0 | 0 |
| fast | 0* | 0 | 0 | 3c ! | 0 | 0 |
| medium | 2c ! | 0 | 0 | 3c ! | 0 | 0 |
| slow | 3* ! | 0 | 0 | 3c ! | 0 | 0 |
| slower | 3* | 2* ! | 3* | 3c | 0 ! | 3* |
| veryslow | - | 3* | - | - | 3* | - |
