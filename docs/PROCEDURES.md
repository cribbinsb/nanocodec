# Procedures

How to do the recurring jobs on this project. Any agent taking over work
should read this, `CLAUDE.md` (rules), `docs/STATUS.md` (where things stand),
and the handoff note for its area in `docs/handoff/`.

## Machines and paths

| What | Where |
|---|---|
| Repo | `/home/mark/stuff/cribbinsb/nanocodec` (branch `phase0-harness`) |
| Data root | `/home/mark/nanocodec-data` (clips, work, results, targets, anchors) |
| Anchor tools | `~/nanocodec-data/anchors/<arch>/bin` (built by `tools/anchors/build_anchors.sh`) |
| Results DB | `~/nanocodec-data/results/results.sqlite` |
| Clip sets | `~/nanocodec-data/clips/{quick,main,long,quick360,hires}.json` |
| Jetson | `ssh mark@192.168.1.35`; repo copy `/home/mark/nanocodec-tools/src/nanocodec`; same data layout. Always `cd` explicitly; never disturb other processes (port 8077 service). |
| Rust | `~/.cargo/bin` on both machines (not on PATH by default) |

## Time budget (hard rule)

No run in this project may take more than 30 minutes of wall time; aim for under 10.
Size every screen, VAL and sweep to fit: staged proxies, 150 frames, outer QPs, cached
anchors. If a run would exceed the budget, cut its scope or split it; never just wait.

## Proportionate effort (overrides the rest of this file where they conflict)

Size the evidence to the decision. Every hour spent confirming the obvious is an hour not
spent on the next lever.

- **Probe before building or screening.** A direct 10-15 minute probe (fixed-QP mini-BD on
  3-4 clips plus instruction counts) comes first. If the probe cannot plausibly pass J at the
  preset's k, drop the idea and say so; do not build it out or run TRAIN on it.
- **Exact changes** (streams byte-identical): identity check + instruction counts only. No
  screens, no Jetson cycle timing unless the change targets a Jetson-specific cost.
- **Jetson:** use `jperf` instruction counts (deterministic, load-independent) for A/B work;
  never wait for the board to go idle. Cycle timing only for the final adoption number or
  a chart, batched with other agents' runs.
- **Screens:** stop as soon as the answer is clear. A clear pass or clear fail at a proxy
  stage ends the screen; run the next stage only when the result is marginal. Run the VAL
  confirmation in parallel with TRAIN, not after it.
- **Long GOP:** only for rate-control, temporal-structure and loop-filter changes, one clip.
- **Do not re-measure** numbers that are already documented and still valid.
- **Time-box directions:** report a go/no-go within an hour of starting one. One clearly
  negative probe ends a direction unless there is a specific, stated reason to expect
  otherwise.

## Rules for agents working in parallel

- **Builds:** use your own `CARGO_TARGET_DIR=~/nanocodec-data/targets/<area>`, and point the harness at it with `NC_NANOCODEC_BIN=.../release`. Never measure the shared `target/release`.
- **Commits:**
  - commit from your own worktree (`~/nanocodec-data/worktrees/<area>`), or with a private `GIT_INDEX_FILE`;
  - never `git add` in the shared index;
  - one logical change per commit, with the attribution lines.
