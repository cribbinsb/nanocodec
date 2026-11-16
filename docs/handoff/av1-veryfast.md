# AV1 Veryfast (handoff)

Owner: av1-veryfast agent, branch `feature/av1-veryfast` (2026-11-16). Goal (Mark): an AV1 rung below
Faster that competes with SVT-AV1 M12 and M13 on both results charts. Work dir
`~/nanocodec-data/work/av1-veryfast/`.

## What landed

- `presets/av1/veryfast.toml`: AV1 Faster plus seven levers (fixed three temporal layers, chroma skip
  7, inter blocks 32x32 and up, depth removal scale 8, one NEARMV, no integer probes, key frames
  planned by source variance). Streams identical to `--preset faster` plus those seven `--param`s
  (crowd and lowlight, fixed QP and CBR).
- The rung is listed in `nc_encoder::presets`, the CLI help (generic), the static-recovery test (layered
  recovery, with Faster), the chart families and head-to-head pairs (`nceval.chart`), the real-use rows
  (`nceval.rows`), the browser demo's preset list and its speed hint. The lens picks it up as an
  optional rung (`nceval.ctc.conditions`). The chart's timing plan entry is made by the next chart
  refresh (`chart_refresh.py scan`).
- The lever ledger now holds lens ablations (`nceval.ctc compare --ledger`, `nceval.levers cost`,
  56b6ff1e4); this agent's single levers and bundles are in it (base `faster`, rate `lens` for the lens,
  cost rows from the c8a session).

## Single levers on Faster (2026-11-16)

Time: c8a.large chart path (`aws_timing.py`, chart clips at the 600k-rung QP matched per variant,
2 repeats; Faster 343-346 fps). Jetson: jperf cycles, min of 3, same streams (binary 4a5b8dd1), mean of the
three clips' changes (bundles: change of the summed cycles). CBR: pool L1 quality J against Faster (draw 2026-11-16, 24 clips, dCPU 0). Lens: J and
Weighted against x264 medium, change from Faster (+2.1 / -13.5).

| lever | c8a time | Jetson | CBR L1 J | lens J / W |
|---|---:|---:|---:|---:|
| `layers.adaptive` 0 (fixed L1T3) | -6.7 % | -8.4 % | +2.46 % | +0.6 / -1.2 |
| `av1.chroma_skip_sad_num` 7 | -1.7 % | -2.2 % | +2.22 % | +0.2 / +0.2 |
| `planner.inter_min_log2` 5 | -8.7 % | -4.1 % | +2.68 % | +1.6 / +1.8 |
| `planner.depth_removal_qp_scale` 8 | -1.9 % | -1.1 % | +0.90 % | +0.5 / +0.4 |
| `av1.near_count` 1 | -0.8 % | -1.6 % | | +0.2 / +0.3 |
| `decision.codec_fullpel_probe` 0 | -3.0 % | -2.0 % | +2.55 % | +1.4 / +1.2 |
| `planner.intra_plan` 1 | -5.4 % | -4.4 % | +1.82 % | +3.1 / +2.9 |
| old Faster's groups (f-c3n undone) | -9.9 % | -12.0 % | +9.54 % | +8.1 / +12.4 |
| `decision.codec_subpel_seed_lambdas` 0.5 | -3.7 % | -5.0 % | +2.59 % | +4.8 / +7.7 |
| window 2x0 | -2.5 % | -2.9 % | +2.70 % | +2.2 / +2.6 |
| HME trio (x 8, level 1 off, skip 8) | -1.8 % | -2.4 % | +2.13 % | +1.9 / +1.5 |
| frame-level CDEF | -1.4 % | +1.3 % | +7.08 % | +3.0 / +5.9 |
| fixed L1T3 + cheap non-base frames | -5.5 % | -8.5 % | +7.08 % | +2.0 / +0.9 |
| `nonbase.av1.cdf_update` 0 | -0.7 % | -1.2 % | | +1.5 / +1.7 |
| `decision.intra_gate_variance` 256 | -0.4 % | -0.9 % | | +1.7 / +1.8 |
| `av1.cdef_local_search_period` 8 | -0.3 % | -0.7 % | | +0.3 / +0.3 |
| `av1.skip_bias_energy` 1 | -0.1 % | -0.0 % | | +2.2 / +3.0 |
| lean pre-analysis | +0.3 % | -0.0 % | | +0.2 / -0.0 |

