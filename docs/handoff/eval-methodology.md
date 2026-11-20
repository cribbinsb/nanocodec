# Evaluation methodology: J_real (real-use objective)

Owner: evaluation-methodology agent (worktree `~/nanocodec-data/worktrees/eval-real`).
Spec: `docs/PROCEDURES.md`, "Adoption rule: J_real". Code: `eval/nceval/jreal.py`
(terms, aggregation, guards, decision), `eval/nceval/realuse.py` (runner, screen,
board, compliance check), `eval/nceval/cbr.py` (anchor families, CBR bench,
`metric_set="real"`), `eval/nceval/metrics.py` (`real_metrics`).

## State (2026-11-09)

- `nceval.screen` defaults to `--mode real` (CBR ladder 150/300/600/1200 kbps at
  720p30, J_real). `--mode cqp` is the labelled fixed-QP proxy.
- J_real = class-balanced (Q_full + Q_low)/2 + 0.6 dCPU, Q = mean BD of PSNR-YUV,
  VMAF NEG, MS-SSIM. Guards: class > +3 %, worst-1 % BD > +2 %, flicker > +0.05 dB,
  periodic-key pulse > +0.25 dB, more buffer-non-compliant points than the anchor.
  First-key pulse is report only.
- TRAIN has a `texture` class (pristine AOM CTC / Xiph, `clips/pristine/*.y4m`,
  registered in the inventory); three texture clips are in `tune.PROXY_CLIPS`.
  The adversarial 12 are the held-out robustness set (`board --clipset adv12`).
- Rate validity: a point is invalid if it breaks the 1 s leaky bucket (peak > 1.5x)
  or overshoots by > 10 % + buffer/window (key loan excluded); ours-vs-ours
  comparisons (screens, VP9/AV2 rows) drop such rungs from both arms and count
  compliance wins/losses.
- Long rows: `board --part I/N` caches one class-balanced part per invocation
  (each under 30 min); a final run without `--part` writes the row.

## CPU cost clips (2026-11-09, coordinator)

`tune.COST_CLIPS` is crowd_mot17_09, bodycam_bc1 **and static_cam22** (was
the first two). Fixed cameras are a core edge use case, and levers that save
CPU only on static scenes (the static-detect agent's L1T2 gate: host -9% on
cam22, 0 on the two moving clips) got no credit. The cost is now the
**geometric** mean of the per-clip instructions per P (and key) frame, so a
cost ratio is the geometric mean of the per-clip ratios and each clip weighs
the same in percent terms (static P frames cost about half of crowd ones; an
arithmetic mean would have given cam22 about a fifth of the weight). Every
consumer (`--dcpu` figures, tune studies, the scoreboard CPU column, the
Default/Fast ratio) follows. Absolute "M instructions per P frame" values
are not comparable with earlier ones; ratios measured within one protocol
are. Tune studies started before this change hash a different protocol and
refuse to resume; their `--train-clips` subsets must now include
static_cam22. Caveat: the cost run covers 12 P frames, so levers that need
a few frames of history (the stillness detector needs 8 static frames)
are only partly credited.

## Official baseline (build 58b3314, 2026-11-09; class-balanced, vs the bar)

Page `~/nanocodec-data/reports/realboard-2026-11-09-0509.md`, rows in
`~/nanocodec-data/work/realuse/board/`; the earlier 938eb78 rows are kept in
`work/realuse/board-938eb78/`.

| Row | Bar | J_real | VMAF NEG BD | non-compliant pts (ours / bar) | guards |
|---|---|---|---|---|---|
| H.264 Default | openh264 RC | -21.2 % | -27.1 % | 0 / 15 | static low (anchor non-compliant), flicker |
| HEVC Default | SVT M12 CBR | -11.7 % | -0.3 % | 0 / 1 | none |
| HEVC Fast | SVT M12 CBR | -9.1 % | +1.2 % | 0 / 1 | none |
| AV1 Default | SVT M12 CBR | -12.0 % | -4.9 % | 0 / 1 | none |
| AV1 Fast | SVT M12 CBR | -9.9 % | -6.4 % | 0 / 1 | none |
| VP9 Default | our HEVC | +1.6 % | -2.8 % | 0 / 0 | pan/crowd/lowlight, periodic key |
| AV2 Default | our AV1 | -7.9 % | -6.9 % | 0 / 0 | flicker |