- **The main checkout** (`/home/mark/stuff/cribbinsb/nanocodec`) is a read-only mirror of HEAD, refreshed by the coordinator. Agents never edit, stage or reset it; they work in their own worktrees and land on `variance-integration` only with `tools/dev/land.sh` (below).
- **Load:** one sweep or heavy job at a time per agent, at most 8 workers. Do not
  sleep on `uptime`: every nceval subprocess group (encode + streamed metrics, a
  point's decoders, an anchor encode) holds machine-wide CPU slots
  (`eval/nceval/slots.py`, 24 by default in `~/nanocodec-data/run/slots`, at most 6 per
  process so jobs share fairly, every subprocess at nice 19;
  `NC_CPU_SLOTS` overrides). Submitting more points than slots just queues them.
  Check usage with `python3 -c "from nceval.slots import slots_in_use; print(slots_in_use())"`.
- **Points stream, nothing is written** (`eval/nceval/point.py`): the encoder's
  `--recon` and every decoder's output go to `/dev/fd/N` pipes; frames are hashed
  (gate) and scored (PSNR in Python, libvmaf through a pipe) on the fly; the
  reference is read straight from the clip prefix. A point leaves only its
  bitstream. Never write decoded/recon/display YUV files or per-point reference
  copies in new runners; use `nceval.point.run_point` (or `tune.encode_point`).
- **VMAF v1 is scored at native geometry** (profile `vmaf-v1`, METRICS_REVISION 5,
  structure suffix `-vmaf-v1n`): libvmaf reads recon and reference at their own
  8-bit size, no upscale, no ffmpeg. It is an internal relative metric, not
  comparable with published 1080p-protocol VMAF. For external comparison use
  `--vmaf-display` (profile `vmaf-v1-display`, the old `-vmaf-v1` namespace and
  numbers: ffmpeg bicubic 1080p 10-bit). XPSNR is opt-in for native runs
  (`include_xpsnr`); display and legacy runs keep it.
- **Gate level** (`eval/nceval/gatepolicy.py`): `--gate full` (default for
  `nceval sweep`, VAL, presets, anything reported or adopted) decodes every stream
  with both standard decoders and our own; `--gate sample` (default for
  `nceval.tune search` and fastbd, `FASTBD_GATE`) has our own decoder hash-check
  every point against the reconstruction and runs the standard decoders on the first
  point of each curve plus one rotating quantizer per (binary, params, clip). A new
  parameter set is a new combination, so syntax-changing params are always
  standard-decoded. Retained streams (`--keep-streams`) are always full. Any stream
  whose exact bytes already passed both standard decoders is served from
  `~/nanocodec-data/run/verified` (keyed by stream SHA-256, codec, geometry and the
  decoder binaries) as `cached-verified`. Each result records its level (DB column
  `encodes.gate_level`, curve `gate_levels`, manifest `gate_level`, fastbd JSON);
  `nceval report` prints the counts. Never report or adopt numbers from a sample run.
- **Landing: `tools/dev/land.sh` is the only route.** Run it from your own worktree on
  your branch (`tools/dev/land.sh [branch]`, ideally inside a `systemd-run --user --scope
  -p MemoryMax=8G` scope). It rebases onto the current `variance-integration`, prints
  the candidate's file list against it, refuses a candidate that undoes recent upstream
  changes (`tools/dev/land_guard.py`: a stale tree, e.g. squashed with `git reset --soft`,
  as in 2fae95f), runs the checks its changed paths need (below) on exactly that rebased
  commit (building into your own persistent `CARGO_TARGET_DIR`, default
  `~/nanocodec-data/targets/<branch>`, so a second landing builds incrementally), and only
  then fast-forwards `~/nanocodec-data/worktrees/variance-integration`; if the
  branch moved meanwhile it rebases again (up to 10 attempts): if the newly arrived
  commits touch none of the candidate's files, a clean rebase needs only `cargo check
  --workspace` (nothing for a candidate without Rust); any overlap re-runs the checks.
  Never `merge --ff-only` by hand,
  `update-ref`, `branch -f` or push: a commit rebased after it was checked has broken the
  integration branch twice (a red test in c5d38a4, a non-compiling fce47a0).
- **Which checks a landing runs** (`tools/dev/land_scope.py`, which prints each changed
  path's class; the first matching row wins, and a candidate runs the union of its rows):

  | class | paths | checks |
  |---|---|---|
  | gate | `Cargo.toml`, `Cargo.lock`, `rustfmt.toml`, `clippy.toml`, `.cargo/`, `rust-toolchain*`, `tools/ci/check.sh`, `check_layering.py`, `check_test_modules.py`, `browser_smoke.sh`, `tools/web/**`, `tools/dev/land.sh`, `land_scope.py`, `land_guard.py`, `check_docs.py` | everything: `check.sh --quick` on the whole workspace and the eval suite |
  | crate | `crates/<c>/**` (any file, docs and test data included) | `check.sh --quick --crates`: fmt (whole workspace), clippy `--all-targets` and tests of `<c>` and every crate depending on it (`cargo metadata`, dev-dependencies included); host checkasm if `nc-checkasm` is among them, the browser module if `nc-web` is; the layering check always |
  | included | a file outside its crate that a crate embeds (`include_str!`/`include_bytes!`, found by scanning the sources: today `presets/*.toml` into nc-cli, nc-web, nc-hevc) | as crate, for the embedding crates; presets also run the eval suite and a TOML parse |
  | presets | other `presets/**` (`candidates/`) | TOML parse and the eval suite (nceval reads presets) |
  | eval | `eval/**` | the eval suite |
  | web | `web/**` | the browser module build and its VP9/AV2/VVC smoke tests |
  | fuzz | `fuzz/**` (its own workspace, never in the gate) | `rustfmt --check` of changed `.rs` |
  | python | other `*.py` (`tools/**`) | byte-compile; the eval suite if an eval test names the file |
  | shell | other `*.sh` | `bash -n` |
  | docs | `*.md`, `*.svg`, `*.json`, `*.csv`, `*.txt`, images outside `crates/`, `LICENSE`, `.gitignore` | `tools/dev/check_docs.py`: relative links and images resolve, SVG and JSON parse |
  | unknown | anything else | everything (the safe default) |

  So a docs, chart or results commit lands in seconds, an eval commit in about the eval
  suite's time, a codec change checks that codec and its front ends, and an nc-dsp
  change still checks (nearly) the whole workspace. `NC_LAND_FULL=1` forces the full gate.
  Measured 2026-11-10 (warm target dir, -j8, load ~11 on 32 threads), checks only:
  docs commit 121 s -> 0.1 s, eval commit 112 s -> 8 s, nc-vvc change 116 s -> 9 s
  (it now reaches nc-web, so the browser module rebuilds too),
  nc-dsp change 240 s -> 44 s.
  Build parallelism follows the load rules: `CARGO_BUILD_JOBS` defaults to 4, or 8 when
  the 1-minute load leaves 16 of the cores free; the eval suite runs under pytest-xdist
  with as many workers (`NC_LAND_PYTEST_WORKERS`). A crate selection unifies features
  over the selected crates only; that cannot matter while the workspace has no features.
- **Keeping the tests fast.** `cargo test` builds at opt-level 1 (`[profile.test]`:
  the workspace tests ran in 75 s unoptimised, 17 s optimised, for 19 s more cold build;
  debug assertions and overflow checks stay on). The gate's release builds (host checkasm,
  the browser module) use `--profile gate`: release without fat LTO, incremental, so a
  rebuild after a one-crate change is seconds; `tools/web/build.sh` without `WEB_PROFILE`
  still builds the shipped LTO module, so run it before serving or timing `web/pkg`.
  Crates with several integration-test files link them as one binary (`autotests = false`,
  `tests/integration.rs` declares each file as a module): add a new `tests/*.rs` as a
  `mod` there, or `tools/ci/check_test_modules.py` fails the gate. Wall time of a test
  binary is its slowest test, so split a long table-driven test into one test per case
  group (as `browser_resolution_*p_and_fast_preset` in nc-hevc) rather than letting one
  test run alone. Eval tests must run under pytest-xdist: no shared fixed paths, and
  subtest parameters must be plain values (an enum is not serialisable across workers).
- **The revert guard's rule** (`tools/dev/land_guard.py`, run on the rebased candidate
  against `variance-integration`): for each upstream commit C of the last 21 days that
  touched a file the candidate changes, a hunk of C is *undone* when the candidate deletes
  all of its lines still on the integration head (by `git blame`) and puts back only old
  text (C's replaced lines, nothing, or the file's text before a recent commit), or
  re-inserts lines C deleted where they were. The candidate is refused only if it undoes
  at least half of C's surviving hunks across all of C's files: a stale tree lacks all of
  C. So editing, rewriting, extending or moving lines C added, appending next to C's
  append, dropping one piece of C in a rewrite, or deleting a whole older file all pass
  without annotation; do not move code or add `Reverts:` lines to get past the guard. A
  deliberate whole revert names the commit in a commit message (`Reverts: <sha>`, 7+
  characters). If the guard refuses own work, report the case (with the candidate sha)
  so it becomes a test in `eval/tests/test_land_guard.py`.
- **Processes:** stop only your own processes, by PID. Never `pkill -f <pattern>`: it kills other agents' runs (and your own shell).
- **Timing:** only on a quiet machine. Check `uptime` and others' encoder processes first; otherwise use callgrind instruction counts.
- **Disk:**
  - the work directory has a 100 GiB budget (enforced) and 200 GiB must stay free;
  - delete YUVs and scratch as you go;
  - symlink clips, never copy them;
  - never write to `/mldata`.
- **Handoff:** before stopping (or near your turn limit), commit and update `docs/handoff/<area>.md`: state, numbers, next steps, gotchas.

## Build and check

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo build --release                      # or with CARGO_TARGET_DIR=...
tools/ci/check.sh                          # fmt, clippy -D warnings (x86/aarch64/wasm32), tests, checkasm, layering
tools/ci/nanocodec_conformance.sh          # all codecs: bit-exact vs JM/HM/aomdec/dav1d/ffmpeg
tools/ci/hevc_conformance.sh               # HEVC decoder: 136 Main conformance streams, MD5-exact vs HM
tools/ci/temporal_layers_conformance.sh    # hierarchical P: every operating point, all decoders
tools/ci/capi_check.sh                     # C API: example built against the header reproduces the CLI's streams
tools/ci/realuse_conformance.sh            # opt-in deployment features (colour, timing/VFR, frame drop, scene cuts, intra refresh, loss recovery), all decoders + ours
tools/ci/vp9_conformance.sh [--fetch]      # VP9 decoder: all 303 libvpx Profile 0 vectors MD5-exact
tools/ci/av1_conformance.sh [--fetch]      # AV1 decoder: 176 libaom 8-bit Main vectors (av1-1-b8-*) vs their .md5
```

Layered (hierarchical-P) streams: `nanocodec encode --temporal-layers 2|3`;
`nanocodec extract --max-layer M` keeps the lower layers (trick play). Details:
`docs/handoff/hierarchical-p.md`.

## Measure compression (BD-rate)

- **Bitrate targets are ceilings, not rates to hit** (Mark, 2026-11-08: "a
  max quality is appropriate, we don't want to waste bits encoding noise").
  Rate control may underspend when bits stop buying quality. Only overshoot
  is a rate error, and our encoder's overshoot excludes the by-design key loan
  (`loan_adjusted_rate_error`). CBR comparisons are achieved-rate BD, so a
  lower rate at the same quality counts as a win (`nceval.cbr`, its
  `over`/`maxover` columns). Buffer/VBV overruns are still errors.
- **Ceiling/underspend features need an absolute quality check, not BD alone**
  (coordinator, 2026-11-08): BD rewards a rate collapse that lands on a lower
  point of a similar curve. At each CBR target, on long-GOP single-key clips
  (e.g. `long_static_chirla_s024c2` 1800 f, `static_otw_homes390` 300 f), the
  per-third VMAF v1 and PSNR must not drop more than about 1 VMAF point (and the
  PSNR equivalent) versus the feature off at the same target. Rate saved only
  counts where quality holds. (The first refinement-gain cap passed TRAIN and
  VAL on BD and still lost 20 VMAF points on chirla at 150 kbps.)

- **Harness:** run from `eval/`.

  ```sh
  python3 -m nceval sweep  --clipset ~/nanocodec-data/clips/quick.json \
      --encoders nanocodec-av1,svtav1-m12,openh264-baseline \
      --intra-period-seconds 10 --temporal-layers 1 --workers 8
  python3 -m nceval report --clipset ~/nanocodec-data/clips/quick.json \
      --intra-period-seconds 10 --temporal-layers 1 \
      --anchor openh264-baseline --metric psnr_yuv,vmaf_v1,xpsnr_y
  ```

  - Every stream passes the conformance gate (full, cached-verified, or own-decoder in
    sampled screens) before any metric is stored.
  - Results are fingerprinted (encoder binary/flags + clip), so reruns skip what is current.
- **Fixed experimental QP grids:** when calling `tune.measure_curve` for a
  prescribed grid or a single point, pass `fixed_grid=True` with explicit
  quantizers. This disables minimum-four-point expansion and over-cap QP
  replacement; over-cap streams still pass conformance but receive no score.
  The returned legal subset may be too small for BD-rate. The default mode
  retains calibration/coverage behavior; never assume a one-QP request in
  that mode encodes only one point. With `keep_streams=True`, over-cap packets
  and their actual-rate/decoder certificates are kept under `excluded/`, without
  quality scores; legal scored points stay under `retained/`. Count requested,
  excluded and scored points separately. Do not change runners mid-experiment.
- **Rate probing (changed 2026-11-08):** the sweep probes each encoder's
  quantizer range on a coarse grid of step 6, capped at about 8 intervals, so
  AV1 qindex (40–255) uses step 27 (9 probes instead of 37). H.264/HEVC/SVT
  grids are unchanged. The sampling (grid step, `points_per_curve`) is part of
  the curve fingerprint whenever it differs from the original, so AV1 curves
  measured with the old grid are re-measured, never mixed with new ones.
- **Reference anchors:** `python3 -m nceval reference` (config `eval/configs/reference.json`).
- **Scoreboard (after each milestone landing):** `python3 -m nceval scoreboard`
  writes `$NC_DATA_ROOT/reports/scoreboard-<date>.md` and rewrites the scoreboard
  section of `docs/STATUS.md` (between `<!-- scoreboard:begin/end -->`): per codec
  and preset (H.264 vs openh264-baseline; HEVC/AV1 Default and Fast vs SVT M12),
  VAL-150 BD on PSNR-YUV and native VMAF per class and overall (full gate), host
  callgrind instructions per P/key frame, the latest Jetson ratio from
  `$NC_DATA_ROOT/results/jetson-timing.jsonl` (timing agents append one JSON line:
  `{"date","codec","preset","anchor","ratio","binary_sha256"}`) and the worst clip.
  Cached: each row first runs a canonical probe (static_cam29 + pan_jaad_0101,
  2 QPs, 30 frames, its own preset; seconds). Byte-identical probe streams mean
  the stored curves are re-keyed to the new binary instead of re-encoded; a
  changed row is re-encoded on its previous QP grid (no rate probes).
  `--rows nanocodec-av1` measures one row per run (keeps each run under 30 min).
- **After a metric change, remeasure; do not re-sweep:** `python3 -m nceval remeasure
  --clipset FILE --split val --encoders ... --source DB:STRUCTURE [--source ...]`
  rescores anchors' kept bitstreams (no encode) and re-encodes our encoders on each
  clip's stored QP grid (no rate probes), in the current profile's namespace.
- **Budget:** `nceval.screen`, `nceval sweep` (and so sanity/reference) and
  `nceval remeasure` estimate wall time before starting (points × measured
  per-point cost ÷ the slots available now: a fair share among the processes holding
  or queued for slots, capped by idle cores; `eval/nceval/budget.py`) and refuse runs
  over 30 min with suggested cuts (sweeps and screens first split themselves into
  class-balanced parts that fit; only a single curve/clip that cannot fit is refused).
  `--over-budget` forces one and is logged in
  `~/nanocodec-data/run/over-budget.log`.
- **A/B screens: use the shared runner, never a private point loop**
  (`eval/nceval/screen.py`). Its default mode (`--mode real`) is the real-use
  CBR-ladder screen judged by J_real ("Adoption rule: J_real" below). What
  follows describes `--mode cqp`, the fixed-QP proxy, which shares the stages,
  caching and budget splitting:

  ```
  python3 -m nceval.screen --codec av1 --binary BIN --param a.b=1 [--param ...] \
      [--anchor-binary BIN0] [--anchor-param ...] [--clips train|val|a,b] \
      [--no-staged] [--frames 150|full] [--qps 40,65,...] [--gate sample|full] [--json OUT]
  ```

  Candidate vs anchor (default anchor: the same binary with default params).
  By default the TRAIN screen is **staged** and stops when the answer is clear:
  proxy-4 (4 clips × 60 frames, the outer 3 of 4 QPs, sigma 2.4 %) → proxy-6 (6 clips,
  4 QPs, sigma 1.0 %) → the TRAIN proxy (18 clips: 15 camera clips plus, since
  2026-11-09, 3 pristine texture clips; `tune.PROXY_CLIPS`). A stage says BETTER when every
  metric's BD + 2 sigma < 0, WORSE when any metric's BD − 2 sigma > 0, else it
  moves on. The clip sets and sigmas come from 288 historical tune A/B
  comparisons (leave-one-study-out error against the 15-clip BD; see the module
  docstring). Each stage prints per-clip BD (PSNR-YUV, native VMAF v1), the
  paired matched-QP signal (Δbits, ΔPSNR, ΔVMAF at the two middle QPs) and the
  decision with its margin. QP grids are calibrated once per (anchor, clip,
  frames) to four legal points; every point is cached in
  `~/nanocodec-data/screen-cache`, so stages, reruns and other candidates
  against the same anchor only encode what is new. `--clips val` is the VAL-150
  confirmation: val-proxy-5 (one clip per class; provisional sigma 2.3 %) → all
  natural VAL clips, 150 frames, outer 3 QPs, full gate. Every staged screen is
  logged to `screen-cache/history.jsonl`; once 20 screens of a set have run every
  stage (`--all-stages`, use it now and then), each proxy stage's sigma is
  re-derived from them automatically. Screens decide what to try;
  adoption numbers come from `nceval sweep --gate full` on VAL.
- **Historical fast check (legacy NEG; not current acceptance evidence):** `python3 -I tools/dev/fastbd.py <codec> <anchor> <binary> [ENV=VAL | param=value ...]` (e.g. `av1 svtav1-m12 ...`).
  - Prints PSNR-YUV **and** VMAF-NEG BD-rate from one set of encodes (our verified reconstruction against the anchor points already in the DB).
  - To screen many settings, use `FASTBD_FRAMES=150` (approximate against full-clip anchors), then confirm winners at full length.
  - Also `FASTBD_WORKERS`, `FASTBD_VMAF_SUBSAMPLE`.
- **Current quality protocol:** pinned VMAF v1.0.16_3d0h, every frame,
  aspect-preserving 1080 display geometry and 10-bit preprocessing, with
  PSNR-YUV. Model/preprocessing/tool fingerprints distinguish these curves
  from legacy NEG. Do not mix the two, or compare different frame counts as
  an acceptance test. See `eval/nceval/metrics.py`.
- **Screen cheaply:** `python3 -m nceval.tune search --metric-profile psnr-ms-ssim` uses native
  8-bit all-frame MS-SSIM with PSNR in a separate study identity. Use
  `--keep-streams` to retain gated compressed streams for finalist V1 scoring
  through `nceval.tune_rescore`; MS-SSIM is not a substitute VMAF result.
- **Selection follows the user's speed/quality tradeoff:** approximate exits
  and disclosed per-class/noise losses are allowed. The +3% class constraint
  remains a useful search filter, not a universal ban on faster presets.
  Report both quality metrics, actual native speed, and the largest losses;
  never label an outside-guard candidate a guard pass. Conformance remains
  mandatory. Freeze candidate selection before held-out VAL.
- **Headline anchors:** SVT M12 RTC is the quality/speed target for AV1 and
  HEVC. OpenH264 is the H.264 speed/reference target; openh264-high remains
  an additional comparison.

## Sanity report (run before every adoption decision)

Relative checks (a change vs our own previous default, averaged over clips)
let large bugs live for weeks: a CDEF gate that switched strong filtering
off on held-out content (+115% vs SVT on one clip, "disclosed"), an openh264
CBR harness missing its rate by 100–270%, a fixed-threshold H.264 skip gate,
broken AV1 64×64 intra transforms. The sanity report checks absolute
expectations instead.

```sh
cd eval
NC_NANOCODEC_BIN=<frozen build dir> NC_WORK=~/nanocodec-data/work/<you>/sanity \
NC_RESULTS_DB=~/nanocodec-data/work/<you>/sanity.sqlite \
systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0 nice -n 10 \
    python3 -m nceval sanity [--sets short,long-gop] [--only measure|checks] --workers 3
```

- Configuration: `eval/configs/sanity.json` (clips, encoders, thresholds).
  `measure` is an ordinary fingerprinted sweep, so only missing curves are
  encoded; `checks` reads the database and the kept bitstreams and writes
  `$NC_DATA_ROOT/reports/sanity-<date>.{md,json}`, flags sorted by severity.
- Checks: codec ordering per clip and rate half (AV1 ≤ HEVC ≤ H.264 at matched
  PSNR-YUV and VMAF v1, 5% tolerance); per-clip outliers vs SVT M12 RTC / openh264
  (> +15% on either metric); tool activity of our streams vs the reference's
  (skip, intra, CDEF/SAO/deblock, block/tx sizes, sub-pel phases); per-frame
  Y-PSNR decay over P chains (< −0.02 dB/frame sustained, not shown by the
  reference); harness self-checks (CBR rate misses > 15%, degenerate curves,
  anchor command lines vs documentation, clip sets without a source bitrate).
- **When:** before any adoption decision and after every milestone. Use a
  private `NC_WORK`/`NC_RESULTS_DB` so another agent's sweep never replaces the
  streams you are checking.
- **Flags are bugs to root-cause.** Never report a flagged outlier as a
  "disclosed" loss without a diagnosed cause.
- **Long GOPs are mandatory for inter/loop-filter/rate-control changes.** Every
  adoption decision for a change that affects inter coding, loop filters or
  rate control includes at least one long-GOP run: one key frame for the whole
  clip (`--single-keyframe`, structure tag `ip1key-tl1`; the `long-gop` sanity
  set and the `long` reference suite run it by default), so errors that
  accumulate over long P-frame chains are seen.

## Adoption rule: J_real (default since 2026-11-08)

Mark asked us to optimise for real quality, not metric artefacts. An
adversarial review found that the fixed-QP J below rewards our temporal QP
cadence (openh264/x264 at fixed QP are flat), is carried by two static clips,
covers the whole rate range while we target low rates, and ignores worst
frames, flicker and the key-frame pulse. J_real replaces it as the default
screening objective. Code: `eval/nceval/jreal.py` (terms, aggregation,
objective) and `eval/nceval/realuse.py` (runner, board). Change the code and
this section together.

- **Mode: real-use rate control.** Both sides run in CBR at the target ladder
  150/300/600/1200 kbps at 720p30, scaled by pixel rate (`cbr.clip_targets`:
  exponent `sweep.PIXEL_RATE_EXPONENT`) and capped at half the source bitrate;
  1 s buffer, intra period 300, 150 frames. A point is **rate-invalid**
  (`realuse.rate_valid`; coordinator, 2026-11-09) when it breaks the strict
  leaky bucket (peak > 1.5× the buffer) or when its average rate, our key
  loan excluded, overshoots the target by more than 10 % + buffer/window
  (+30 % for 150 frames at 30 fps). The allowance is the debt a 1 s buffer may
  legitimately carry at the end of a short window: static refinement bursts
  funded by the buffer read +8..+16 % over 150 frames on static_london_bus and
  converge to +0.7 % over 300 frames, in every codec. A rate-invalid point is
  reported as a rate-control failure (the board's rate-invalid column) but,
  against external anchors, stays on the curve: it is a real (rate, quality) point, usually
  a rate floor (openh264 RC and our H.264 cannot reach 150 kbps on fast 720p
  pans). Within a curve, a point with no more quality than a cheaper one is
  dropped for that metric. **In A/B comparisons of our own builds (every
  screen, and board rows whose bar is our own encoder) the rungs are paired**
  (coordinator, 2026-11-09): a rung where either arm's point is rate-invalid
  is not a valid real-use point, so it is dropped from both arms' curves
  before any term is computed, and counted as a compliance win (only the
  anchor's point was invalid) or loss (only the candidate's). Otherwise the overshooting arm buys quality with bits it was not
  allowed (H.264 headroom off reached 308/355 kbps for 150/300 targets and
  scored as the better arm). A candidate with more compliance wins than
  losses, J_real ≤ 0 and no guard tripped is BETTER even when its BD change
  is within noise. Dropped rungs can leave a clip under 3 points at the
  3-rung proxy-4 stage; it is then listed as missing for the BD terms.
  Against external anchors the rungs stay unpaired.
  Anchors
  use their own real-time rate control at the same targets:
  - openh264 (H.264 bar): openh264-harness `--bitrate K`, realtime, medium
    complexity, CAVLC, frame skip off;
  - SVT-AV1 M12 (AV1 and HEVC bar): `--rtc 1 --preset 12 --rc 2 --tbr K
    --buf-sz 1000 --buf-initial-sz 600 --buf-optimal-sz 600`, its own AQ;
  - x264 veryfast (H.264 context) and x265 superfast (HEVC context):
    `--tune zerolatency --bframes 0 --rc-lookahead 0 --no-scenecut --bitrate K
    --vbv-maxrate K --vbv-bufsize K`, default AQ, one thread;
  - VP9 and AV2 rows: our own HEVC / AV1 in CBR (their bars); VVC row: our own
    HEVC Default in CBR.
- **Metrics per point** (`metrics.real_metrics`, streamed, no YUV on disk):
  PSNR per plane per frame; VMAF v1 (native) and VMAF v0.6.1 NEG per frame in
  one libvmaf pass; float MS-SSIM on every 4th frame (sequence mean only).
  XPSNR is not in J_real.
- **Point terms** (key frames = the frames the bitstream marks as key):
  - worst-1 %: mean of the lowest ⌈1 %⌉ of P-frame PSNR-Y and VMAF NEG
    (150 frames: the single worst P frame);
  - flicker: mean |PSNR-Y(i) − PSNR-Y(i−1)| over consecutive pairs with no key
    frame;
  - first-key pulse: the first key frame's PSNR-Y − median P-frame PSNR-Y.
    **Report only** (coordinator, 2026-11-09): with a 10 s key period a
    150-frame clip holds only the session's first key, which may stand out;
    forcing it down to the inter level loses J_real badly on crowd and static;
  - periodic-key pulse: mean over the keys after the first of PSNR-Y(key) −
    median of the 8 P frames before it (`jreal.PULSE_NEIGHBOURS`). It needs
    keys inside the clip, so it comes from a **periodic-key pass**: 2 s key
    period (`realuse.PERIODIC_KEY_SECONDS`; keys at 0, 60, 120 of 150 frames
    at 30 fps), one clip per class, the two lowest ladder rungs. The board
    runs it for every row and anchor; a screen runs it on the deciding
    stage's clips before it passes a candidate (BETTER or neutral) and
    decides again.
- **Clip terms** (test vs anchor, achieved kbps on the rate axis, PCHIP BD with
  the reliable-overlap rule, ≥ 3 points):
  - `bd_m` full-overlap BD-rate and `low_m` lower-rate-half BD-rate (the
    half of the overlap below the anchor's log-rate midpoint;
    `bdrate.bd_rate(low_half=True)`) for m in PSNR-YUV, VMAF NEG, MS-SSIM
    (as −10·log10(1 − x)); VMAF v1 is reported, not used;
  - `bd_worst_psnr_y`, `bd_worst_vmaf_neg`: BD-rate on the worst-1 % curves;
  - `d_flicker`, `d_first_pulse`, `d_periodic_pulse`: test − anchor flicker,
    |first-key pulse| and |periodic-key pulse| (dB), interpolated in log rate
    and averaged over the rate overlap;
  - Q_full = mean(bd_PSNR-YUV, bd_NEG, bd_MS-SSIM); Q_low likewise on `low_m`.
- **Buffer compliance (reported beside BD, never inside it;** coordinator,
  2026-11-08, after openh264 won static clips' first key frame with 1.4–2.6 s
  of target rate in a 1 s buffer**):** each point is replayed through the strict
  CBR leaky bucket (`cbr_stats.replay_buffer`: drain = target, the shared 1 s
  buffer, the same model as our rule). `overruns` counts frames after which it
  held more than its capacity; a point whose peak exceeds 1.5× the buffer
  (`jreal.NONCOMPLIANT_FULLNESS`) is **non-compliant**. The board shows overrun
  frames and non-compliant points for ours and the anchor; a weakness in a
  class where the anchor curve is non-compliant on some clip is marked
  "anchor non-compliant on n/m clips" and ranked after every compliant cell,
  so it does not drive decisions.
- **Aggregation:** every term is reported as its **class-balanced mean**
  (mean over content classes of the mean over that class's clips; the
  headline), the plain mean, the **median clip**, per-class means, the count
  of clips worse than the anchor, and the clips with no value (listed, never
  dropped silently).
- **Objective:**

  J_real = (CB(Q_full) + CB(Q_low)) / 2 + k · dCPU

  CB = class-balanced mean; dCPU = callgrind instruction change (%; the
  geometric mean over `tune.COST_CLIPS`: crowd, bodycam and static since
  2026-11-09), as in
  the fixed-QP rule (`nceval.screen --dcpu PCT`; omitted = 0, say so),
  weighted 2:1 Jetson:host where both are measured; k = 0.6 by default
  (Fast and engine changes), 0.1 for Default quality arms (`nceval.screen
  --k 0.1`; "Preset roles" below).
- **Guards** (reject whatever J_real says; class-balanced):
  - any class's Q_full or Q_low > +3 %;
  - bd_worst_psnr_y or bd_worst_vmaf_neg > +2 %;
  - d_flicker > +0.05 dB;
  - d_periodic_pulse > +0.25 dB (the first-key pulse is never guarded);
  - buffer: more non-compliant points than the anchor (a count: decides at
    every stage);
  - rate (paired comparisons): more compliance losses than wins (a count:
    decides at every stage).
- **Decision per stage** (sigma = the stage's error, margin = 2 sigma): WORSE when
  J_real − margin > 0 or a BD guard exceeds its limit by more than the margin;
  BETTER when J_real + margin < 0 and no guard trips; otherwise move on. The
  flicker/pulse guards decide only on the whole set. On the whole set
  (sigma 0): any guard → WORSE, else J_real < 0 → BETTER.
- **Staging and cost:** the screen stages (proxy-4 at 60 frames on the outer
  three targets → proxy-6 → the 18-clip TRAIN proxy; `--clips val`:
  val-proxy-5 → all natural VAL clips, full gate) with the fixed-QP stage
  sigmas, **provisional** until 20 `--all-stages` real screens in
  `screen-cache/history-real.jsonl` re-derive them. Every point is cached by
  binary, flags, clip, target and metric protocol (`work/realuse/`), so
  anchor curves are encoded once per anchor build; only uncached points are
  priced (`realuse.REAL_COST_FACTOR`: a full-gate real point costs about 3×
  the fixed-QP model), and an over-budget stage splits into class-balanced
  parts.
- **Content classes:** J_real's class balance weighs every content class in
  the set equally, so the TRAIN proxy's **texture** class (pristine fine
  texture, added 2026-11-09 after the adversarial review found HEVC losing
  badly to x265 on Riverbed/TreesAndGrass/MountainBike/ParkJoy) counts as
  much as any camera class. It enters at the full TRAIN stage (proxy-4/6 are
  unchanged, so their learned sigmas stay valid); the full-TRAIN confirmation
  is required anyway. Sources: AOM CTC / Xiph y4m in
  `~/nanocodec-data/clips/pristine/` (registered in the inventory), clips at
  ≤ 720p, 130 frames.
- **Held-out robustness set `adv12`:** the adversarial review's 12 pristine
  AOM CTC clips (`~/nanocodec-data/clips/adv12.json`), never used for
  tuning or screening. `python3 -m nceval.realuse board --clipset adv12
  --rows ...` boards it (rows in `work/realuse/board-adv12/`, page
  `reports/realboard-adv12-<date>.md`); report it beside the VAL board at
  milestones.
- **Adopt** on a BETTER TRAIN screen (≥ proxy-6), confirmed by the VAL screen
  and the long-GOP check as before. Targeted features keep their rule, judged
  on J_real terms.
- **Fixed-QP proxy:** `nceval.screen --mode cqp` is the old fast screen. It is
  labelled FIXED-QP PROXY in its output and JSON (`"mode": "cqp-proxy"`): use it
  to rank many ideas, never as adoption evidence.
- **J_real scoreboard:** `python3 -m nceval.realuse board --binary BIN --rows
  nanocodec-h264 [--phase anchors]` (one row per run keeps it under 30 min;
  `--phase anchors` measures and caches a row's anchors first). It writes
  `work/realuse/board/<row>.json` and the page
  `$NC_DATA_ROOT/reports/realboard-<date>.md` from every stored row
  (`python3 -m nceval.realuse render` rewrites it).

## Preset roles: Default = quality point, Fast = speed point (2026-11-08)

Mark: "fast → non-fast should be at least 1.5x slower"; speed vs quality is a
matter of finding points on the Pareto front of the registered parameters.

- **Default** is the quality point. Changes are judged with a low CPU weight
  (k = 0.1 in J_real / the cqp J since 2026-11-09; 0.2 before), the class and
  worst-1%/flicker guards unchanged. No CPU cap applies to Default.
- **Fast** is the speed point and carries the CPU bar: HEVC/AV1 Fast ≤ SVT
  M12 --rtc native CPU on the Jetson. It is judged with k ≈ 0.6–1.5 and may
  lose a few % BD overall. Its quality bar is the external anchor
  (coordinator, 2026-11-09): every class's J_real quality and quality_low
  <= 0 vs SVT M12 rtc (H.264: openh264), worst-1%/flicker/pulse guards vs
  that anchor, and per-class worst-1% BD (PSNR-Y and VMAF NEG) vs the
  anchor no more than +5 points over today's shipped Fast's value (a fixed
  allowance, recorded in `work/presets2/fast_worst.json`; an improving
  Default does not tighten Fast; coordinator, 2026-11-09).
- **Ratio:** Default ≥ 1.5× Fast single-core instructions (host callgrind,
  `tune.COST_CLIPS`; report both the scoreboard QP and a low-rate QP, e.g. AV1
  q220 / HEVC 42), confirmed on the Jetson.
- **How points are found:** `nceval.tune search` over the codec's CPU/quality
  params (multi-objective TPE, cheap exploration with `--frames 60` on a
  6-clip `--train-clips` subset, `--class-guard 6`, `--seed-trials` with known
  points, resumable `--timeout` slices); frontier candidates are confirmed by
  `nceval.screen` (cqp proxy-6, then the real-use J_real screen) and a
  long-GOP run before landing. A preset that pins parameters away from a
  new Default (e.g. AV1 Fast after ad3a648) lists them explicitly, so it
  stays byte-identical when the Default moves.

## Adoption rule (quality vs CPU): fixed-QP proxy J

Superseded as the default by J_real (above); kept for `--mode cqp` proxy
screens, the hard caps and the per-codec bars, which still apply. Default-preset
changes used to minimise J = dBD + k * dCPU, with k = 0.6 (Mark, 2026-11-08):
- dBD: mean of PSNR-YUV and VMAF v1 BD-rate (%) vs the current default, TRAIN then VAL.
- dCPU: single-core instruction change (%), host callgrind, confirmed on the Jetson.
- Adopt when J < 0, i.e. at least 0.6% bits saved per 1% CPU added.
- Land fast: once a gated TRAIN screen (both metrics, 150 frames, >= 6 clips) gives J < 0 with
  no class worse than about +3%, land it as the default immediately. Confirmation follows:
  VAL-150 staged (`python3 -m nceval.screen --clips val ...`: 150 frames, outer 3 QPs, full
  gate) plus one long-GOP clip; revert at once if either fails. Full-length VAL sweeps are
  milestone-only.
- Staged decision rule (`nceval.screen` stages):
  - proxy-6 gives J <= -1: land at proxy-6; full TRAIN, run as two halves, is the confirmation;
  - -1 < J < 0: run full TRAIN as two halves of 15 minutes or less each and decide on those
    (`nceval.screen` splits any over-budget stage, proxy or whole set, into as many
    class-balanced parts as needed to fit, and always writes `--json`, with
    `"status": "refused"` or `"error"` and the reason if it stops);
  - J > 0: reject at proxy-6.
- Targeted features (a mechanism that engages only on one kind of content, e.g. the
  CBR refinement-gain cap on static/noisy scenes; coordinator, 2026-11-08): adopt on
  TRAIN-neutral (staged screen within noise, no class over +1% on either metric) plus a
  clear win on the targeted set (named clips, all codecs it affects); VAL and a long-GOP
  check follow, as above.
- Hard caps first: H.264 <= 1.2x openh264 native CPU per class; HEVC/AV1 Fast <= SVT M12
  --rtc (the cap applies to Fast, not Default: see "Preset roles"); no content class worse
  than about +3% on either metric.
- VP9 and AV2 bars (Mark, 2026-11-08): AV2 no worse than our own AV1 (BD <= 0 vs
  nanocodec-av1, same preset class); VP9 similar to our own HEVC (BD ~ 0 vs
  nanocodec-hevc). CPU, ASSUMED until Mark says otherwise: each takes its counterpart's
  bar (AV2 like AV1: <= SVT M12 --rtc; VP9 like HEVC). The scoreboard rows use exactly
  these anchors.
- VVC bars (Mark, 2026-11-09): J_real <= 0 vs our own HEVC Default at first, aiming for
  <= -10% as tools mature; CPU <= ~1.3x our HEVC Default, rate-matched, Jetson:x86
  weighted 2:1; decoder bit-exact with FFmpeg native vvc and VVdeC on our streams (no
  10-bit, so no full Main 10 conformance). The VVC scoreboard row uses nanocodec-hevc.
- Every quality/CPU heuristic is a registered param, so a later joint Pareto search can pick
  presets at other trade-offs; k only decides today's default.

## Syntax-coverage stress test (random legal decisions)

Our encoder and decoder share prediction code, so a bug on a path normal mode
decision rarely takes (AV1's MV-reference scan next to 8x8 inter blocks, fixed
in 5afca23) agrees with itself and passes every BD run. The stress test makes
the encoder take those paths and checks the result against the standard
decoders.

- `--param debug.random_decisions=<seed>` (test only; output is meaningless as
  compression) replaces the engine's partition, prediction-mode, vector and
  block-QP choices with seeded random legal ones: every block size down to
  the codec minimum, intra blocks in inter frames, cheap/random/far/sub-sample
  vectors, random H.264 sub-block motion and QP offsets. Backends randomise
  their own syntax choices (vector signalling, transform sizes/splits, skip,
  loop-filter parameters) in `CodecBackend::enable_random_decisions`, each in
  its own debug module. H.264 (`nc-h264/src/backend/stress.rs`):
  `cabac_init_idc`, deblocking idc and alpha/beta offsets per slice;
  `I_16x16`/`I_NxN` with every allowed luma and chroma mode; random inter
  partitions and partition vectors, 4x4/8x8 transform, dropped residual and
  skippable macroblocks coded as `P_L0_16x16`. (Sub-8x8 sub-macroblock types
  and `Intra_8x8` are outside the H.264 subset.) HEVC
  (`nc-hevc/src/backend/stress.rs`): per slice the deblocking override (off
  or random beta/tc offsets) and SAO luma/chroma flags; per CTB SAO merge or
  random off/edge/band parameters; any intra luma and chroma mode; random
  intra and inter transform trees; merge (any matching `merge_idx`) vs AMVP
  (either `mvp_idx`); residual dropped per plane and TU (cu_skip /
  `rqt_root_cbf` 0). The stress parameter sets widen the transform depths and
  enable deblocking overrides. (No `cu_qp_delta`, `cabac_init_flag`, AMP or
  NxN in the HEVC subset.) AV1 (`nc-av1/src/backend/stress.rs`): per frame
  chroma `delta_q`, deblocking levels and sharpness (with
  `av1.loop_filter=1`), CDEF damping/strengths and per-superblock `cdef_idx`;
  any supported intra luma mode on key and inter frames, `CfL` with random
  slopes; NEAREST/NEAR/GLOBAL/NEWMV (NEWMV from any reachable `RefMvIdx`) for
  the engine's vector; random inter transform trees (`TX_MODE_SELECT` in
  every inter frame); residual dropped per plane (`skip`). (No block
  `delta_q`, angle deltas or other chroma modes in the AV1 subset.) At 0 (the default) nothing changes, byte for byte.
- Every seed also takes one combination of the real-use features
  (`eval/nceval/stress_matrix.py`): structure (flat, 2 layers, 3 layers
  adaptive, 3 layers fixed, LTR with a reported loss, intra refresh at
  periods 7 and 4), rate (fixed QP, CBR starved or generous) and, for AV1,
  `av1.loop_filter` 0/1. That is 21 combinations (42 for AV1); any that many
  consecutive seeds cover all of them at every size (128x96, 136x104,
  200x120, 1884x64), 12 frames each.
- `tools/ci/syntax_stress.py --quick` (16 seeds, 192 streams, under a minute;
  part of the full `tools/ci/check.sh`) and `tools/ci/syntax_stress.py --seeds
  1-500` (the nightly sweep). Every stream must match the reconstruction by
  per-frame hash in both standard decoders and our own. A failure keeps the
  stream under `$NC_WORK/syntax-stress/` and prints the reproducing command.
- Validation: with 5afca23 reverted, `--quick --codecs av1` fails 12/12
  streams (aomdec "corrupt frame", dav1d invalid data). Normal encodes never
  showed the bug.
- Run it after any change to syntax, prediction, transforms, loop filters or
  the decoder, and treat every failure as a conformance bug.

## Measure speed

- **Instruction counts (load-independent, preferred):**

  ```sh
  valgrind --tool=callgrind --callgrind-out-file=cg.out <binary> encode --codec h264 \
      --input ~/nanocodec-data/clips/quick/crowd_mot17_09.yuv --width 1280 --height 720 \
      --fps 30 --qp 36 --frames 20 --intra-period 300 --output o.264
  callgrind_annotate --inclusive=yes cg.out | head -40
  ```

  - openh264-baseline on the same command (via `openh264-harness`, `--complexity medium --cabac 0 --background-detection 1`, other features 0) is **44.3M instructions/frame**.
  - Callgrind counts each byte of a rep-store fill (`memset`) as an instruction, so confirm memset-driven "wins" with Jetson or perf timing (afaa553: -5.7% callgrind, +2.3% Jetson CPU, reverted).
- **Jetson instruction and cycle counts (load-independent on ARM):**
  `tools/dev/jperf.py` reads the hardware counters of each run
  (`perf_event_open`; the Jetson has no perf or valgrind). From its repo copy:

  ```sh
  python3 tools/dev/jperf.py --rounds 3 --input s/static720.ivf --input s/crowd720.ivf \
      bins/base bins/cand -- decode --codec av1 --input {} --output /dev/null
  ```

  Which number to use:
  - **Instructions**: exact run to run for a deterministic command, so one
    round shows a 0.05% change. Use them to judge small ARM CPU changes and
    to bisect; they are the ARM counterpart of host callgrind.
  - **Cycles** (minimum of 3+ rounds, ~0.5% spread): they also show cache,
    branch and memory effects that instruction counts miss. Confirm a change
    with them when it alters memory access or branching, not just
    instruction count.
  - **Wall time** (`jetson-timed`, `nceval speed`): for absolute speed and
    final rate-matched comparisons only. On the shared board it moves ~1%
    between runs, so it cannot settle a sub-1% question.
- **Off means free (hard rule).** A lever that lands switched off, or any
  change that should leave default encodes alone, must cost nothing at
  defaults: identical streams, x86 callgrind instructions within layout noise
  (a few 0.01%), Jetson jperf instructions the same and cycles (min of 5)
  within their spread. Check it before landing, against the parent commit:

  ```sh
  tools/dev/offpath_ab.sh --jetson HEAD            # your commit vs its parent
  tools/dev/offpath_ab.sh --jetson --head C crates/nc-av2   # landed C, re-measured at HEAD
  ```

  It prints both measurements for six codecs at Default and Fast. When the
  off path costs something, keep the work per block or per frame, not per
  coefficient or per sample: test the flag once and dispatch to a
  specialised walk (a `const` generic or associated const, or a separate
  function), keep hot structs and per-block state the same size, and move
  the lever's code into `#[cold]` or `#[inline(never)]` helpers.
  aa2013a1 (`av2.parity_hiding`, off) cost +1.2% x86 / +0.9% Jetson AV2
  encode through a per-coefficient tally in the shared coefficient walk.
- **Wall/CPU time:**
  - `python3 -m nceval speed --clip <clip> --encoders ... --core 6 --runs 5` on the PC;
  - the same on the Jetson with `--core 3` from its repo copy, with `NC_DATA_ROOT=/home/mark/nanocodec-data`;
  - quiet machine only.

## Tunable parameters and tuning

- **Every heuristic threshold or multiplier is a registered parameter**, not a
  bare constant. Declare it in a `param_group!` in
  `crates/nc-encoder/src/params.rs` (engine), with name, default (the
  hand-tuned value), range and a one-line "what raising it trades". Read it
  once per encoder into the typed struct, never per call. Defaults must keep
  output byte-identical when a constant is migrated, and a lever that is off
  must cost no CPU ("Off means free" under "Measure speed").
- **Horizon-dependent parameters need long trials.** The QP cadence and other
  rate-control horizon parameters pay back over many frames: a 30-frame
  realuse trial understated an AV1 cadence change about 10x (+0.32% J_real at
  30 frames, +3.2% at 150), far beyond the ~0.7x BD compression measured for
  generic configs. Tune and screen them with trials of 150 frames or more.
- **List them:** `nanocodec params`.
- **Set them:** `--preset NAME` (built-in files in `presets/`), then
  `--params FILE` (`name = value` lines), then `--param name=value`; later
  settings win.
- **Tune them** with `eval/nceval/tune.py` (Optuna multi-objective TPE):

  ```sh
  cd eval
  python3 -m nceval.tune search --codec hevc --binary BIN --params a,b,c --trials 100 --workers 8 --noise-guard
  python3 -m nceval.tune front --study NAME
  python3 -m nceval.tune write-presets --codec hevc --study NAME --trials 41:fast,77:better
  python3 -m nceval sweep --clipset ~/nanocodec-data/clips/main.json --split val --encoders nanocodec-hevc,nanocodec-hevc@candidates/hevc-fast --workers 8
  ```

- `--noise-guard` is the strict no-loss option: all six TRAIN synthetic-noise
  clips use their clean references. The natural clips alone contribute BD-rate;
  noise must preserve best measured quality and quality at baseline-covered
  pixel-rate-scaled 200/400 kbps on both metrics. Class guards still apply.
  Missing candidate coverage rejects the trial. New protocol/build/input
  identities require a new study; never resume old studies across changes.
  For the current efficiency-first search, natural-only PSNR/MS-SSIM screening
  defers all six clean-reference noise curves and full V1 scoring to finalists.
  The protocol and selection rule must be frozen before launch; do not silently
  change an active study. `--noise-report` is another explicit option, but still
  measures noise every trial. Reuse matching cached baselines and retained
  streams; do not recompute completed curves merely to change a report.
- **Held-out rule (strict):**
  - search on the TRAIN proxy only;
  - freeze the selection policy before VAL; apply all feasibility guards before
    ranking or constructing a Pareto front (the overnight AV1 policy ranks all
    feasible trials using its recorded GOP300 cost limits);
  - report their full-length VAL BD-rate beside the train number;
  - TEST stays sealed (coordinator runs it at milestones).
  - VAL is slightly contaminated (bodycam_airport is in the quick suite).
- Studies and anchors live in `~/nanocodec-data/tuning/`, and resume where
  they stopped. Details and results: `docs/handoff/tuning.md`.
- **Cheaper searches** (`docs/handoff/search.md` has the method and numbers):
  - `--ladder 30x3,60x4` measures each trial at 30 frames on the outer three
    QPs first and stops it there when a finished trial beats it by 2 sigma
    on every objective (or a class guard is exceeded by 2 sigma); the last
    rung must equal `--frames` x4. Rung sigmas live in
    `nceval/ladder.py::RUNG_SIGMAS` (measured by the AV1 fidelity study);
    a rung without one is refused. A 30x3 rung costs 0.375 of a 60x4 trial,
    so it pays only while more than about 40 % of trials stop there
    (`python3 -m nceval.tune stats --study NAME` reports the rate, the
    study's own rung sigmas, duplicates and surrogate front hits). Stopped trials complete with their rung
    values (marked `pruned_at_rung`) and never enter a front or a preset.
  - The ladder also dedups: a trial whose first-rung streams are
    byte-identical to an earlier trial's reuses its result
    (`duplicate_of`). The first rung must exercise every searched parameter:
    a parameter acting only after its frame count (GOP, key, ladder
    parameters) needs a first rung of full length.
  - `--surrogate-every 3` (the default; 0 = TPE only): every third trial
    (after 20 finished) is the surrogate model's proposal instead of TPE's (`nceval/surrogate.py`;
    `python3 -m nceval.surrogate validate --study NAME` reports its held-out
    error on any study).
  - `--objective realuse` searches with the adoption rule's measurement
    (`nceval/tune_realuse.py`): each trial codes the clips in CBR on ladder
    targets (default 30 frames on targets 0,3, the lowest and highest;
    `--frames`, `--real-targets 0,1,2,3` for more), the default
    configuration is the anchor (measured once, cached per point);
    objectives are class-balanced J_real Q_full and Q_low and the CPU ratio,
    and every J_real guard is a constraint (class Q within `--class-guard`,
    worst-1 % BD, flicker, buffer compliance; the periodic-key pulse is left
    to the J_real screen of the selected presets).
    `--flicker-objective` makes the objectives J_real quality, dFlicker vs
    the default (dB) and CPU; `--flicker-anchor svtav1-m12` (or another
    anchor family) adds the constraint "flicker no worse than that encoder
    at matched rate". Trial points are cached by parameters and a trial a
    slice cut short is retried with the same parameters by the next slice
    (Optuna heartbeat, `tune.TRIAL_RETRIES`), so slices always progress.
    `--ladder` takes real-use rungs measured against 150 frames on all four
    targets (`tune_realuse.REAL_RUNG_SIGMAS`: 30x2, 30x3, 30x4), e.g.
    `--frames 150 --real-targets 0,1,2,3 --ladder 30x2,150x4`. 30 frames
    ranks like 150 but compresses BD (pairwise error about 3 %): confirm a
    30-frame front at 150 frames. Cost per trial: see
    docs/handoff/search.md.
  - `--warm-start STUDY,...` seeds the sampler with earlier studies'
    finished trials (marked `warm_start`, never on a front).
  - **Fidelity (AV1, 2026-11-08):** 60 frames on 6 clips ranks like 150 frames
    (Spearman 0.98 PSNR, 0.96 VMAF); 30 frames does not (VMAF 0.77). Short
    runs are optimistic for lossy settings, most for skip/intra gates:
    confirm every front member at 150 frames (proxy-6, then TRAIN) before
    J_real.
  - Fidelity study: `python3 -m nceval.fidelity measure|cost|analyse` measures
    configurations once at 150 frames with per-frame data and derives every
    cheaper fidelity (30/60 frames, 3/4 QPs, clip subsets, VMAF subsampling)
    from the same encodes: our encoder is prefix-causal at fixed QP (the
    first N frames of a longer encode are byte-identical to an N-frame
    encode), and callgrind `--dump-after` on `Encoder::encode_frame` gives
    every frame's instructions from one run.

## Inspect a stream (standard stats map)

- AV1, any encoder: `python3 -m nceval.streamstats STREAM.ivf --source SRC.yuv --width W --height H [--json frames.json]` (run from `eval/`).
  - Gives per-frame and per-clip bits by category, area by block size and mode, skip share, transform sizes, MV statistics, qindex and PSNR.
  - Needs `aom-inspect`, built with `tools/anchors/build_anchors.sh aominspect`.
- Matched-size comparison against SVT M12: `python3 -I tools/dev/compare_av1_svt.py <nanocodec> <out_dir> clip=svt_qp ...`. See `docs/analysis/av1-vs-svt.md` for an example.

## Kernels

- **Every SIMD kernel has a scalar reference.** `cargo run --release -p nc-checkasm` checks bit-exactness; `-- --bench` gives timings.
- **Comparison with SVT-AV1's own kernels and assembly:** `tools/bench-svt/` (`run.sh`, `ASM.md`).
- **Conventions:** see `docs/ARCHITECTURE.md` §8 "Kernels and dispatch".

## Clips

- **Extraction:** `eval/clipset/extract.py`. It enforces the 50%-of-source-bitrate rule and the scene-cut guard; list known cuts to split clips at them.
- **Inventory:** `~/nanocodec-data/inventory/`.
- **Synthetic noise:** `eval/clipset/add_noise.py`.

## Parallel fixed-grid candidate validation

Use `nceval.tune.measure_fixed_grid` for a frozen candidate and explicit per-clip
frame/QP grids; it performs no calibration, instruction probes or QP expansion.
Each clip runs serially inside its own directory, retaining compressed streams
and gate/hash provenance by default. Completed curves publish `curve.json`
atomically with frozen evaluation/build/protocol, codec, overrides, source and
clean-reference fingerprints, frame/grid and optional own-decoder SHA identity.
The caller must select an **identity-scoped work directory** and handle resume
selection explicitly; this API never trusts existing files as cached results.

```python
from pathlib import Path
from nceval.tune import FixedGridJob, measure_fixed_grid
from nceval.codecs import Codec

jobs = [FixedGridJob(clip, frames=150, quantizers=(182, 205, 228, 252))]
curves = measure_fixed_grid(
    Path("/frozen/nanocodec"), Codec.AV1, jobs, frozen_overrides,
    Path("/results/frozen-candidate-protocol-id"), workers=3,
    own_decoder=Path("/frozen/nanocodec"))
```

Workers must be 1–8; choose concurrency within the allocated CPU/RAM budget
(e.g. 3–4 workers under a 4-CPU/16-GiB scope), accounting for decoder and metric
subprocesses. Set BLAS/OpenMP thread counts to 1 before Python imports. Points
are streamed (no VMAF display files; `NC_VMAF_RAM_ROOT` is gone) and CPU use is
bounded by the shared slots. A failure stops submission and cancels pending work; running clips finish
cleanup before the original failure propagates. No subprocesses are forcibly
terminated. The optional own-decoder gate hashes our decoder's output into the same
per-frame comparison as both standard decoders and the reconstruction.