## Bundles

| bundle | c8a fps (SVT M13 / M12 same session) | Jetson cycles | CBR L1 J | final-check J | periodic-key pulse | lens J / W vs x264 |
|---|---:|---:|---:|---:|---:|---:|
| vA = Veryfast (the seven) | 451.5 / 451.9 (449.6 / 420.4; 449.4 / 422.1) | -19.4 % | +11.18 % | +11.86 % [+10.29, +13.48] | +1.15 dB (worst +4.05) | -6.2 / +7.6 |
| vB = vA without the key planner | 429.2 | -17.6 % | +10.30 % | +12.05 % [+9.97, +14.34] | +1.15 dB | -9.1 / +4.9 |
| vE = vA without fixed layers | 413.6 | | | +10.42 % [+9.35, +11.54] | +0.29 dB | |
| vC = vA + window 2x0 + HME trio | 480.8 | -24.0 % | +38.79 % | | | +8.0 / +24.6 |

Pool levels for Veryfast against Faster at k 0.6 with dCPU -21.1 % (x86 -24.2 %, Jetson -19.4 %,
weighted 1:2): L1 J -1.48 %, L2 +0.79 %, L3 (ladder, 78 clips) **-0.13 % [-2.05, +1.69]**: on Faster's
exchange rate; every class over the +3 % quality guard, as a speed rung is.

Final-checks: 600 f, keys every 10 s, 27 clips, against Faster on the same binary (`fc/`). The
key planner is free on the long window (vA against vB). The fixed layers cost 1.5 points of J and
deepen the periodic-key pulse by 0.86 dB balanced (vA against vE); why the layered stream's keys
dip deeper is not known yet. Long single-key run (900 f, CBR 600, PSNR-Y per third, Veryfast
against Faster): long_crowd_mot20_02 -0.30 / -0.28 / -0.24 dB, long_static_chirla_s024c2 +0.12 /
-0.08 / -0.11 dB: no drift.

## Against SVT on the charts (estimates; the chart refresh measures them)

- CBR chart: Faster is J -31.1 at 347 fps (Zen 5). Veryfast's final-check J +11.9 % against Faster
  puts it near 0.689 x 1.119 - 1 = -22.9 % against x264 medium, at about 451 chart-path fps: M13
  (-18.2, 445-450) and M12 (-20.4, 409-428) are slower or level and worse in J. Jetson: Faster 74.6
  fps / (1 - 0.194) = about 93 fps against M13 79.2 and M12 70.9.
- Fixed QP chart (lens): J -6.2 / Weighted +7.6 against M13 -4.8 / +4.1 and M12 -10.4 / -1.5. Ahead
  of M13 in J, behind it in Weighted, behind M12 in both. Fixed-QP speed not timed (Faster 901 fps,
  M13 984, M12 899 on that chart).

## Open

- The fixed-layer key pulse (above).
- vC shows the window and HME levers collapse quality once blocks are 32x32 and up (+38.8 % CBR).
- Not tried: per-superblock light effort (`feature/adaptive-effort`) on this base.

## Tools (work dir)

`variants.txt` / `v/*.params` (levers), `lensbatch.sh` (box lens batches; `--ledger` after),
`match_qp.py` + `matchall.sh` (chart QPs per variant), `mkplan.py` + `summ.py` (c8a timing plan and
summary), `mkjet.py` + `jw/` (Jetson jperf wrappers, binary 4a5b8dd1), `screen.sh` (pool screens
against Faster), `fc/` (final-check arms), `longgop.sh`, `make_doc_rows.py` (the 2026-11-16 ledger
backfill).