Open weaknesses: VMAF NEG ~0 vs SVT for HEVC (the VMAF v1 lead is enhancement
gain); HEVC vs x265 on pan (+3.4 / +8.3 % Fast) with NEG +12..15 % on pan and
lowlight; H.264 flicker (+0.2 dB, 10/11 clips) and bodycam vs x264; pan key
pulse +3..4 dB vs SVT; lowlight flicker vs SVT; VP9 motion classes.

## Bitrate-vs-speed chart (2026-11-09, refreshed at 21e57063 on 2026-11-10)

`docs/results/bd-vs-speed.{svg,md,csv}` (README Results): every codec/preset and the
reference encoders vs one neutral anchor, x264 medium zerolatency, on the real-use ladder
(VAL natural, 150 f, full gate). Code: `eval/nceval/chart.py` (`measure` caches points per
family and `--part`, `render` writes the outputs and a "selected pairs" table, ours vs ours
paired as on the board), `tools/dev/anchor_chart_timing.py` (PC QP scan to the 600 kbps
rung, Jetson timing under `jetson-timed.sh`, one lock per point, merge). Anchor families by
name in `cbr.preset_anchor` (`x264-<preset>`, `x265-<preset>`, `svtav1-m<N>`,
`libvpx-vp9-cpu<N>`, `libaom-av1-cpu<N>`).
Refreshed at 21e57063 with 13 points of ours (adds H.264 Faster, AV2 Fast, VVC Fast);
external anchors' quality points and Jetson timings reused from the first run. The Jetson's
core 3 is clock-locked and x264 medium repeats within ~0.3 ms/frame across lock windows, so
`time --anchor-from t-X.json` reuses one fresh anchor timing instead of re-timing it per
point (used for the last five points at 21e57063).
x86 chart: `docs/results/bd-vs-speed-x86.{svg,csv}` (`render --timing-x86`), timed by
`anchor_chart_timing.py time-host` on the PC with the same streams: each run pinned to one
logical CPU (`--cpus`, one per physical core; CPUs 1 and 17 are offline), every point paired
with x264 medium on the same CPU in interleaved rounds, minimum of 5 per clip (the machine is
shared; pairing cancels its load). Raw speed inputs: `docs/results/bd-vs-speed-{plan,timing,timing-x86}.json`.
To refresh the families a commit changes: `tools/dev/chart_refresh.py COMMIT --families
nanocodec-h264,nanocodec-h264@fast` from your own worktree (`--dry-run` prints the
steps, `--from STEP` resumes). Every family is measured on its own build, recorded in
`docs/results/bd-vs-speed-builds.json` (builds in `~/nanocodec-data/charts/builds/<id>/` on
both machines, `nanocodec` + its commit's `presets/`); the tool builds the commit for x86
and the Jetson, deletes the replaced build's cached chart points, re-scans, re-measures
and re-times (PC and Jetson) only those families, merges the timings (x86 on the stored
session's x264-medium footing) and re-renders; commit `docs/results` and land. A family
whose crates/Cargo/presets did not change keeps its build and cached points. Independent
steps overlap (2026-11-11): the Jetson build runs in the background, measure runs beside
scan + time-x86, and time-jetson starts as soon as scan and the Jetson build are done, so a
one-family refresh costs about the x86 build plus the measure. An existing build is kept, a
commit whose crates/Cargo equal a recorded build's reuses that binary (preset-only commits
build nothing), the Jetson builds incrementally in a persistent source tree, the scan
reuses a plan entry whose key (binary, settings, clip, budget) is unchanged and probes three
quantizers a round, and each step prints its wall time. The record
was seeded from chart5 (2026-11-11): with it, `render` reproduces the published CSVs
byte for byte. It replaces the per-refresh scripts of `~/nanocodec-data/work/chart3/` and
`chart5/` (`h264q.sh`, `run.py`, `check_landed.sh`, `del_av1.py`).
**H.264 presets (2026-11-10):** H.264 has Default and Fast only. The H.264 `faster` set became
H.264 `fast`; its cached points were copied to the `nanocodec-h264@fast` family directories
(identities match: same binary and parameters) and the old Fast row dropped, so `render` with the
frozen build and a presets copy holding the new `h264/fast.toml` needs no encodes. Its x86 time
is derived from callgrind (docs/handoff/h264-fast.md, "Default/Fast ratio").
Labels avoid markers, spread bars, the 0% line and the Pareto front, and a label without a leader must be nearer its own
marker than any other (`place_labels`); the plot is 900×700 px so the −35…−46% cluster stays legible.

**Low rungs and one clip set (2026-11-10, chart4).** x264 medium undershoots its targets and
has lower quality at each rate than most points, so on the static clips and bodycam_airport
many curves lay wholly above its quality range (no reliable overlap; AV2 had no static clip,
17 points no airport). Fix, decided with Mark: on every clip where some point lacks a reliable
overlap on the real-use ladder (`chart.low_rung_clips`), EVERY family, anchor included, also
runs `LOW_LADDER_KBPS` = 40 / 75 kbps (720p30, scaled; the 50 % source cap does not bind going
down). At 21e57063 that is homes390, cam29, london_bus and bodycam_airport (224 points, ~23 min
at 4 workers in three `--points` groups, `~/nanocodec-data/work/chart4/lowq.sh`), and every point
then scores all 11 clips directly: nothing excluded, nothing chained. `chart measure` adds the
low rungs itself once every family's ladder is cached (`measure_low_rungs`); `render` measures
any missing. Rejected on the way: chaining every unscored clip (unfair, the AOM-lineage points
could not chain on airport), dropping unscored clips for all (removes airport, where modern
codecs lead x264 by 55–68 %), and higher anchor rungs (the source cap stops airport at 788 kbps,
far below the ~2 Mbps x264 would need). Fallbacks kept in the code, unused at 21e57063: a clip
some point still cannot score is left out for EVERY point (`common_clips`, "Excluded clips"
table with each point's direct BD), unless a whole class would vanish, whose clips are then
chained for every unscored point through ONE intermediate (`rescue_classes`, `chain_clip`:
per metric (1+a)(1+b)−1, second leg always direct, lineage → side → overlap → name), kept only
if every unscored point chains. The low rungs also enter the selected pairs on those clips.
Before → after (BD-J vs x264 medium): AV2 −44.4%† → −51.1, AV1 −45.3 → −49.8, VP9 −43.1 → −47.1,
HEVC −42.2 → −45.7, VVC −44.7 → −48.7, H.264 −7.1 → −13.6, SVT-AV1 M12 −32.4 → −38.9.

**Refresh of 2026-11-11 (chart5, new score).** Frozen 730e4e16 (`~/nanocodec-data/targets/chart5/frozen`, presets
at de1b4aae / cb359503); families changed after the freeze were rebuilt alone and swapped in per family:
AV1 Default 730e4e16 + 843a2d4a (`frozen-av1`), the three H.264 families at d316e2d6 (`frozen-h264`, its H.264
presets in `frozen/presets`). `~/nanocodec-data/work/chart5/run.py` runs any nceval module or script with
`NC_BIN_OVERRIDES=family=binary,...` (`overrides.env`); `del_av1.py BIN PRESETS FAMILY` deletes one family's cached
points by exact identity; `h264q.sh`, `final.sh`, `gen_headline.py`, `gen_boards.py` are the refresh scripts.
Lessons: copy trees to the Jetson with `tar -x -m` (git archive stamps the commit time; cargo saw nothing to
rebuild) and check the Jetson binary (tree COMMIT, `Compiling nc-cli`, distinct sha256) before timing; one
process held one point at a time until 09da1f44 (slot share), so split long measures into processes; x86 times
are scaled to the reference session's paired x264 medium (`normx86.py`, raw times kept).

Re-rendering needs the frozen binary byte-identical (point identities hash its content): the
chart3 copy was deleted; `~/nanocodec-data/targets/chart4/frozen-21e57063` is a rebuild of
21e57063 that hits every cached point (1176/1176).

Gotchas: two processes measuring the same point identity (another agent boarding the same
build) race on the bitstream path ("No such file" / "decoded 32 frames"); re-run the part.
A point still missing a whole content class is marked † (our AV1 at b24f626; none at
a7780822; AV2 at 21e57063 before the low rungs; none after them). libvpx/libaom (and openh264) hit rate floors at the 150 kbps
rung on fast pans (no frame dropping); those points stay on their curves.

## PSNR cap 60 dB (owner, 2026-11-20)

Per-plane, per-frame PSNR (and per-frame XPSNR) is capped at 60 dB, libvmaf's 8-bit
cap, in one place: `framepipe.PSNR_CAP_DB` (was 100 dB). Why: on the grayscale
infrared clip external_cevo_indoor_night_720p (U = V = 128) a DC-only chroma plane
scored 100 dB and an invisible ±1 chroma error 84 dB, swinging PSNR-YUV 4 dB and J
+14 % on nothing visible (VP9 chroma finding, docs/handoff/presets.md; ledger
`vp9-slow-inter-frame-intra-mode-search`).

- **Every path uses the constant:** `psnr_from_mse` (PsnrSink and the encoder's
  `--sse-log`), the XPSNR parsers (ffmpeg filter, VMAFx), `streamstats`, and the CTC
  report's XPSNR and J PSNR-YUV (re-capped on read from the worker's per-frame
  libvmaf PSNR; the CTC-form Y/U/V and JVET figures stay libvmaf's own). VMAF and
  MS-SSIM have no PSNR cap and are unchanged.
- **Caches (re-cap on read, coordinator 2026-11-20):** the CBR point cache (`cbr.Bench`:
  real-use screens, levels, charts) keeps its key (`measurement_fingerprint(psnr_cap=False)`,
  the pre-change digest); each new result records `psnr_cap_db`. A result without it
  (100 dB) goes through `cbr.under_psnr_cap`: it holds per-frame Y and 6:1:1 PSNR, so
  (U+V)/2 per frame is known but not U and V apart. Kept, unchanged, when every frame's
  Y <= 60 dB (min(60, Y) = Y exactly) and (U+V)/2 <= 56 dB (`RECAP_MAX_CHROMA_DB`: in
  838k sweep frames with per-plane PSNR, |U - V| <= 4.1 dB wherever the mean is >= 44 dB,
  so a plane cannot reach 60 dB); a base layer must pass too. Otherwise, and for results
  without per-frame Y (classic metric set), the point is re-measured when next used and
  overwritten in place. Caches that store only aggregates (fixed-QP screen points, tune,
  tune_pool, fastbd, fidelity, svc_chart, sweep DB) have the cap in their fingerprint and
  re-measure. The CTC records keep per-frame planes and are re-capped on read.
- **Published numbers before this commit used 100 dB** (charts, site, ledger rows,
  screens). Charts are not re-published by this change (owner decides a refresh).
- **Effect on the published charts** (cached points, each re-capped per frame: Y exactly,
  U and V each taken as (U+V)/2 where the point is stale; per-clip BD-J vs the site's zero
  line x264 medium --tune psnr; script `~/nanocodec-data/work/psnr-cap60/verify_recap.py VIEW`).
  Re-cap on read gives the same per-clip BD-J as re-capping every point (max difference
  5e-10). Stale = re-measured when next used:

  | view | unique points | stale | rows with abs(dJ) > 0.1 |
  |---|---|---|---|
  | dev (11 clips) | 2100 | 20 (bodycam_airport) | none |
  | held-out, all (209 clips) | 37380 | 298 (252 on the grayscale clip) | libvpx-vp9-cpu7 on pool_lowlight_cevo_inof_md_indoor_night_ohcam_0: +43.41 -> +42.91 |
  | held-out, fresh (subset of all) | 24906 | 23 | none |
  | VC-1K (100 clips) | 18270 | 638 (dark/lowlight phone clips; 1 with Y > 60 dB) | all on vc1k_android_indoor_slowmotion_darklight_1280x720_30_3689905294: nanocodec-vp9 -57.95 -> -58.18, vp9@veryfast -39.95 -> -40.16, vp9@fast -54.82 -> -54.98, av1@veryfast -47.95 -> -48.09, av2 -50.44 -> -50.56, av2@slow -53.13 -> -53.24 |

  On the grayscale clip PSNR-YUV drops by up to 10 dB per point, but nearly equally
  for every encoder (all code chroma near the cap), so BD-J hardly moves.
- Not changed: the browser demo's PSNR (crates/nc-web `MAX_PSNR_DB`, web/error-map.js,
  web/debug-report.js) and its checker tools/web/replay-debug-report.py keep 100 dB
  among themselves.

## Gotchas

- Rows need `--presets-dir` with the build's own commit's presets when the build
  is frozen (a later preset change re-keys the row: av1/fast.toml in ad3a648).
- Board rows of a clip set go to `work/realuse/board-<set>/`; a different binary on
  the default board overwrites `work/realuse/board/<row>.json`.
- `clipset/extract.py` rewrites `clips/<set>.json` from the selection alone and drops
  the `*_noise_*` clips: back up and merge (clipset/README.md).
- Load ~25–35 on 32 threads: a full row costs 25–40 min of points; anchors are cached.
- Screen stage sigmas are the fixed-QP ones, provisional for J_real until 20
  `--all-stages` real screens exist in `screen-cache/history-real.jsonl`.
- `realuse compliance` (encode only) answers floor-vs-burst questions in ~15 min.

## Next

- Run `--all-stages` real screens to learn the J_real stage sigmas.
- Board the current build (the adversarial reviewer runs `board-valreview` on
  319694e) and adv12 at milestones.
- Consider whether `realuse` should own the scoreboard section of STATUS.md.
