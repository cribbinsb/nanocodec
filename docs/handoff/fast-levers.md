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
| `decision.nonbase_disposable_only` [0,1] = 0 | engine | `nonbase.*` only on frames no later frame references (top temporal layer) | branch |
| `decision.distortion_row_step` [1,2] = 1 | engine | full-pel and exact candidate distortion on even rows only | branch |

## Measurements

CPU: host = callgrind P-frame instructions, crowd09 + bc1, 12 P frames
(`cost.py`); Jetson = core 3, 150 f, crowd09 + bodycam_airport, median of 3
rotated rounds, under `jetson-timed.sh`. Quality: `fastcheck` (J_real CBR
ladder vs SVT M12, train6) at **150 frames**, same binary for reference and
candidate. Numbers below are filled in by the report; see the final table.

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
