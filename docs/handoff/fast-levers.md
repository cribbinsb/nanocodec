# Fast speed levers (fast-levers agent, 2026-11-09)

Goal (coordinator): implement the top Fast levers of
[preset-toolsets.md](preset-toolsets.md) §4a so Fast gets ~10% cheaper and
Default/Fast reaches >= 1.5x for AV1 and HEVC, with Fast still beating SVT
M12 in every class on J_real. Worktree `~/nanocodec-data/worktrees/fast-levers`,
data `~/nanocodec-data/work/fast-levers/` (`cost.py` callgrind driver,
`cgl.sh` CBR callgrind on one clip, `screen.sh` / `screen_tl.sh` fastcheck
runners, `cand/*.toml` candidates, `fc.*.log` results; Jetson
`~/nanocodec-data/work/fast-levers/{abp,abp2,abp3}.py`, `jt*.log`).

## Registered levers (all default = byte-identical)

| param | codecs | what it does | commit |
|---|---|---|---|
| `nonbase.<name> = v` | engine (all) | `<name>` takes `v` on non-base inter frames (cadence: every `decision.base_period`th frame or T0 is base; keys always base). Engine decision/planner/analysis groups and backend groups in `CodecBackend::FRAME_PARAM_SPECS` (AV1: `av1.*` except `av1.base_period`; HEVC none yet) | 47dcf05c |
| `av1.cdf_update` [0,1] = 1 | AV1 | 0 codes the frame with `disable_cdf_update` (decoder supported; dav1d/aomdec bit-exact) | 7773702c |
| `av1.coeff_rate_linear` [0,1] = 0 | AV1 | SVT EOB-linear rate in the residual-drop check | fc60cb0d |
| `decision.intra_frame_skip_me_dist` [0,65536] = 0 | engine | no intra trial in P frames whose mean per-SB 8x8 ME distortion <= value (SVT `skip_intra`, 5000) | 0bdedefb |
| `decision.nonbase_disposable_only` [0,1] = 0 | engine | `nonbase.*` only on frames no later frame references (top temporal layer) | cc11d7b6 |
| `decision.distortion_row_step` [1,2] = 1 | engine | full-pel and exact candidate distortion on even rows only | ba34899b |
| `decision.static_zero_vector` [0,1] = 0 | engine | pre-analysis-static leaves take the zero vector, no mode decision | 050c9fb7 |

## Measurements

CPU: host = callgrind P-frame instructions, crowd09 + bc1, 12 P frames
(`cost.py`); Jetson = core 3, 150 f, crowd09 + bodycam_airport, median of 3
rotated rounds, under `jetson-timed.sh`. Quality: `fastcheck` (J_real CBR
ladder vs SVT M12, train6) at **150 frames**, same binary for reference and
candidate. J = (J-full, J-low) balanced %, vs SVT; "pts" = change vs
the shipped Fast at 150 f (positive = worse).

| lever (on Fast) | host P instr. | Jetson | J_real 150 f | verdict |
|---|---|---|---|---|
| AV1 Fast reference | 78.8M (q180) | 1.00 | -12.6 / -16.1, crowd +1.0 (FAIL) | |
| AV1 nonbase CDEF reuse (`cdef_local_search_period` 4) | -2.2% | -1.9% | -12.6 / -15.4 (+0 / +0.7 pts), crowd +1.3 | best AV1 non-base lever; to preset search |
| AV1 nonbase seed gate 0.3 | -2.4% | -1.4% | +1.6 / +2.3 pts | weak |
| AV1 nonbase cdf_update 0 | -0.1% | -0.2% | +1.8 / +1.6 pts | reject (no CPU) |
| AV1 nonbase probe0 + window 2 | -0.7% each | | (in bundle A) | |
| AV1 nonbase max_cheap_vectors 2 | -2.0% | | not screened alone | |
| AV1 nonbase bundle A (cdef4, probe0, win2, cdf0) | ~-3.7% | | +3.7 / +3.7 pts | reject |
| AV1 nonbase bundle b1 (A + seed .3 + cheap 2) | -10.9% | -7.1% (q180), -3.6% (q220) | +7.1 / +7.1 pts, flicker +0.10 | reject |
| AV1 nonbase pre_tx_skip_score 50 | -6.2% | | not screened | candidate for search |
| AV1 coeff_rate_linear 1 | (CoeffCdfs::cost is 1.2% of Fast P) | -0.45% | not screened | small |
| engine distortion_row_step 2 | | -0.3% (AV1) | not screened | negligible: predictions, not variance, dominate |
| HEVC Fast reference | 86.7M (QP 36) | 1.00 | -9.8 / -11.3 (PASS) | |
| HEVC nonbase bundle (seed .3, cheap 2, win 2, margin 1.1, gate 128) | -8.9% | -4.1% (QP 36), -3.9% (QP 42) | +3.6 / +4.0 pts, crowd +1.8, flicker +0.05 (FAIL) | reject as a bundle |
| HEVC nonbase seed .3 / cheap2 / win2 / margin / gate128 | -4.8 / -1.3 / -1.0 / -0.4 / -2.2% | | | singles for the search |
| HEVC intra_gate_variance 64 (all frames) | -3.15% | -1.7% (QP 36), -1.3% (QP 42) | not screened | to preset search |
| HEVC intra_frame_skip_me_dist 5000 | | -1.0% | not screened | small |
| HEVC quick wins (sao_chroma 0 + margin 1.1) | | -2.5% | (preset agent) | |

Static content and temporal layers (static set homes390, cam22, cam29,
london_bus; host = CBR 300 kbps P instructions cam22 / homes390; Jetson =
static_cam22 150 f CBR 300 kbps):

| config | host | Jetson | J_real static | flicker |
|---|---|---|---|---|
| AV1 Fast flat | 53.2M / 70.0M | 1.00 | -25.0 / -26.0 | -0.01 |
| AV1 L1T2 adaptive (ratio 0.35) | +1.9% / -2.6% | -2.8% | -26.1 / -27.2 | +0.09 FAIL |
| AV1 L1T2 ratio 0.7 | | | -24.0 / -25.0 | -0.03 |
| AV1 L1T2 ratio 0.7 + cheap disposable layer | +1.2% / -3.5% | -3.8% | -22.8 / -24.2 | -0.02 |
| AV1 static_zero_vector | -8.2% / -0.5% | | -24.8 / -25.9 (neutral) | -0.01 |
| AV1 static_zero_vector, train6 | | | -10.6 / -13.5, crowd +7.3 (FAIL) | |
| HEVC Fast flat | 54.5M / 60.5M | 1.00 | -11.0 / -7.9 | -0.05 |
| HEVC L1T2 adaptive (ratio 0.35) | -11.8% / -11.1% | -12.3% (bodycam_airport QP 36), -2.3% crowd | -13.6 / -9.2 | +0.05 |
| HEVC L1T2 adaptive, train6 | | | -15.7 / -17.4 (vs -9.8 / -11.3) | +0.28 FAIL (crowd +0.53), static worst-1% FAIL |
| HEVC L1T2 ratio 0.7, train6 | | | -7.9 / -9.5, crowd +2.5, lowlight +2.0 / +2.8 (FAIL) | -0.01 |
| HEVC L1T2 ratio 0.7 + cheap layer | -6.5% / -8.0% | | | |
| HEVC static_zero_vector | -4.6% / +2.1% | | -10.8 / -7.2 (+0.2 / +0.7) | -0.05 |

(The first static callgrind run used `--bitrate 300000`, i.e. 300 Mb/s:
`--bitrate` is in kb/s. Those numbers were discarded.)

Findings:
- Non-base effort cuts on a flat IPP cadence cost quality roughly in
  proportion to the CPU they save; only CDEF strength reuse is nearly free.
- Disposable frames (L1T2): HEVC's mean gain comes from the coarse top
  layer itself. At the default offset (0.35) train6 J improves by about 6
  points, but flicker is +0.28 dB. At 0.7, flicker passes and J is 2 points
  worse than flat (crowd and lowlight fail). AV1 gains nothing once flicker
  passes. The cheap disposable layer still costs AV1 about 1.2 points.
- On static content, P frames are dominated by residual coding (AV1
  `code_plane` 43%, HEVC `code_residual` 38% on cam22), not mode decision,
  so a zero-vector shortcut saves at most ~8%. Pre-analysis "static" also
  fires on crowd backgrounds (crowd +7.3 with the zero-vector shortcut).

**Shipped AV1 Fast fails its bar at 150 frames** (crowd J-full +1.0% vs SVT;
J-full -12.6 / J-low -16.1 balanced); at 60 f crowd showed -10.8%. Cadence
levers must be judged at 150 f (PROCEDURES), so the AV1 Fast bar has no
crowd headroom. Shipped HEVC Fast passes at 150 f (J-full -9.8, J-low -11.3).

## Gotchas

- `fastcheck.py`'s families put their extra args after the bench's own
  `--temporal-layers 1`, and the CLI takes the first occurrence: pass layers
  with a wrapper binary (`targets/fast-levers-s4tl2`), not as extra args.
- `nonbase.av1.cdef_local_search_period = 4` makes non-base frames reuse
  CDEF strengths: base frames have index % 4 == 0, so non-base frames are
  never at a search index.

## Next steps

1. The preset agent should search `nonbase.av1.cdef_local_search_period` (4),
   `nonbase.av1.pre_tx_skip_score` (unscreened, -6.2%), HEVC
   `decision.intra_gate_variance` 64, and the HEVC non-base singles
   individually.
2. Static content: the cost is in residual coding. A static detector that
   also proves the residual quantises to zero (`residual_quantises_to_zero`
   per backend, i.e. a `try_static_skip` for AV1/HEVC like H.264's) would
   skip the transforms. The plain zero-vector shortcut hurts crowd
   (+7.3): gate it by frame or by noise.
3. HEVC per-frame params: HEVC has no `FRAME_PARAM_SPECS` yet. Adding
   `hevc.early_merge_lambdas`, `sao_*` and `deblock_inter` would let
   `nonbase.hevc.*` work (HEVC CPU agent's file).
4. Layered streams need a flicker-aware top-layer offset before they can pay.
   A per-scene ratio between 0.35 and 0.7 is untested.
