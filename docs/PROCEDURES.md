# Procedures

Which tool to use and when. Module docstrings and `docs/handoff/` hold the
detail.

## 1. Judgement over procedure (read this first)

This file is not a checklist. Before each measurement ask: what decision does
it inform, and what is the cheapest evidence that settles it? Do that and stop.

- A quick direct probe that kills a weak idea beats a long pipeline that
  confirms it slowly. Size every run to its decision; no run may take more
  than 30 minutes of wall time (aim for under 10): cut or split it instead.
- **Never overfit.** Adoption decisions come only from the pool levels on
  the day's rotating draw (the default screen, below); fixed clip sets only
  rank ideas. Checks that
  cover a known risk run first: anything touching frame structure,
  references or rate control runs `static_recovery` and a long single-key
  run before any screen.
- Exact changes (refactors, byte-identical speedups) need proof they are
  exact (identical streams, instruction counts), not quality screens.
  `tools/dev/preset_identity.py OLD_BIN NEW_BIN` compares every codec's
  Default and every shipped preset (three clips, CBR at two rates, fixed QP).
  Build OLD_BIN from the same rebased head as NEW_BIN minus your change:
  a base from before a rebase shows other landings as false differences.
  Stream hashes are cached by content (binary bytes, arguments, clip bytes read,
  environment, CPU; `~/nanocodec-data/cache/preset-identity`, failures never
  stored), so a landed base is encoded once; `--changed-only` checks only the
  codecs the commits' diff reaches (the landing conformance's crate-graph plan;
  clean stamped builds only); `--no-cache` encodes everything.
- **Shared first** (CLAUDE.md): a unification that moves a codec onto the
  shared mechanism or default is adopted at equal or slightly worse J (L3
  within about +0.3 %, no guard tripped); say so in the commit.
- The checks in section 4 each catch a specific kind of mistake. Run the ones
  that could catch a mistake in *this* change; skip the others and say so in
  the report.
- If a rule here costs far more than the mistake it guards against, use your
  judgement and say why. If a rule is wrong in general, change it here.

## 2. Hard safety rules

- **Speed and quality are measured on the same encodes (owner, 2026-11-23, hard rule):
  "NEVER must we combine measurements of completely different things like this; it's
  absolutely forbidden from now on."** Any chart, table or decision that puts a speed
  beside a quality times exactly the encodes it scores: the same rate mode and buffer,
  clips, frames, key structure and build type (a subset of them for cost, never another
  mode). A CBR chart times CBR, every encoder in its own CBR form; a fixed-QP chart may
  time fixed QP. Until 2026-11-23 every CBR chart was timed at fixed QP on three training
  clips (all encoders, references included): those speeds are fixed-QP speeds. The CBR
  charts' one definition is `eval/nceval/chart_timing.py` (the timing jobs are the
  quality job list's own, filtered); `eval/tests/test_chart_timing.py` fails on any
  difference in rate mode, buffer, clips, frames or key structure, and on a stored plan
  that is not the chart's CBR encodes.

- **Waiting for a job (hard rule): never loop on `pgrep -f PATTERN`.** The
  waiting shell's own command line contains PATTERN, so the loop matches itself
  and every other such loop, and never ends: on 2026-11-13 there were 37 of
  them, up to 37 hours old, and one agent lost most of an hour to them and
  corrupted a manifest when its "finished" batches overlapped. Instead:
  - run the step in the foreground with a `timeout`, or
  - start it in the background and wait for the harness's completion
    notification, or
  - record its PID and wait on that:
    `job > job.log 2>&1 & pid=$!; ~/nanocodec-data/bin/nc-wait "$pid" 1800`
    (`tail --pid`, exit 124 on timeout).
  `tools/dev/land.sh` already blocks until its verdict: run it once and read its
  exit status; do not poll for it. Never start a second batch that writes the
  same output (manifest, hashes, results file) before the first has exited.
- **Our files have our names (owner, 2026-11-21).** Everything of ours lives under
  `~/nanocodec-data`, the repo, or a name starting `nanocodec`, never loose in `$HOME`,
  `/` or `/tmp`. On 2026-11-21 there were 682 leaked `nc-metrics-`/`nc-point-`/`nc-dec-`
  directories in /tmp, and stray `~/lens2..8` and `~/rdcdf`.
  - **Python temporary files** go through `nceval.tempdirs` (`temp_dir`, `mkdtemp`,
    `named_file`, `mkstemp`). They land under `$TMPDIR/nanocodec-<user>/`, named
    `nanocodec-<what>-<pid>-…`. Context managers remove them on exit and on error. A
    killed process cannot, so every process's first use sweeps entries over 3 h old
    whose pid is gone.
  - **The eval tests' temporary paths** (pytest's `tmp_path`, `tempfile`) go there too
    (`eval/tests/conftest.py`).
  - **Shell `mktemp`** takes a `"${TMPDIR:-/tmp}/nanocodec-<what>-XXXXXX"` template.
    **Rust tests** name their temporary paths `nanocodec-…`.
  - **Outputs** go to an explicit absolute path or under `~/nanocodec-data`. Never use
    a relative default, which lands in whatever directory a tool was started from.
  - **Enforcement:** `tools/ci/check_names.py` (in `check.sh`) fails on any of these.
    The rented boxes keep their own layout (`~/ncbox`, `~/jobs`): ours, remote.
- **Shared checkout:** `~/stuff/cribbinsb/nanocodec` is a read-only
  mirror refreshed by the coordinator. Never edit, stage, check out, reset or
  stash in it. Work in your own worktree (`~/nanocodec-data/worktrees/<area>`)
  and build into your own `CARGO_TARGET_DIR` (`~/nanocodec-data/targets/<area>`);
  point the harness at it with `NC_NANOCODEC_BIN=.../release`.
- **Measuring an existing commit:** `NC_NANOCODEC_BIN=$(tools/dev/binary_for.sh
  <commit>)`, never a compile. Every landed head's gate CLI (and `nc-checkasm`) is
  copied by `land.sh --verify` into `~/nanocodec-data/charts/builds/<commit>/`
  (chart_refresh's layout; the newest 20 plus those the results records name are
  kept, `tools/dev/build_cache.py`); a commit takes the oldest cached build among the
  commits since its build inputs last changed (its canonical commit, so docs- and
  Python-only heads share one build, its stream keys and its aarch64 twin), else a
  cached build with the same sources, else the canonical commit is built on the build
  box (`--exact`: the commit's own build, for a release). Concurrent requests for one
  build share it. aarch64 boxes that only code streams (aws_measure, encode rounds) run
  the gate-profile aarch64 build (~1 min warm on the build box, against 5-11 min for the
  fat-LTO release build; identical streams); CPU timing keeps the release build. Build
  your own target dir only for code you have changed, and then on the build box.
- **Landing:** only through the shared checkout's `~/stuff/cribbinsb/nanocodec/tools/dev/land.sh`,
  run in your worktree (below). Never `merge
  --ff-only` by hand, `update-ref`, `branch -f` or push to
  `main`.
- **Every commit is reviewed before it lands (owner, 2026-12-04)** by Astra; land.sh refuses
  a change without its recorded LAND (section 3, "Landing": the review gate).
- **Conformance is checked right after landing, not in evaluation.** `land.sh --verify` runs
  `tools/ci/landing_conformance.py` for every change that can alter a stream:
  short streams of every shipped preset of every codec must decode bit-exact
  (per-frame hashes against our reconstruction) in both standard decoders
  and our own. Evaluation (screens, boards, sweeps, charts, tune) never
  decodes our streams; it scores the reconstruction. Report or adopt numbers
  only from stream-verified heads (`run/verified-streams-head`).
- **Disk:** the work directory has a 100 GiB budget and 200 GiB must stay free
  (enforced by `eval/nceval/diskguard.py`). Keep only bitstreams; never write
  decoded/recon YUV files (measure through `nceval.point`, which streams);
  symlink clips, never copy them; delete scratch when done.
- **Never write to `/mldata`**, except long-term nanocodec datasets under
  `/mldata/nanocodec-datasets/<name>/` (owner, 2026-12-03: "you can put persistent data in a
  folder on /mldata as long as it's well named. Anything that counts as a 'dataset' for long
  term use can live there, it's not free space to crap on but it doesn't count against your
  budget on the main disk"). Each dataset has a README.md: what it is, the exact commands and
  commits that made it, its schema, size and date. It is listed in `eval/nceval/datasets.py`
  and in `tools/dev/retention.toml`'s dataset comments. Reconstructions are kept compressed.
  Nothing regenerable in minutes that nobody reuses, and no scratch or staging, goes there.
- **Processes:** stop only your own, by PID. Never `pkill -f <pattern>`: it
  kills other agents' runs and your own shell.
- **Memory:** run heavy jobs (sweeps, screens, sanity, land.sh) inside
  `systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0`, without
  `/dev/shm`. Run every cargo build, test and clippy through
  `~/nanocodec-data/bin/cargo-capped <cargo args>` (`tools/dev/cargo-capped.sh`):
  at most 4 builds machine-wide (`NC_BUILD_SLOTS`), each in a 6 GiB no-swap
  scope (`NC_BUILD_MEM`); land.sh routes its own cargo calls through it with a
  reserved slot. The `nc-mem-guard` user unit (`tools/dev/mem-guard.sh`,
  `~/nanocodec-data/bin/mem-guard.sh`) pauses the newest rustc (never the
  lander's) while MemAvailable < 6 GiB, or swap > 7 GiB with MemAvailable
  < 18 GiB (stale swap alone never pauses), and resumes paused builds above
  14 GiB whatever the swap use; log `~/nanocodec-data/work/mem-guard.log`. If it is not
  running (`systemctl --user status nc-mem-guard`), start it with
  `systemd-run --user --unit nc-mem-guard ~/nanocodec-data/bin/mem-guard.sh`.
- **Load:** at most 8 workers per agent; nceval queues on shared CPU slots, so
  never sleep on `uptime`.

### Heartbeats, the watchdog and alerts (owner, 2026-11-28)

No silent failures: every long-running job writes a heartbeat (`eval/nceval/heartbeat.py`:
planned and done items, state, last progress, what it waits on), and one watchdog
(`tools/dev/watchdog.py`, the `nanocodec-watchdog` user timer, every minute) alerts on a
job that FAILED (a refusal, a missing input, a guard, or "done" with fewer results than
planned), STALLs (no progress for 8 min), WAITs past 8 min or 1.5x its stated time, DIED
(process gone, or its file not updated: a box that shut itself down) or OVERRUNs its plan
(done work redone). Alerts go to `~/nanocodec-data/run/heartbeats/alerts.log` (the
coordinator reads it) and `journalctl --user -t nanocodec-alert`; never a window.
`watchdog.py status` lists live jobs. The nceval entry points (quick, screen, levels,
train, fixedqp, the GPU batch), aws_measure and the realuse Runner (every point) already
report; a new long-running tool wraps its main in `with heartbeat.current():` and calls
`plan`/`progress`/`skip`/`waiting`/`fail`. Done means every planned item has a result or a
skip with its reason; anything less exits non-zero.

### Plan before launch: launch gates (owner, 2026-11-28)

Every launch states its plan, and the shared tools enforce it (`eval/nceval/launch.py`):

- **No expected wall time, no launch.** `nc-remote run` needs `--expect-minutes N` (or
  `NC_EXPECT_MINUTES=N` from a wrapper); only `cargo build|check|clippy|fmt` and a
  filtered `cargo test` (a test name or `--test NAME`) default, to 10 min. aws_measure,
  `nceval.quick` / `screen` / `levels` (their budget estimate), `nceval.train run` (the
  round's wall and $) and `fleet.py run` (`--target-minutes` and the approved envelope, or
  a half-load plan's longest machine) take their printed estimate as the expectation.
- **Over 15 min or $2, say why:** `--justify "why a smaller check will not do"` (or
  `NC_JUSTIFY`); the job's estimates add up over its stages. A passed gate covers the jobs
  it starts (a train's boxes, an offloaded screen's aws_measure, the command on the box):
  they record their own estimate but are not refused again.
- **Recorded and watched.** The plan (minutes, $, justification, owner: `NC_AGENT` or the
  worktree's name; for nc-remote the job NAME) goes into the job's heartbeat and a line of
  `run/heartbeats/launches.jsonl`; the watchdog alerts **OVERTIME** past 2x the minutes and
  **OVERSPEND** past 2x the $, naming the owner. Each `aws_session` session meters its box
  from launch against `SessionSpec.expected_usd`, else `NC_EXPECT_USD`, else its launching
  job's planned wall time at the box's price.
- **In a brief:** state the question, the smallest check that answers it, and its encodes,
  boxes, wall time and $; pass the same numbers to the tools (`--expect-minutes`,
  `--justify`). Calibrate from `nc-remote occupancy` and `launches.jsonl`, not guesses.

### Data retention

Owner, 2026-11-21: "CLEARLY differentiate between files that are important to keep and
those that are not." That day a clean-up judged `work/realuse` by age and deleted the
main chart's and the history page's cached points (1,554 main-chart points), while
30 GB that nothing read stayed. The distinction is now made in two places:
`tools/dev/retention.toml` lists every kept path, and each kept directory holds a
`NANOCODEC-KEEP.md` marker. The marker says what the directory is, what reads it and
what regenerating it costs.

- **Nothing under `~/nanocodec-data` is deleted unless
  `python3 tools/dev/retention.py check PATH...` passes.** It refuses:
  - a kept path, or a directory containing one;
  - anything at or below a marker, or holding one;
  - anything UNKNOWN (not declared `[[regenerable]]` in the manifest). UNKNOWN is kept.

  "Old", "big", "the agent finished" and "not modified recently" are never reasons to
  delete.
- **Your own scratch and build target need no check.** Create them in their own
  places: scratch under `~/nanocodec-data/scratch/<agent>/` (or `nceval.tempdirs`), and
  the cargo target under `~/nanocodec-data/targets/<agent>/`. Never write a durable
  output under scratch.
- **Keeping something new:** add its manifest entry in the same commit as the tool
  that starts keeping it. The entry gives the path or pattern, the class (`durable`,
  `tool`, `cache`), what reads it, the cost to regenerate, and `evicted_by` (the tools
  that may evict inside it). The tool that creates the store calls
  `retention.ensure_entry_marker(dir)`. `nceval.realuse`, `aws_heldout_chart.py` and
  `build_cache.py` do this already. `retention.py mark` writes every missing marker.
- **Declaring something deletable:** add a `[[regenerable]]` entry with a reason, with
  the owner's approval for anything that is not your own.
- **Clean-up:** `retention.py status --all` lists every path that is not kept, with its
  size and state:
  - sweepable: declared, past the 24 h grace, and unused;
  - live: recent, a git worktree or checkout, or in use;
  - UNKNOWN.

  `retention.py sweep` lists the sweepable paths, and `sweep --apply` removes them
  path by path. `retention.py` never sweeps a git worktree; the janitor removes finished ones
  (below). What may exist, and why, is listed in `docs/handoff/branches-and-worktrees.md`;
  anything else is removed or added there.
- **Every tool and agent cleans up its own workspace when done (owner, 2026-11-28).** Retain
  only what is needed; the 200 GiB floor is a hard stop, not a budget. A cache's `cap_gb` is
  sized to what its tool needs, never to the free space. The tools clean up at their end:
  `aws_measure` its staging (a refused GPU command's streams wait `PREBUILT_KEEP_HOURS` for
  the retry, within the stage cap), `aws_cpu_ab` its cut clips (`ClipLeases`), `fleet.py
  score` / `localscore` each pass directory once merged, `land.sh` its shared targets inside
  the slot lock (`janitor.py prune-target`: idle artifacts, then a 6 GB cap).
- **The janitor** (`tools/dev/janitor.py`, the `nanocodec-janitor` user timer every 6 h,
  `janitor.py install`) is the backstop: finished worktrees (clean, HEAD in main or an archive
  ref, unused, idle 6 h: `git worktree remove`, never `--force`) and their targets, unused
  idle targets, the shared pre-land targets, the tools' own prunes and `retention.py sweep`.
  It records our data's size in `run/data-usage.jsonl`; the watchdog alerts (GROWTH) when it
  grew more than 20 GB in a day. `janitor.py run` lists what it would remove.
- **Tools evicting their own outputs** by exact identity call `retention.guard(path,
  owner)`. It refuses anything kept or marked, except inside an entry that names that
  tool in `evicted_by`. The callers are `janitor.py`,
  `build_cache.prune_locked`, `aws_cpu_ab.prune`, `aws_measure.sweep_staging` and
  `nceval.sweep`'s old-version removal.
- **Before a release:** `retention.py verify-release` fails loudly, naming each missing
  or empty store a release needs and its cost (opt-in until after 0.6.0).

## 3. Build, measure and land

### Machines and paths

| What | Where |
|---|---|
| Data root | `~/nanocodec-data` (clips, work, results, targets, anchors) |
| Anchor tools | `~/nanocodec-data/anchors/<arch>/bin` (`tools/anchors/build_anchors.sh`) |
| Results DB | `~/nanocodec-data/results/results.sqlite` |
| Clip sets | `~/nanocodec-data/clips/{quick,main,long,quick360,hires,adv12}.json`; the screen pool: `eval/nceval/pool.py` (POOL_SETS, incl. `pool.json`); the VC-1K measurement set `vc1k_2026-11-18.json` and its Fixed QP sample `vc1k_qp_2026-11-18.json` (`eval/clipset/select_vc1k.py`, sealed from the pool; its disjoint dev set `vc1k_dev.json` (`--dev`, 30 grade-A clips, TRAIN/VAL 2:1, non-A replaced via `vc1k_dev_excluded.json`) is the pool's `videocall` class, internal only (`nceval.site.DEV_ONLY_FILES`); CC BY-NC 4.0, faces: publish numbers and clip names only, never frames or streams; [vc1k-2026-11-18.md](results/vc1k-2026-11-18.md)) |
| Jetson | `ssh $NC_JETSON`: the SSH target lives in the machine's `~/nanocodec-data/local.env` (`export NC_JETSON=user@host`, never in the repo), which the tools read; `source` it in a shell. Repo copy `~/nanocodec-tools/src/nanocodec`, same data layout. Always `cd` explicitly; leave the port 8077 service alone. |

New clips: `eval/clipset/extract.py` (raw YUV; enforces the ≤ 50 % source-bitrate
rule) or, for the pool, `eval/clipset/build_pool.py clipset/pool.json` (whole
20-60 s clips stored as high-bitrate H.264 with 1 s keys, decoded on the fly by
`nceval/clipframes.py`; the stored rate is the source kbps), then
`eval/clipset/grade.py <sets>`: each source's bpp, blockiness and noise give a
grade (A clean: any size; B mediocre: only downscaled 2-3x; C poor: never;
ungraded clips are not used) plus its dataset, and one crop per accepted clip
goes to the contact sheets in `~/nanocodec-data/work/pool-sheets/`.

### Timing machines

Besides the rented timing boxes ("Measure speed"), two machines of ours time encodes. Both
are aarch64; streams are identical across ISAs, so only their CPU figures are new.

- **Jetson Orin Nano** (`ssh $NC_JETSON`, 6 Cortex-A78AE cores; target in `local.env`,
  above). Binary: the commit's aarch64 build from the cache or the build box, never a
  local compile: `python3 tools/dev/aws_cpu_ab.py prebuild COMMIT` (gate, streams) prints
  `~/nanocodec-data/work/cpu-ab/builds/aarch64-gate/<12-hex>/nanocodec`; release builds
  for timing land in `.../builds/aarch64/<12-hex>/` (`aws_cpu_ab.release_build`). Copy:
  `ssh $NC_JETSON mkdir -p nanocodec-data/bins && scp BIN $NC_JETSON:nanocodec-data/bins/<name>` (delete it when done). A timed encode holds the board's timing
  lock and one core: `ssh $NC_JETSON 'cd ~/nanocodec-data && ./jetson-timed.sh taskset -c 3
  bins/<name> encode ... --output /dev/null'`; counters: `jperf.py` ("Measure speed").
- **Mac mini M4** (`ssh mac-mini-2`, 4 P + 6 E cores, macOS arm64, work directory
  `~/nanocodec-bench`). The owner's machine: `uptime` first (its idle load is ~2), P-cores
  only, delete what you copied. Binary: built there from a source copy
  (`~/nanocodec-bench/ours-src`, rsynced from the commit) with `tools/dev/pgo_build.sh`, as
  `~/nanocodec-bench/jobs/ours-build.cmd` records (`NC_BUILD_COMMIT=<sha> JOBS=10 bash
  tools/dev/pgo_build.sh . ~/nanocodec-bench/target-ours ~/nanocodec-bench/bin-ours/nanocodec`;
  drop the PGO variables for a plain build). Timed encodes: under `caffeinate -i`, input on
  the RAM disk, at most 3 at once (the fourth P-core and the E-cores hold the OS), speed as
  P-core cycles at a 4.0 GHz reference clock, not wall or CPU time (the clock moves 1.7-4.0
  GHz with load): `~/nanocodec-data/bench/bp4-mac/TIMING-METHOD.md`;
  `tools/dev/concurrency_counters.py` (`--concurrency 3`) and `jframe_mac.py` implement it.

### Build and check

Build for what you measure. Screens, tune, sweeps and identity checks score
streams, not time, and the `gate` profile (no LTO, 16 units, incremental)
codes byte-identical streams: build it (`cargo build --profile gate -p
nc-cli`, `NC_NANOCODEC_BIN=$CARGO_TARGET_DIR/gate`). The measurement caches
key a clean build on its commit (`nceval.buildinfo.stream_identity`), so every
agent's build of the integration head shares the same cached anchor points;
commit before measuring, as a local dirty build is keyed on its bytes and shares
nothing (a box build of local changes is keyed on its commit and diff hash). Build `--release` (fat LTO) only for wall-time or CPU measurements. Measured 2026-11-15, -j8 on the
loaded PC: gate cold 276 s, one-crate rebuild 36-67 s; release cold 591 s,
one-crate rebuild 295 s.

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo build --profile gate -p nanocodec-cli         # streams (screens, tune, identity)
cargo build --release                        # timing only
tools/ci/check.sh [--quick]                # fmt, clippy -D warnings (x86/aarch64/wasm32), tests, checkasm, layering
tools/ci/landing_conformance.py            # every shipped preset, all codecs, vs the standard decoders and ours (~10 s; land.sh runs it)
tools/ci/nanocodec_conformance.sh          # all codecs: bit-exact vs JM/HM/aomdec/dav1d/ffmpeg
tools/ci/hevc_conformance.sh               # HEVC decoder: 147 Main / Main 10 conformance streams vs HM (tools/ci/conformance.py --suite hevc-v1)
tools/ci/temporal_layers_conformance.sh    # hierarchical P: every operating point, all decoders
tools/ci/capi_check.sh                     # C API example reproduces the CLI's streams
tools/ci/realuse_conformance.sh            # deployment features (VFR, frame drop, intra refresh, loss recovery...)
tools/ci/vp9_conformance.sh               # VP9 decoder: the 305 profile 0 and 2 4:2:0 libvpx vectors, vs vpxdec (all 314: FAQ) (tools/ci/conformance.py --suite vp9-libvpx)
tools/ci/av1_conformance.sh               # AV1 decoder: 242 libaom Main vectors (176 8-bit, 66 10-bit) vs aomdec (tools/ci/conformance.py --suite av1-libaom)
tools/ci/foreign_encoder_check.py --clips DIR  # our six decoders on x264/x265/kvazaar/VVenC/aomenc/SVT/rav1e/vpxenc/avmenc streams vs the reference decoders (~20 min on the build box; record docs/results/foreign-encoders-*)
tools/ci/syntax_stress.py --quick          # random legal decisions vs standard decoders (section 4)
tools/ci/isa_identity.sh BINARY            # every shipped preset: scalar = avx2 = avx512 streams (neon on aarch64); the benchmark procedure needs it
cargo run --release -p nanocodec-checkasm [-- --bench]   # SIMD vs scalar reference, kernel timings
```

### Remote build box (`nc-remote`)

**The PC runs agents, git, landing and orchestration only (owner, 2026-11-21).**
Any job over about 2 core-minutes goes to AWS; GPU scoring for published charts
and the Jetson are the exceptions. Measurements go through `aws_measure.py` /
`nceval.cloud` ("Measure compression"); everything else heavy, including every
agent's ad-hoc job (builds, tests, clippy, callgrind, diagnostic encode loops,
node dumps, model fits, conformance, fuzzing), goes through **`nc-remote run`**,
THE way to run a heavy command: one command, this worktree synced, the clips it
names sent with `--clip` (deleted on the box before it stops), results back with
`--fetch`, and its expected wall time with `--expect-minutes` (refused without one, except
the short cargo commands; "Plan before launch" above). `tools/dev/preset_identity.py` and
`tools/dev/static_recovery.sh` run
there by default (`--local` / `NC_LOCAL=1` here), and so does `land.sh --verify`:
the verifier tree, landing conformance's clips and the verified-stream cache go
up, the checks run on the box (JM, HM, VVdeC, aomdec, dav1d, vpxdec, avmdec,
dav2d and ffmpeg are in its anchors), the cache and the gate binaries come back,
and only the verdict decides here, where the verified head and its history line
are written (`NC_VERIFY_LOCAL=1` runs them here). The tests part runs its Rust
checks and the browser page tests there (Playwright's Ubuntu 24.04 Chromium with six
apt libraries and Noto Sans; 20/20 page tests passed there on 2026-11-21) and the
eval suite here (it needs this repository's git history; ~20 s). The page tests run
only when the page, the browser module's crate or the page-test tooling changed. Measured 2026-11-21 on one head: local landing conformance 584/584
in 169 s (8 workers, PC at load ~50); on the shared 64-vCPU build box 584/584 in
835-858 s with 4-8 workers while other jobs held half its slots (now nproc/2
workers there; at nproc/4 a free box took 109-131 s, 2026-12-03); every stream and decoded frame hash identical (494 streams). The
box's verified-stream cache is keyed by the box's own decoder builds, so its first
verify decodes everything once. Before a job takes its slot, the box warms its cargo cache: `cargo fetch --locked` once per
cargo home and Cargo.lock content (a stamp named by the lock's sha256; ~24 µs when present),
so offline `--frozen` builds (tools/web/build.sh) work on a fresh box (2026-12-05: a new
box's first verify failed on `bumpalo`). It is cache warming, not a lock check (a stamp hit
says an earlier fetch of those lock bytes succeeded, not that the manifests agree; the
builds' own `--locked`/`--frozen` check that). A failed fetch does not start the job and
reports ENVIRONMENT INCOMPLETE (exit 75), so a verify records the part as not verified,
never as failed. The box is one shared AWS box:
`~/nanocodec-data/bin/nc-remote` (`tools/dev/nc_remote.py`).

```sh
cd ~/nanocodec-data/worktrees/<me>
nc-remote run -- cargo build --release -p nanocodec-cli        # one shell command line, or argv
nc-remote run --fetch target/release/nanocodec -- cargo build --release -p nanocodec-cli
nc-remote run --fetch out/cg.out -- 'cargo build --profile gate -p nanocodec-cli && valgrind --tool=callgrind --callgrind-out-file=out/cg.out target/gate/nanocodec ...'
nc-remote run --fetch vvc.json -- python3 -I tools/ci/conformance.py --suite vvc-v1 --bin target/release/nanocodec --jobs 8 --json vvc.json
# the standards lens (public CTC sequences only; results come back for `compare` here)
nc-remote run --fetch remote-out/lens-L/out/results -- 'cargo build -q --release -p nanocodec-cli && cd eval && python3 -m nceval.ctc local --source-dir ~/nanocodec-data/ctc-sources --run-dir ../remote-out/lens-L --encoder nanocodec-av1 --label L --param k=v --workers 8'
(cd eval && python3 -m nceval.ctc compare --results ../remote-out/lens-L/out/results)
nc-remote run --data eval/learned/nodes.npz -- python3 fit.py eval/learned/nodes.npz  # a file the sync leaves out (>64 MB, raw video, git-ignored): uploaded as is, resumable
nc-remote status        # box, each slot's job, the queue, images, disk, cost today and in total
nc-remote stop          # terminate when no job runs (--force: regardless); it also stops itself when idle
```

- **What moves.** Each `run` rsyncs the worktree (tracked and untracked
  sources; not `target/`, `.git`, ignored files, `*.yuv`/`*.y4m` or files
  over 64 MB) to `~/ncbox/jobs/<name>/src` on the box (`--name`, default the
  worktree's directory name) and runs the command there. Files go up by
  content, and a changed file gets the box's current time, not its own
  mtime, so cargo rebuilds it even when it was edited during an earlier build. `target/` is a link
  to the worktree's one `CARGO_TARGET_DIR` on the box (`~/ncbox/trees/KEY`), shared by
  every `--name` from that worktree (fast builds, below); `CARGO_BUILD_JOBS=8`, and `NC_BUILD_COMMIT` carries the
  worktree's HEAD (the box copy has no `.git`), `NC_BUILD_DIRTY` a hash of its
  uncommitted build inputs (`tools/dev/build_stamp.py`): a build of local changes
  says `<commit>-dirty.<hash>`, so its cached points are its own (before
  2026-11-19 it was stamped a clean HEAD and shared another variant's points). Output streams back, the exit
  status is the command's, and `--fetch PATH` (worktree-relative,
  `target/...` or `~/...`; `--fetch-to DIR` for another local root) is copied
  back afterwards. `--sync PATH` mirrors an extra path under `~` to the same
  place on the box; the clips go only with `--clip FILE` (a file under
  `~/nanocodec-data/clips`, sent once and kept by size and time; the box deletes
  them before it shuts itself down, `nc-remote stop` before it terminates the box;
  owner, 2026-11-20: clips may go to our AWS boxes). `/mldata` is never sent.
- **Fast builds (2026-12-03).** Build with `--profile gate` (binaries; streams identical
  to `release`) and `--profile gate-test` (tests), never `--release` unless the shipped
  build itself is the point (timing, PGO: `--allow-release` silences `run`'s warning).
  Every `--name` from one worktree shares that worktree's target on the box
  (`~/ncbox/trees/KEY`; `--tree KEY` to share one across throwaway worktrees, as
  aws_cpu_ab and the verifier do), so `x`, `x-gate`, `x-test` are one incremental build,
  not four cold ones; two builds in it queue on cargo's lock. Chain the steps of one task
  in one job (`cargo build --profile gate ... && target/gate/nanocodec ...`) rather than
  one job each: every job waits for a slot. A long job that runs `target/...` binaries
  while you rebuild in the same worktree sees the new binary: copy it under
  `remote-out/` first. Measured on the live box (c7i.12xlarge, -j8, load 35-90 from other
  jobs, one build at a time):

  | Build | cold | no change | 2nd name, same worktree (before: cold) | after an nc-encoder edit, 2nd name |
  |---|---:|---:|---:|---:|
  | `cargo build --profile gate -p nanocodec-cli` | 202 s | 0.1 s | 24 s | 168 s |
  | `cargo test --profile gate-test --workspace --no-run` | 537 s | | 29 s | 131 s |

  A different worktree is cold in its own target. Seeding it from another worktree's
  target (copying 6.7 GB: 123 s) then built the gate CLI with one crate edited in 124 s
  and the tests in 175 s: the copy eats most of the gain, so it is not done. sccache 0.10
  (local disk, incremental off) is not used. It never hit: 0 of 13 cacheable crates,
  both from another worktree's path and from the same path with a new target (its Rust
  key takes in the working directory and the output paths), and its cold build took 401 s
  against 202 s incremental.
  **Why (the job records, 2026-11-24 to 12-03):** 10,366 jobs held slots for 526 h
  (~235 box-h, ~$116 of instance time, overflow included) and waited 18.6 h for slots.
  Of the 2,398 agent compile jobs the launch ledger names (it starts 2026-11-28), 828
  (35 %) used `--release` (78 slot-h); 425 of them (40 slot-h) were not timing, PGO or
  landed-binary builds. A pure `--release` build took 3.9-4.9 min median where a `gate`
  build took 1.3-1.9 min. Swapping those for `gate` builds would have saved roughly
  15-25 slot-h. Per-name targets cost a cold build for every new name of a worktree
  (717 cold name-profile pairs, at least 73 of them second names of one worktree by
  name alone), roughly 4-15 slot-h more. That is about 20-40 slot-h of 526 (4-8 %),
  only $1-3 at the box's ~$0.05-0.07 per slot-hour, because the box runs anyway. The
  real cost is time: agents wait on their build jobs, so it is about 20-40 h of agent
  wall time plus a matching share of the 18.6 h of queueing. The logs cannot show
  commands before 2026-11-28 (2,992 jobs) or past their first 80 characters. They also
  cannot show which builds were really cold (baked images carry targets), which
  worktree a name came from, or how a job's time split between building and running.
  Slots: with the 2 verifier slots kept and 4 agent jobs at -j16, the box's 48 vCPU were
  95-98 % busy (vmstat, 2026-12-03 18:2x) while 5-7 jobs queued, so more slots or a
  higher -j would only time-slice the same cores; less compile work is the lever.
- **The exit status is your command line's** (checked 2026-11-22: a failing
  `cargo test -p <wrong-name>` returns 101, as argv, `bash -c '...'` or one line).
  A list's status is its last command's and a pipeline's its last stage's, so
  `cargo test ...; echo done` or `cargo test ... | tail` reports success: join
  with `&&`, and start a pipeline with `set -o pipefail;` (or check `PIPESTATUS`).
- **Outputs that must survive the next sync** go under `remote-out/`
  (gitignored, so the sync's `--delete` leaves it alone); a lens run
  directory is used once (`local` skips staging when it exists), so give
  each run its own label. The lens's `user_s` and "time" columns from the box
  are not timings (a shared, different CPU).
- **Finished outputs leave the box before any planned stop (2026-11-24).** 19
  finished PGO builds (~$2.7, 49 min) written to the box's home, not declared with
  `--fetch`, were lost when the idle box was replaced. Now a job's `--fetch` paths
  are recorded on the box when it ends, finished or killed
  (`~/ncbox/jobs/NAME/unfetched/RUN_ID.json`), and where they go on the PC is
  recorded at run start (`buildbox/outputs/`, flock'd by the run). `run` fetches
  them and drops the marker; if the run has gone (killed, PC restart, dropped
  link), `reap` (cron, every 10 min) fetches them to the same place (with no
  record: `buildbox/orphans/NAME/RUN_ID`). While a marker exists, the box's idle
  watchdog (`nc_remote_idle.sh`, refreshed on the box by every reap) keeps the box
  up. Reap's idle end, draining, replacement and `nc-remote stop` fetch first and
  never end a box that still holds outputs. Only `stop --force`, the daily budget
  and the 12 h hard end can, and they print `LOST:` with each path. A job that
  writes files into the box's home outside its tree and its `~/` fetch paths gets
  a loud `UNDECLARED WRITES` warning (also in its occupancy record): such files do
  not survive the box. Put outputs under `remote-out/` and `--fetch` them.
- **Python.** Jobs run with a venv first on PATH holding nceval's packages
  (numpy, scipy, opencv, PyAV, xxhash, matplotlib, scikit-learn, optuna,
  pytest).
- **Data on the box.** The standards lens's 15 public CTC sequences
  (xiph AOM CTC and derf, MD5-checked by `ctc/worker.py prepare`, 1.6 GB) are
  in `~/nanocodec-data/ctc-sources`. **The anchors and corpora are checked on every
  `nc-remote run` and restored from the PC** (`tools/dev/nc_remote_data.py`, since
  2026-11-27): the anchor tools (`anchors/x86_64/bin`) and the hevc-v1, vvc-v1,
  av1-libaom and vp9-libvpx streams the tests verify decodes must be on the box with
  the PC copy's size (a full SHA-256 check, against the manifests for streams, once
  per box and expected set); what is missing is copied from the PC as `--sync` does
  (all four corpora, ~760 MB, in 12 s) and checked again. The AMI was said to hold
  them, but the three boxes launched on 2026-11-27 had neither, and every tests
  verify from 2026-11-25 failed on "corpus incomplete". When a file cannot be
  restored (the PC lacks it too) nc-remote prints `ENVIRONMENT INCOMPLETE on the
  build box`, naming each file and what restores it; with `--require-data` (land.sh
  verify, the nightly) it stops with status 75 before the command, and land.sh
  reports the part as `NOT VERIFIED: ENVIRONMENT INCOMPLETE` in
  `run/verify-environment`, not as a failure to revert or fix forward. A check that
  ran without its corpus says `ENVIRONMENT INCOMPLETE` too
  (`tools/ci/wasm_conformance.sh`), and the verify's summary line names it. The H.264
  corpus (streams, x264 and JM supplements) still goes up with verify's tests part
  and the nightly (`--sync`, only changes). Every conformance run first checks its
  corpus against the manifest's SHA-256s (`conformance.py --check-corpus`), so a
  partial copy fails once, by name.
- **Box.** One box in eu-north-1 from an instant EC2 Fleet over c6i / c7i .24xlarge (the
  cost guide's pair since 2026-11-24; c7a and the m families before) (96 vCPU, `TYPE_VCPUS`; 2026-11-21: c7a.24xlarge spot
  $0.558/h against c7a.16xlarge $0.559/h) in every zone; one job slot per 8 vCPU (12),
  the first 2 kept for land.sh's verify parts (job names `verifier-*`), so verify
  never queues behind agents. When every other slot has been busy for 2 min, `run`
  starts (or uses) a second, overflow box (`NC_REMOTE_POOL=overflow`: its own state,
  key pair and history; it stops itself after 20 idle minutes; `status` and `reap`
  cover both). A spot launch refused in eu-north-1 (quota full or no capacity) is
  tried in eu-west-1, then eu-central-1 (a key pair per region; outside eu-north-1
  the box starts from Ubuntu and is provisioned). A full spot quota is never a
  reason for on-demand: on-demand only under the reclaim rule or when no region
  has spot capacity. No build box above $1.50/h, spot or on-demand
  (`MAX_USD_PER_HOUR`: each fleet offers only the types priced within it in its
  region; eu-west-1's 96-vCPU spot was $1.93/h on 2026-11-21, so it is skipped);
  else the current box is kept. Measurement boxes
  always leave the build box's 96 vCPU of eu-north-1's quota free (they spill
  first); 200 GB root; Ubuntu with
  valgrind, cargo-fuzz, python3, ffmpeg, node (`tools/dev/nc_remote_provision.sh`), and
  the anchors and corpora restored from the PC (`tools/dev/nc_remote_data.py`, above).
- **Toolchains are pinned to the PC's.** The box's default is the PC's stable
  (`~/.cargo/bin/rustc +stable`, 1.99.1 on 2026-11-16, with clippy, rustfmt,
  wasm32) and `+nightly` is the PC's nightly commit (miri, rust-src), so
  clippy and rustc give the verdicts landing and verify give. `nc-remote`
  reads both versions from the PC on every run and re-provisions the box when
  they differ. **A toolchain upgrade happens on both machines together:**
  upgrade the PC (`rustup update`), and the next `nc-remote run` follows it;
  never upgrade the box alone. Suites that are made from the private clips
  (the H.264 x264 supplement, the AV2 foreign set) are not on the box. Eight job slots of 8 vCPU: a job
  waits in the queue for a free slot (`nc-remote status` shows both).
  Targets always stay on the box between runs.
  When `INSTANCE_TYPES` changes, a running box of an old type is not replaced
  under running jobs (coordinator, 2026-11-24): it keeps serving, `reap` ends it
  at its first check with no job, and the next `run` launches a listed type
  (targets start cold there; `nc_remote.reap_action`). Ctrl-C (or a dropped link) kills the remote job.
- **Lifecycle and cost.** Started on first use, from the newest AMI made by `nc-remote bake` (which
  returns at once: a snapshot takes 10-60 min; older images are pruned when a
  newer one is available)
  (2026-11-16: ready in 2.1 min from plain Ubuntu with setup, 0.9 min from
  the AMI, which keeps targets: a no-change rebuild then took 2.4 s). Spot
  $0.233/h; cold `cargo build --release -p nanocodec-cli` -j8 took 193 s
  there against 410 s on the loaded PC; vvc-v1 conformance 302 s.
  The box terminates itself after 10 min without a job or sync (owner,
  2026-11-17: stop boxes when not needed; the next `run` relaunches one) and after
  12 h in any case (`nc_remote_box.sh`: a systemd timer and `shutdown -h`, so
  it holds if the PC goes away); `nc-remote reap` (PC crontab, every 10 min,
  with the conda python that has boto3, and at every command) runs the same check and records boxes that have gone. A box
  lost to a spot reclaim is restarted and the command retried once.
  `nc-remote` refuses to start a box once the UTC day's estimate (hours x
  price + volume + IPv4) reaches $40 and stops a running one.
- **Spot and reclaims (owner, 2026-11-16).** Spot with the
  price-capacity-optimized strategy: EC2 picks the type and zone least likely
  to be reclaimed among the cheap ones (not the cheapest: the cheapest pool,
  c6i at $0.29/h, was reclaimed at 12:04, 12:33 and 13:03 that day).
  **A reclaimed type is left out, not spot (owner, 2026-11-20).** For 1 h
  (2 h until 2026-11-27) after spot reclaims a box, the spot fleet offers no pool
  of that instance type (any zone: the 2026-11-20 pair hit c7a.16xlarge in
  eu-north-1b and 1c while c6i spot was $0.30-0.37/h), so the box moves to another
  type. When every type was reclaimed in the window, all are offered again rather
  than none (2026-11-27: both types out left the build box unable to launch). Launches
  are on-demand at the lowest price (c6i.16xlarge, $2.91/h list) only when
  reclaims hit 3 distinct types within 2 h, or when the spot fleet finds no
  capacity in any remaining pool; the launch says why. (Until 2026-11-20 any
  two reclaims within 2 h went on-demand: 19.8 on-demand hours, $57.77, 45 %
  of November's EC2 compute.) Once the rule says spot again, an on-demand box
  with no job is ended by `reap` (the next `run` launches on spot), and every
  launch re-checks the rule.
  `nc-remote status` shows the next launch's market and left-out types; the
  ledger marks reclaims. Measured: a fleet launch is answered in 9 s (spot c7a.16xlarge
  $0.63/h; on-demand c6i.16xlarge $2.91/h). Every launch,
  termination and AMI goes into the AWS ledger; everything is tagged
  `Project=nanocodec`, `Purpose=buildbox`, `ExpectedEnd`.
- **Replacement, make before break (owner, 2026-11-20).** An on-demand box
  that has jobs on it when the rule says spot again is not left running until
  it happens to be idle (it was $2.91/h against ~$0.30/h spot): `reap` (cron,
  every 10 min) launches a spot box beside it and, once that box is ready,
  makes it the current one, so every new `run` goes there. The old box
  drains: no new jobs; its running jobs finish and their output and `--fetch`
  come back as usual; `reap` terminates it as soon as no `run` on the PC still
  uses it (a flock'd file per run under `buildbox/users/`, held until its
  fetch is done) and no slot on it is held or waited for. A running job is
  never killed. The switch lands only on spot: with no spot capacity the
  on-demand box stays current and the next reap tries again. The same
  happens to a busy box within 1 h of its 12 h hard end (`REPLACE_BEFORE_END`),
  on whatever market the rule gives, so new jobs do not start on a box about
  to stop; jobs already on it have that hour. Targets on the new box start
  cold (a first build there is a full one) unless the AMI it came from has
  them. `nc-remote status` lists every box with its role: `current`,
  `starting` (a replacement not yet ready) or `draining`; each has its own
  ledger rows (started, ended) and counts in the day's budget.
- **Not for timing.** The box is a shared, differently-built CPU: never quote
  its wall times; callgrind instruction counts are fine.

**Profile-guided release build (PGO):** `tools/dev/pgo_build.sh TREE
TARGET_DIR OUT_BINARY` builds an instrumented release, encodes and decodes
the training clips with every shipped preset of every codec (a release: the
PGO training set, "PGO training" below; otherwise 20 frames of four non-chart clips),
merges the profiles (`rustup component add llvm-tools` provides
`llvm-profdata`) and builds the release with them (~10 min). Streams are
byte-identical to the plain release. Paired x86 CPU time (2026-11-11, chart
clips and commands, plain and PGO run at the same time on CPUs 14 and 15,
swapped each round, median of 8): AV1 Faster -1.4 %, HEVC Faster -3.2 %,
H.264 Faster -2.9 %. The chart's x86 timing build is a plain release
build since 2026-11-15 (`chart_refresh.py`, `nanocodec-timed-release`: what
users build, and the PGO build cost ~25 min a refresh); x86 times measured
from then on are 1.4-3.2 % above the earlier PGO ones. Since 2026-11-17 the
published charts are timed on PGO builds again, but only at a release
("Release" below); between releases nothing re-times them. Since 2026-11-19
every x86_64 build uses `-C target-cpu=x86-64-v3` (`.cargo/config.toml`, owner
decision; docs/handoff/lowlevel.md "Build profile"). Never set RUSTFLAGS for an
x86_64 build: it replaces those flags (pass extra flags with `cargo --config`, as
`pgo_build.sh` does). Paired timing of A and B side by side is still the rule for
differences under ~5 %: sequential runs on the loaded PC drifted up to 15 % per
clip between sessions for one binary.

Gotchas: a new `tests/*.rs` must be added as a `mod` in its crate's
`tests/integration.rs` (`check_test_modules.py`); eval tests run under
pytest-xdist (no shared fixed paths). Gate builds use `--profile gate`, so run
`tools/web/build.sh` without `WEB_PROFILE` before timing `web/pkg`.

### How to go fast

The pace targets (CLAUDE.md): first answer ~2 min, decision ~15 min, landed ~30 min. The
fastest correct command for each step, with what it took on 2026-12-03:

| step | command | time |
|---|---|---|
| a landed commit's binary | `tools/dev/binary_for.sh COMMIT` (never compile) | 1 s cached; a fresh head's first call builds it on the box (389 s) |
| exact refactor proof | `tools/dev/preset_identity.py BASE NEW [--changed-only]` | 169 s with the base's hashes cached (content-keyed, `cache/preset-identity`); `--changed-only` codes only the codecs the crate graph reaches |
| land | `tools/dev/land.sh` | docs/Python 5-15 s; a one-crate change ~60-70 s (the slot checkout rebuilds only changed crates) |
| conformance | `land.sh --verify streams` (beside landing, nothing waits on it) | 2-4 min on a free box |
| quality over the pool | `tools/dev/pool_ab.py run ... --priority landing` | a second candidate against the same base scores only its own arm (copy by stream hash); references are prepared once (`cache/score-refs`) |
| timed adoption screen | `nceval.quick ... --chips c8i --pool-boxes 8` | the paired c8i.2xlarge pool |
| a timed screen's builds | `tools/dev/binary_for.sh --screen COMMIT` the moment the candidate exists (returns at once; land.sh does it for each landed head) | 0 s when prebuilt; else ~4 min warm, 5.3 min cold, candidate and base at once: the fat-LTO link alone is 223 s (docs/handoff/build-speed.md) |
| per-frame instruction costs | `tools/dev/frame_cost.py run ... --remote` | 260 s, most of it the build box's queue |

What still costs minutes is waiting for a build-box slot (a job queued 120 s moves to the
overflow box) and a cold build in a fresh target; read a job's `[nc-remote]` lines for the
wait before blaming the tool.

### Landing

**Land first, verify beside; no lock, no queue, no train (owner, 2026-11-15: the queue cost
agents ~21 h that day, median 7 min and worst 47 min a landing).** Commit, then run
`~/stuff/cribbinsb/nanocodec/tools/dev/land.sh` (the shared checkout's copy) from your own
worktree on your branch. Any copy runs `main`'s own land.sh in your worktree
(as a child); a copy from before the review gate is refused by the guards (`tools/dev/land_lander.py`),
so rebase a worktree opened before 2026-12-04's gate before landing from it. It rebases onto `main`,
runs only what cannot wait, in your tree (~90 s: `cargo check --profile gate`
of the touched crates and their dependents, the touched crates' unit tests (in `gate-test`, the
verifier's profile: overflow checks and debug assertions on, since 2026-12-04), byte-compile of
touched Python, `bash -n` of touched scripts), then lands with an atomic compare-and-swap
(`git update-ref`). If someone landed meanwhile it rebases and retries, re-checking only when the
arrivals touch your files. Nobody waits on anybody else's checks. The revert guards refuse a stale tree (below). A rebase
conflict or a failed pre-land check refuses (fix and rerun). **Squash by rebasing or
cherry-picking your own commits onto the current `main`, never by `git reset --soft` onto a
`main` that has moved** (it commits your old tree and reverts everyone else's work). The integration worktree is resynced
after each landing when it is merely stale (`run/land-logs/integration-sync.log`).

**The review gate (owner, 2026-12-04: every commit is reviewed by Astra before it lands).**
*Request:* send the coordinator the branch, `git log --oneline main..HEAD`, a short summary and
what you verified; put any `Reverts:`/`Priced:`/`Exact:` trailers in first (messages are
reviewed too). *Report:* Astra writes `~/nanocodec-data/work/astra-review-<name>.md` whose
first three lines are exactly the verdict (LAND, FIX FIRST or DO NOT LAND),
`Reviewed: <base sha>..<head sha>` (full SHAs) and `Target: main`, then a blank line. *Record (coordinator, in
the branch's worktree):* `python3 tools/dev/review_record.py record --report REPORT`; it
refuses unless base, head and target are exactly the branch's. *land.sh checks* (with main's
copy of the gate, early and again on the literal commit it swaps in): every commit's message
and byte diff unchanged, no merge, same target, reviewed base an ancestor of main (a rebase
over other files keeps the review), report unchanged and still LAND; its own regenerated-examples commit holds only
`nceval.site --outputs` copies, each equal to its source. *Owner override:*
`land.sh --owner-override 'REASON'`, confirmed at a terminal, logged in `run/reviews/overrides.log`.
**The benchmark evidence gate (owner, 2026-12-05: twice a change good on the dev pool's mean
was +14..+18 % on benchmark history clips).** A change that can alter a codec's streams lands
only with a complete, paired curve check per codec on the history clips, recorded for its
exact identity (as the review's: any later edit needs a new run). *Which codecs*
(`land_benchmark_evidence.py codecs`): a codec crate or its preset directory, that codec; any
other crate the CLI links (nc-cli included), a preset file outside a codec directory or a root
build input (Cargo.toml, Cargo.lock, rust-toolchain.toml, .cargo/, presets/), all six; tests,
docs, tooling and eval configs exempt. A change to our encoder's benchmark command
(`docs/benchmark-fairness.toml` argv, not its comments) is refused (no curve check can measure
it: the owner's override only), and so is a change to the evidence's own tools (curvecheck,
report, the clip subset, preset_identity) together with stream-capable code: land them apart.
An `Exact:` commit still needs proof: the curve check or `land_benchmark_evidence.py
record-exact` (preset_identity.py on the merge base and HEAD, recorded only when identical).
*Measure* the command the refusal prints (from eval/; free, ~5 min a codec; it asks
`binary_for.sh --exact` for each commit's own build): `python3 -m nceval.curvecheck run
--commit "$(../tools/dev/binary_for.sh --exact HEAD_SHA)/nanocodec" --main "$(...--exact
BASE_SHA)/nanocodec" --codec C --baseline 2026-12-02 --all --json OUT`; *record:* `python3
tools/dev/land_benchmark_evidence.py record --json OUT ...`. It refuses a result that is not
the complete plan (`curvecheck.py expected`: every clip, preset, key schedule and window of the
approved baseline), whose commits are not exactly HEAD and the merge base, or whose binaries
are not the build cache's builds of them. *Tail rule* (constants at the top of the tool), on
every coded rung (a follow-up adds evidence, never replaces the drawn rung's): each pair is
the candidate's rate over main's at equal quality from the two builds' own points in the run,
by the benchmark's envelope and interpolation (between main's points an estimate; outside them
only the monotone bound, no curve shape assumed; where a pair has no upper bound curvecheck
codes main alone below the candidate's quality: the rung below, past the ladder's foot a
diagnostic rate; exactly 0 for identical latest successful streams), judged by its upper bound:
no rung's J above +10 %, no clip above +5 % in two or more families, no single metric above
+15 % at one rung, mean over clip-family observations at most +0.5 %. A proven breach is named
as one; a pair whose interval straddles a limit, or a malformed one, is unresolved and
refused. Evidence measured on an older main counts only when main has since changed no
stream-capable path and none of what the evidence is planned or judged with (the clip subset,
curvecheck, report, bdj, pchip, preset_identity, the fairness record). `selftest --json OUT` pairs a result's main side with itself through
curvecheck's pairing (must pass). The owner's `--owner-override` passes it too, logged in
`run/benchmark-evidence/overrides.log` with what it would have refused;
`Accepted-outlier: <clip> <codec> <reason>` lines are allowed only with that override.
*Guarantee:* a pre-gate land.sh (a branch opened before the gate) started after the gate is
installed cannot land unless the candidate itself edits `land_stale_tree.py`, `land_guard.py`
or `land_priced.py` (copies before af40be30e only warned on a guard failure: not covered).
*Installing the gate:* drain landings already running first (an old lander that passed its
guards before the gate skips them on a compare-and-swap retry); an agent who
deliberately exports the lander token defeats it (one shared account: mistakes, not forgery).

The pre-land cargo calls build into one of two shared, warm target dirs,
`~/nanocodec-data/targets/land-tree-{1,2}`, never the lander's own, from that slot's own
checkout of the candidate (`worktrees/land-tree-N`, moved by `git checkout`, which rewrites
only the files whose content changed, so cargo rebuilds only the crates a change reaches:
2026-12-03, a one-line nc-vp9 change's unit tests 117-153 s -> 3 s); one lander at a time
holds each (a flock on `locks/land-tree-N`; a third lander prints that it waits and takes
whichever frees first), with `CARGO_BUILD_JOBS=8` and each cargo call in a
`systemd-run --user --scope` of `MemoryMax=15G`, `MemoryHigh=13G` (2026-11-27: several
landers checking at once from cold target dirs, 4-6.6 GB of rustc each, ran the PC out of
memory). The ~90 s budget counts from taking the lock. A change to nc-dsp, nc-web or
nc-checkasm is also linted for aarch64 and wasm32 (SIMD128), a few seconds incremental. A
clippy failure whose diagnostics are all in files the candidate does not change, and that
the base fails too (a direct merge), is printed loudly and does not refuse the landing; the
verifier lists it for its owner.

When a landing changes an example source the usage pages show (`eval/nceval/site.py` `INPUTS`),
land.sh copies it into `web/docs/examples/` and commits that on top (author `land.sh`). The
results pages' data is not regenerated at landing ("The results site").

Everything else runs after landing in `tools/dev/land.sh --verify [streams|tests]` (the coordinator
runs it; each part in its own worktree and target, skipped while already running, except that
one streams caller waits for the running one and then checks the newer head). **streams**:
landing conformance and, beside it, `tools/ci/realuse_conformance.sh`, minutes; success writes
`run/verified-streams-head`, which mirrors and publishing use; failure writes `run/verify-failed`
and is the only failure that reverts (a realuse expectation failure with every stream bit-exact
verifies the head and goes on `run/fix-forward`). `run/verified-history` holds every streams
verdict in order (`streams-failed SHA` for a fatal one): a commit is stream-verified only while
its latest verdict is a pass (`tools/dev/verify_state.py` `stream_verified`, which release.py,
the hourly scheduler and `verify_state.py streams-verified` read), so a mismatch on a retry of a
head that passed takes the pass back and restores the streams head file it replaced. A pass known
only outside the history (an old kept verify log) counts in release.py alone, which supplies it.
**tests**: fmt, clippy (host, aarch64 and wasm32 of the changed crates; until 2026-11-28 the
cross-target lints ran nightly only), workspace tests, checkasm, the browser module and page tests, the eval
suite; success writes `run/verified-head`; failure appends `head base log` to `run/fix-forward`,
fixed forward by the change's owner, never reverted. `NC_LAND_MODE=full` runs the
verifier's checks in your own tree before landing, for a change you consider risky.

**Publishing the demo:** `tools/web/publish.sh` (build, push, wait for Pages; no tests
unless `--smoke`), run only from `~/nanocodec-data/worktrees/demo-publish`, whose target
directory `targets/demo-publish` stays warm between publishes. Never from an agent's
worktree: the script that runs is that tree's copy.

The verifier's checks per changed path (`tools/dev/land_scope.py`; first matching row wins,
a change runs the union):

| class | paths | checks |
|---|---|---|
| gate | `Cargo.toml`, `Cargo.lock`, toolchain/fmt/clippy config, `.cargo/`, `tools/ci/check.sh` and its helper scripts, `tools/web/**`, the land scripts, `check_docs.py` | everything (and the conformance check) |
| crate | `crates/<c>/**` | `check.sh --quick --crates`: fmt, clippy and tests of `<c>` and its dependents; layering. checkasm only when nc-dsp, nc-common or nc-checkasm changed; the browser module (WASM builds, node smokes) only when nc-web, nc-dsp or nc-common changed (since 2026-11-15: a codec change no longer rebuilds three WASM modules) |
| included / presets | `presets/*.toml` (embedded by crates) / other `presets/**` | as crate for the embedding crates / TOML parse; both the eval suite |
| eval | `eval/**` | the eval suite |
| web | `web/**` | browser module build, WASM smokes and Chromium product smoke |
| page | `web/**`, `crates/nc-web/**` | the page tests in headless Chromium, side by side and only those the changed files reach (`tools/ci/web_tests.py`; all of them for nc-web, other crates, the build, `web/wasm.js`, `web/index.html` or the site header); any other crate change gets the module's node tests |

| fuzz / python / shell | `fuzz/**` / other `*.py` / other `*.sh` | `rustfmt --check` / byte-compile (+ eval suite if a test names it) / `bash -n` |
| docs | `*.md`, `*.svg`, `*.json`, `*.csv`, `*.txt`, images outside `crates/` | `tools/dev/check_docs.py` (links resolve, SVG/JSON parse) |
| unknown | anything else | everything |

Independently of the class, any change that reaches `nc-cli` (every
encoder, codec, DSP and embedded-preset change) or touches the check or the
harness code it decodes with runs the landing conformance check
(`tools/ci/landing_conformance.py`, gate-profile build). Its 497 streams took
8-13 min a verify (2026-11-15), ~400 of them spatial SVC streams whose
operating points bypassed the verified-stream cache; since 2026-11-15 they use
it too (`nceval.conformance.gate_operating_points`), so an unchanged stream
costs only our own decoder's runs. It also codes only the codecs a change
reaches (`land_scope.py` `conformance_codecs`): a change to one codec's crate
or presets checks that codec; shared crates, nc-cli and the
check itself check all six. The checkasm kernels run once, as the
`nc-checkasm` binary (200 iterations); its 66 s duplicate `cargo test` was
removed.

Two revert guards refuse a stale tree, and both fail closed (a timeout or a crash refuses;
2026-12-01: a 225-file stale squash landed past a `land_guard.py` timeout).
`tools/dev/land_stale_tree.py` (two git calls, always fast) refuses any file the candidate
puts back to its content before a recent `main` commit; `tools/dev/land_guard.py` then flags a
candidate that undoes at least half of a recent upstream commit's surviving hunks. A
deliberate revert names the commit (`Reverts: <sha>` in its message, before the review).

### Release

Everyday builds stay plain release builds. Only a published version gets
profile-guided (PGO) builds (owner, 2026-11-17: PGO is too slow for everyday builds). The
published results do not come from the release: they are the benchmark reports' (below,
"The results site"). One driver
makes a release, stage by stage; each stage is recorded in
`~/nanocodec-data/release/vX.Y.Z[-dry]/state.json`, skipped when done,
redone with `--from STAGE` (and every later one) or `--only STAGE`:

```sh
python3 tools/release/release.py 0.3.0 [--commit SHA] [--pipe-clean]   # dry run (default)
python3 tools/release/release.py 0.3.0 --real                          # tag, land, mirror
python3 tools/release/release.py 0.3.0 --real --yes-publish --from crates   # uploads: the owner's word only
```

Owner decisions (2026-11-17): PGO trains on four local cuts (never
redistributed: Xiph derf until 2026-11-23, then the NASA/NOAA training set of
`eval/clipset/pgo_training_2026-11-23.json`, since 2026-12-01 eight cuts of
`eval/clipset/pgo_training_2026-12-01.json`); the GitHub tag goes on its own public
commit (the released tree without internal docs), not on public `main`; the
next version is 0.3.0. Crate publish and GitHub uploads still need the
owner's explicit yes for each release.

Independent stages run side by side (`STAGE_NEEDS`): crates and github
start once the PGO builds are checked; publish waits for both. The plan prints when each
stage should end and refuses a run over `MAX_RELEASE_MINUTES`.

Pre-flight, before launching `--real` (2026-11-21; `land.sh --verify` runs syntax stress since 2a196c2c5; the suites below it does not):
- the base passed stream verification (`run/verified-history`; pass it as `--commit`). Only
  streams gate a release; a failing page or tooling test never holds it back (owner, 2026-12-01);
- `python3 tools/dev/retention.py verify-release` (every durable store the charts read);
- `nc-remote run -- 'cargo build -q --release -p nanocodec-cli && python3 -I
  tools/ci/syntax_stress.py --quick'` at the base;
- the suites neither verify nor `check.sh` runs, on the build box at the base (verify's
  streams part runs `tools/ci/realuse_conformance.sh` for stream-changing ranges since
  2026-12-05; a release runs it here too): `tools/ci/realuse_conformance.sh`,
  `tools/ci/temporal_layers_conformance.sh` and the decoder
  conformance suites (`tools/ci/{hevc,vp9,av1,vvc}_conformance.sh`, `h264_conformance.sh`; the
  counts in "Build and check"): 2026-11-21 found HEVC `extract` broken since 0.5.0 this way;
  each with `--json` (and `JSON_DIR=` for `tools/ci/wasm_conformance.sh`, the browser module
  at every depth) into `docs/results/conformance-<date>/`, then
  `tools/ci/conformance_summary.py DIR --commit BASE` writes its `summary.json`, committed
  with them: published conformance counts and denominators come from that file
  (first: `conformance-2026-11-23`);
- `python3 ~/nanocodec-data/work/overnight/publish_public.py --dry-run` (it and the github
  stage refuse raw video anywhere and a new blob over 4 MiB outside `web/clips/` and
  `eval/results/`).

Failures, resumes and rented machines (fixes after 0.5.0, 2026-11-20):
- **Rented throughput machines fall back**: an encode or scoring session
  (`aws_heldout_chart.py run` / `score-cloud`) whose type has no spot capacity in any
  zone, or that the spot quota refuses, tries the next of
  `aws_session.THROUGHPUT_X86_TYPES` (c7i.24xlarge, c6i.24xlarge:
  [aws-cost-guide.md](aws-cost-guide.md)), one log line each, each within the session's budget
  cap; `--no-fallback` keeps one type. Workers are counted on the machine launched.
  Timing sessions never fall back: their type is the measurement.
- **Root volumes are sized to the job** (`aws_heldout_chart.root_gb`: 12 GB of system
  plus 1.25x the upload and, for `run`, the streams it writes; 0.5.0's 24 GB scoring
  root filled with a whole held-out set's streams). chart_refresh's `delete` step
  removes a replaced build's streams with its cached points.
- **A chart's rented measure is a fleet of small sessions** (`tools/dev/heldout_fleet.py`,
  after 0.6.0 lost a 105-clip scoring session to a spot reclaim and its failed
  checkpoint download): the clips with work go in lanes (about `--lane-minutes` 10 of
  box work each, at most `--boxes` side by side, one wave; `--first` clips in lanes of
  their own, first), each lane `aws_heldout_chart.py run --clip-list`
  then `score-cloud --clip-list` on a c7a.24xlarge. Finished encodes and results come
  back every minute (`Session.pulling`), so a lost box costs minutes; the fleet sees the
  session end and relaunches that lane at once (both tools skip what is done), and a
  session with no spot room within a minute (`--launch-wait`; no type within budget in
  any region fails at once) exits 75 and is tried again after 30 s. One `[fleet]` status
  line a minute (lanes, encodes and points done, ETA, lanes waiting or relaunched) is
  echoed into chart_refresh's own output; `heldout_fleet.py terminate --state
  logs/fleet.json --lane K` ends a lane's box by hand. The remote point cache is seeded
  from this PC's (only the session's clips and families). The chart's render then reads
  the store only: a point missing there fails it with the list
  (`realuse.MissingPoints`; `--measure-missing` for a local chart), since the measure
  step codes every point the render reads (every family of the record, the references
  and both zero lines, the metric-tuned side points).
- **Stages read the release tree, not the launch tree**: crates runs the release
  tree's own `publish_crates.sh` (0.5.0's crates stage ran the launch tree's, which
  publishes the tree it sits in, at 0.4.0), the x86 identity check the release tree's
  `preset_identity.py`; crates and github refuse a tree whose workspace version is
  not the release's, and release.py refuses to run from a tree that does not contain
  the release base.
- **github is idempotent**: the public commit is dated as the release commit (the same
  object on every run); a tag already on origin on the same tree is kept, and the
  release created only if missing (0.5.0's resume pushed a second tag object,
  refused). A tag on another tree stops the stage.

1. **commit.** The base is the newest integration commit whose streams passed
   `land.sh --verify` (`run/verified-history`, which `--verify` appends to and nothing
   prunes; the verified-head files; the kept logs), or `--commit`, refused unless its
   streams passed; the tests part is only reported. In its own worktree the
   workspace version, the lockfile, the crate README and a CHANGELOG section
   drafted from the commit subjects since the last release (`vX.Y.Z` tag, else
   the last `release X.Y.Z` commit) go into one commit on top, which may touch
   only those four files: what ships is exactly the verified code. `--real`
   refuses to commit until the draft is rewritten (its marker line deleted),
   then branches `release/vX.Y.Z`, tags `vX.Y.Z`, and lands the same commit on
   the integration branch (cherry-pick + `land.sh`).
2. **pgo.** `tools/dev/pgo_build.sh` at the release commit, cached by commit
   under `release/builds/`: x86_64 on the build box (`nc-remote`), aarch64 on
   the Jetson (its own toolchain, under `jetson-build.sh`), each the CLI and,
   with the same profile, the C API's `libnanocodec.a` / `.so`
   (`PGO_CAPI=1`), beside a plain release build of the same commit. Training
   uses the PGO training set (`TRAINING_SET`, eval/clipset/pgo_training_2026-12-01.json:
   eight 150-frame cuts at 1920x1080, 1280x720 and 640x360 of public-domain NASA and
   NOAA camera footage, cut locally by the pinned ffmpeg 8.0.1 and SHA-256 checked, in
   `release/pgo-clips-2026-12-01`; "PGO training" below), from collections no dataset, tuning set or CTC
   class uses (BP-3.1 task T5; eval/tests/test_content_id.py), so the profile never
   saw the timed content; the box never gets private clips. Until 2026-11-23 it was
   four Xiph derf cuts, which share a shoot with AOM CTC A2 and A4. Then every
   shipped preset of every codec must code identical streams in the PGO and
   plain builds (`preset_identity.py`: here for x86, on the board with
   `--clip-dir ~/nanocodec-data/clips/quick` for aarch64), and the Jetson's
   PGO-over-plain instructions and cycles on AV1 Fast (60 frames,
   `jperf.py`) are recorded. WASM stays a plain build: PGO needs the profile
   run on its target, and `tools/web/build.sh` builds the browser module as
   before.
3. **crates.** The release tree's `tools/release/publish_crates.sh`: its
   dry run on the build box unless `--yes-publish`, which publishes from this
   PC's `cargo login`. crates.io carries source, so PGO never reaches crate
   users; the CHANGELOG draft and the crate README say so.
4. **github.** Per architecture a tarball (PGO `nanocodec`, `libnanocodec.a`,
   `libnanocodec.so`, `include/nanocodec.h`), `SHA256SUMS`, the notes (the
   CHANGELOG section and a build note) and `upload.sh` (push the tag, `gh
   release create --verify-tag`), in `release/vX.Y.Z/github/`. The tag names a
   public commit: the release tree minus the internal docs (`publish_public.py`'s
   filter), parented on `refs/heads/public` and reachable from the tag alone,
   so public `main` is untouched. Run only with `--yes-publish`.
   **The History page's frame** (not a release.py stage): each frame is a BP-4 benchmark
   report of one day's build on the fast subset ([benchmark-procedure.md](benchmark-procedure.md)
   section 14); a release's frame is added like any report ("The results site", below).
5. **publish.** `--real`: the mirror (`overnight` ref, `mirror.py`,
   `publish_public.py`) and the site (`tools/web/publish.sh` from
   `worktrees/demo-publish`: web/, the results pages and their data included). Dry run: `publish_public.py --dry-run`.

### The results site

One generator, one location. The results pages are `web/results/*.html` and `*.js`; their data
is `web/results/data/*.json`, written by `python3 tools/bench/preview.py` from the benchmark
reports (`~/nanocodec-data/bench/bp4-prep/reports/<dataset>-<machine>.json`, tools/bench/report.py;
[benchmark-procedure.md](benchmark-procedure.md) sections 8-9 and 14) and committed. Nothing
else writes there and no landing regenerates it. To add a report: run `preview.py`, check
the pages locally (`python3 -m http.server -d web`, then `/results/`) and
`python3 web/tests/results-pages.py` (every figure a page shows is in its data), commit
the data and land it; `tools/web/publish.sh` publishes it with the rest of `web/`. The data names reports by file name only: `tools/web/check_public_paths.py` refuses a local path (an absolute or home path, the data root's name, this machine's user or host name) in the results data at every landing, and in every file of the site (the built WASM modules included) before publish.sh copies it; tools/web/build.sh remaps the home, cargo home and repository paths the compiler would write into the modules. The copy leaves out exactly what the scan skips (its `--excludes`). Start the first publish after this change from the updated script (`worktrees/demo-publish` checked out at it first): a run started from an older publish.sh does not run its successor's scan. The
pages type no figure of their own (eval/tests/test_site.py). Decoder speed:
`tools/dev/decoder_speed.py` into `docs/results/decoder-speed-DATE/`, which
`tools/bench/preview_decoders.py` reads. The pre-BP-3 charts, their tools
(`chart_refresh.py`, `nceval.chart render`, the old history and Fixed QP pages) and their
records in `docs/results/` are no longer published.

**Costs and times of 0.3.0** (real release, 2026-11-18, base 1f85eff44; its charts stage,
since retired, is left out):
| stage | where | wall time | cost |
|---|---|---|---|
| commit (+ landing) | PC | 0.1 min (+1.6 min land.sh) | - |
| pgo, x86_64 | build box | 23.5 min | box slot minutes |
| pgo, aarch64 | Jetson, -j4 | 30.7 min (stage 34.0 min, both side by side) | - |
| pgo, identity | PC / Jetson | 1.6 min (297 streams) / 2.6 min (99) | - |
| crates, dry run | build box | 2.2 min | slot minutes |
| github files | PC | 0.4 min | - |
| publish (mirror + site) | PC, GitHub Pages | 5.3 min | - |

`release.py` prints this plan (`STAGE_MINUTES`) before it runs and
refuses a total over 90 min without `--over-budget` (owner, 2026-11-18). PGO over plain on
the Jetson (AV1 Fast, 60 frames, 600 kbps, crowd_mot17_09, the full six-codec profile):
3.04 % fewer instructions, 4.59 % fewer cycles. The release commit's lockfile is
regenerated for every workspace member (`cargo update --workspace --offline`) and checked
with `cargo metadata --locked` over every package: 0.3.0's first cut, b33ba3bb, listed
nc-checkasm at 0.2.0. Its retag c7cf9cd8 changes only Cargo.lock, so it ships b33ba3bb's
binaries (`reuse_binaries`: never a rebuild for a lockfile or
docs-only change; the release notes name the binaries' commit).

**PGO training (2026-12-01, owner question "do we use the right training?").** The
training until then (four 720p cuts, 20 frames each at 600 kbps, the CLI's own flags)
did not look like the benchmark: a profile dominated by the key frame and start-up, one
size and one rate, and none of the record's flags (strict-buffer re-codes, peak = target,
hold with all-skip output), while the references' PGO already trained on the record's
commands (tools/anchors/pgo_train.py). Since then a release trains on
`eval/clipset/pgo_training_2026-12-01.json`: eight 150-frame cuts (one benchmark key
interval) of the same two public collections at 1080p (3), 720p (4) and 360p (1),
people walking, people in water, a pan, people at desks, low light, a static camera,
forward motion and a dark drift, each at a rung of the CBR ladder (each rung twice,
scaled as the benchmark scales it). Every shipped preset codes every cut with the
record's CBR command (`pgo_train.py --set`, `nceval.fairness.command`), our decoder decodes each stream, and the 344
encodes run JOBS at a time. Dev-pool clips cannot be used: the training set must be
disjoint from every dataset and tuning set (eval/tests/test_content_id.py). Measured on
held-out clips (none in either set), streams identical, H.264 veryfast/medium, HEVC
fast/medium, AV1 faster/medium, VP9 faster/medium, VVC fast/medium, AV2 fast/medium at
the record's flags, 150 frames, the 500 rung:
- x86 (5950X, cores 14/15, crowd_mot17_09, lowlight_pp22_004, bodycam_airport,
  static_chirla_s000c3 at 720p and crowd_pp22_189 at 1080p, 5 shuffled rounds, 1,200
  encodes, CPU time): -0.72 % [-1.18, -0.25]; 9 of 12 rungs faster (VVC fast -2.5 %,
  H.264 veryfast -1.7 %, VP9 faster -1.7 %), none significantly slower (H.264 medium
  +1.9 % [-0.7, +4.5]).
- aarch64 (Jetson, core 3, crowd_mot17_09 and lowlight_pp22_004, min of 3 rounds,
  jperf): instructions -1.0 % mean (-2.5 % H.264 medium; 23 of 24 lower), cycles -0.75 %
  mean (-0.2 to -2.1 %; one +0.21 %, within the 0.5 % round spread).
Build time: x86 build box 22 min with the BOLT trial stage included (parallel training;
the old serial training took 31 min the same way); Jetson ~29 min, as before. The
references' PGO still trains on the 2026-11-23 set (tools/anchors/build_anchors.sh); a
rebuild of the anchor stores may move them to this set (`pgo_train.py --set` takes any
tool's record command). history_build.sh keeps the old set: its days' trees predate the
record's flags.

**BOLT (trialled 2026-11-23 and 2026-12-01, not adopted).** Releases use PGO only.
2026-12-01 re-trial on our own hardware (pgo_build.sh with a BOLT stage, not landed:
`-Wl,--emit-relocs`, llvm-bolt 22 (x86, Ubuntu bolt-22) / 23.1.6 (aarch64, LLVM's
release tarball) in instrumentation mode on the 2026-12-01 training, the options below;
streams identical): on x86 (the PC, as the PGO training above) PGO+BOLT against PGO is
-0.01 % [-0.53, +0.50] overall, VVC/AV2 medium about -1.2 % but VP9 slower (faster
+3.1 % [+1.2, +5.1], medium +1.9 % [+0.1, +3.8]); it adds a second training run and
6 MB to the binary. On aarch64 llvm-bolt refuses the binary: the linker's Cortex-A53
erratum 843419 veneers can only be dropped (`--drop-cortex-a53-843419-veneers`) if the
binary never runs on an A53, which a generic aarch64 release cannot promise; it also
skipped a NEON kernel for invalid padding. Earlier trial: Trial on
bf6de9198: plain release, `pgo_build.sh` (release training set: the four derf
clips, 20 frames, every shipped preset) linked with `-Wl,--emit-relocs`, and
that PGO binary through `llvm-bolt-22` in instrumentation mode, profiled on the
same training, then `-reorder-blocks=ext-tsp -reorder-functions=hfsort
-split-functions -split-all-cold`. The c8a.large VM (EPYC 9R45) exposes no
branch records (no `amd_lbr_v2` or BRS in its flags), so sampling-mode BOLT is
not available there; instrumentation needs none. Build on the box: 25 min for
all three. Streams: 43/43 shipped presets byte-identical across the three.
Paired on c8a.large (aws_cpu_ab, CBR 600, 150 frames, the chart's three timing
clips, 6 rounds, cycles, 95 % intervals):

| rung | PGO vs plain | PGO+BOLT vs PGO |
|---|---|---|
| H.264 veryfast | -3.88 % [-4.24, -3.52] | +0.30 % [-0.45, +1.05] |
| AV1 veryfast | -2.56 % [-3.26, -1.86] | -0.73 % [-1.44, -0.02] |
| HEVC fast | -1.03 % [-1.60, -0.44] | +0.00 % [-0.70, +0.72] |
| VP9 faster | -2.52 % [-2.89, -2.14] | -1.73 % [-2.78, -0.66] |
| H.264 fast | -3.53 % [-3.97, -3.08] | -0.77 % [-1.49, -0.04] |
| AV1 faster | -1.65 % [-2.31, -0.99] | -0.64 % [-1.23, -0.05] |
| HEVC medium | +2.11 % [+1.38, +2.83] | +0.36 % [-0.38, +1.10] |

BOLT executed 0.2-0.3 % fewer instructions and moved cycles by -1.7 to +0.4 %,
under the ~3 % that would justify a third build stage and within the Zen 5 layout
noise (up to ~2 %, single link per side here); not adopted. The trial's scripts
(`bolt_build.sh`, `pgo_build.sh --train-only`) were not landed. BOLT would not
apply to the static library or to crate users in any case.

For a Linux CLI PGO build, set `PGO_CODEC_LAYOUT=1` when invoking
`tools/dev/pgo_build.sh` to put each codec's text in a 64 KiB-aligned group.
Small changes within each alignment gap leave the next group's virtual address
fixed. This option uses LLD for the CLI's final link and relies on the normal
profile and the linked Rust symbols. The regular release command remains the
default.

### Measure compression

**Before any long dev run: the smoke (one command, about 7 min, about $0.03).**

```sh
python3 tools/dev/measure_smoke.py          # the whole GPU path on 2 small clips (~7 min); fails loudly
```

It fails (non-zero exit, one `SMOKE FAILED` line) on any error, on any phase over 1.5x its
budget, or over 8 min end to end (measured: about 7). Every `aws_measure` round and job prints its phase
timeline (launch+setup, sync, prepare, run, download; PC scoring and waits) with budgets,
and one `OVER BUDGET` line per phase past 1.5x: inefficiencies are found by the tools.

**Speed mechanisms (2026-11-25):**
- Warm boxes launch from our baked measurement image (`tools/dev/measure_image.py`; about
  1.5 min to ready instead of about 7). After changing `measure_image.package_steps()`,
  bake again: `python3 tools/dev/aws_bake.py` (both architectures, a few cents; it retires
  the old images). Until then boxes fall back to the stock image and install as before.
- A GPU-scored run keeps its round's box while any command still scores (the broker renews
  the box's idle timer, `aws_warm.py hold`), so the next level's round does not launch a
  new box.
- Scores by pictures (`nceval.cbr`): a prebuilt point whose decoded pictures are identical
  to an already-scored point's (our encoder: the reconstruction's per-frame digests; other
  encoders: the stream's SHA-256) reuses its scores; its result records `scores_reused`. A
  condition change that alters only header bits (hold: H.264's fixed_frame_rate_flag) then
  costs its encodes only. (A "hold-inert, no encode" rule was tried and dropped: the hold
  flags change every H.264 stream's header, so no encode can be skipped.)
- When our benchmark conditions change (`eval/tests/test_conditions_lock.py`), land.sh
  prints the command to re-encode the dev baselines once, centrally:
  `systemd-run --user --scope -p MemoryMax=2G python3 tools/dev/rebaseline.py`.

Run from `eval/`. Every tool streams its points (no YUVs), caches by
fingerprint (binary, flags, clip, protocol), estimates its wall time and
splits or refuses runs over 30 minutes (`--over-budget` forces, and is logged).

```sh
# A/B screen of a candidate vs an anchor build (default: same binary, default params)
python3 -m nceval.screen --codec av1 --binary BIN --param a.b=1 [--anchor-binary BIN0] \
    [--clips adopt|train|val|a,b] [--max-level 1|2|3] [--mode real|cqp] [--frames 150|full] \
    [--cpu-plan PLAN | --cpu-summary SUMMARY] [--k K] [--json OUT]
# Two builds (commits or binaries) on the day's L3: after every preset bundle, and daily
python3 -m nceval.levels final-check --old COMMIT --new COMMIT --codecs h264,av1 [--preset NAME]
# Fingerprinted sweep and BD report against anchors
python3 -m nceval sweep  --clipset ~/nanocodec-data/clips/quick.json \
    --encoders nanocodec-av1,svtav1-m12,openh264-baseline --intra-period-seconds 10 --workers 8
python3 -m nceval report --clipset ~/nanocodec-data/clips/quick.json --intra-period-seconds 10 \
    --anchor openh264-baseline --metric psnr_yuv,vmaf_v1
# Absolute sanity checks (section 4)
python3 -m nceval sanity [--sets short,long-gop] [--only measure|checks] --workers 3
# Real-use (J_real) board, one row per run; --phase anchors caches the anchors first
python3 -m nceval.realuse board --binary BIN --rows nanocodec-h264 [--clipset adv12]
python3 -m nceval scoreboard [--rows nanocodec-av1]      # milestone scoreboard into docs/STATUS.md
python3 -m nceval remeasure --clipset FILE --split val --encoders ... --source DB:STRUCTURE  # after a metric change
```

- **Screens: the pool levels** (`eval/nceval/levels.py`, `pool.py`,
  `interval.py`). The default, `--clips adopt`, draws from the pool (every
  natural non-TEST clip of the main, broad, layer-gate and long sets plus
  `pool.json`; sealed families excluded) by a rotation key that is the UTC
  date, stratified over crowd / lowlight / pan / static / bodycam / videocall / other,
  one clip per source family, families disjoint across levels, and a
  rotated start frame for every clip longer than the screen; families are
  dealt round-robin over source datasets, and only clips whose source grade
  allows their size are used (`grade.py` above). Anchor and
  candidate share the draw; the result JSON records it (`--rotation KEY`
  reproduces a run, nothing else picks clips). Levels, in one command:
  L1 quick (the key's chosen set from `eval/clipset/l1_sets.json` once the
  pool response matrix has produced one, else 24 drawn clips; SINGLE-POINT:
  one rung per clip priced on the anchor's cached curve), L2 adopt (48 more,
  single-point too since 2026-11-15: the owner found the pipeline too slow,
  and the full ladder cost 4 candidate encodes a clip, ~2 h on a busy
  machine), L3 final (the other ~75 families: single-point for
  parameter-only changes, the full ladder for code / structural changes and
  charts; `screen --final-estimator`, `final-check --estimator`). A
  single-point level whose deltas trend with the rung (the change reshapes
  the curve) is re-measured on the full ladder (`eval/nceval/singlepoint.py`;
  owner, 2026-11-11). Each level reports the class-balanced J, a 90 %
  bootstrap interval over clips (resampled within strata) and n. L1/L2 stop
  only a confident loss (lower bound > +0.5 %); L3 adopts when the interval
  favours the candidate (mean < 0 and the whole interval below 0 since 2026-11-23, on L3's own
  clips: L2 is a different estimator and is no longer pooled), rejects when the whole interval is above 0, else AMBIGUOUS;
  judged as a guideline, guards listed for judgement. Pool: 190 graded clips, 151
  source families (2026-11-11). `--max-level 2` ranks ideas
  without L3 (not adoption evidence). Replayed on today's 309 recorded
  screens, 59 of 199 WORSE verdicts were statistically ambiguous and 58 were
  guard stops with J ≤ 0; 82 stay confidently worse.
- **Fixed sets** (`--clips train|val|names`): the old staged proxies
  (proxy-4 → proxy-6 → TRAIN; val-proxy-5 → VAL), 2-sigma stage decisions
  and in-stage early stops (`eval/nceval/earlystop.py`). They are what the
  project overfit to: use them to rank ideas only. `--mode cqp` (fixed-QP
  proxy) likewise ranks ideas only.
- **Which build:** `nanocodec --version` names the commit it was built from
  (`-dirty`: local changes); screens, levels, tune and chart print it, record
  it (`build_info`, `binary_commit`), warn loudly when it is behind HEAD in
  crates/ or presets/, and `--expect-commit SHA` (or `NC_EXPECT_COMMIT`)
  refuses any other build. Builds the harness makes itself (final-check's
  arms, chart_refresh on both machines) are each checked against their
  commit's stamp and refused otherwise; final-check builds each arm in its
  own git worktree and target dir (`git archive` sources carry the commit
  time as mtime, which let cargo reuse the previous binary), and reports
  "no code change" instead of +0.00% when the arms' crates/ and presets/
  are identical (byte-identical binaries with different code: refused).
- **Gate level** (`eval/nceval/gatepolicy.py`): evaluation decodes nothing
  by default (`--gate off`; anchors, which have no reconstruction, are
  decoded once for their metrics). `--gate sample` (our decoder on every
  point, the standard decoders on two rungs per curve) and `--gate full`
  remain for explicit diagnosis; conformance itself is the landing check
  (section 2). A run reuses a cached point measured under any gate at least
  as strong as its own.
- **Measurement runs on rented boxes by default (owner, 2026-11-21; `nceval.cloud`).**
  `nceval.quick`, `nceval.screen` (real mode, every level), `nceval.levels final-check`,
  `nceval.fixedqp ab` (pool draw) and `nceval.train run` hand themselves to
  `tools/dev/aws_measure.py`; `--local` runs them here. The PC keeps only landing,
  verify, wall-clock timing and GPU scoring for published charts. A job runs on its
  own committed tree (uncommitted eval/, tools/ or presets are refused at once; a train
  pins its commit for every box). It is refused only when `main` is at
  another measurement protocol (`nceval.cloud.MEASUREMENT_PROTOCOL`, bumped on purpose
  when results stop being comparable), with the fix (`git -C TREE rebase
  main`; `NC_ALLOW_STALE_TOOLS=1` overrides); other tools landings
  refuse nothing.
  `--batch` brings back every finished command's result and fails only after that.
- **Warm boxes (`tools/dev/aws_warm.py`; the default, `aws_measure.py --cold` for a
  one-off box):** a box set up
  once stays up between jobs, keeping the clips, this machine's ffmpeg, libvmaf, the
  environment and its point cache; a job syncs only what changed (rsync) and runs in
  its own directory, several at once up to the box's CPU (32 vCPU a job), and a second
  box starts when it is full (quota-aware). The box deletes its clips, builds and
  points and stops itself after 10 idle minutes (`--idle-minutes`; 20 until 2026-11-24), at the latest after
  its 240-minute lifetime; each aws_measure call (or `aws_warm.py reap`) cleans up
  stopped boxes here and writes their ledger rows. Queued jobs pack: a job joins a
  ready box, a box being set up, or a launch in progress with a free slot (3 jobs a
  96-vCPU box) before it launches one; all warm boxes together may cost at most $6/h
  (`--warm-spend-cap`, `NC_WARM_SPEND_CAP`), above which jobs queue visibly; a new box
  goes to the region and size cheapest per vCPU among those with quota room; a new warm box's worst case may reach $10
  (`--warm-budget`), so it can start in eu-west-1 or eu-central-1, whose spot is about
  2.5x eu-north-1's.
  - Jobs take the cheapest box per vCPU that has a free slot.
  - A box costing over 1.5x a home-region box per vCPU is marked draining: it takes no
    new job and idles out. This is skipped for 30 min after a launch that spilled,
    because the home quota was full then and draining would only launch more boxes.
  - A job whose box spot reclaims goes to another box once. A run
  prints a heartbeat while its own processes use CPU, so a quiet level of a packed
  batch is not killed for no progress. `aws_warm.py status` lists the boxes,
  their jobs, idle time and cost; `aws_warm.py stop` terminates them all. Measured
  2026-11-21 (h264 fast, `nceval.quick`): a new warm box took 15.5 min to launch (a
  queue for spot quota and this machine's launch lock) and set up, then 1.4 min of
  run; the next quick on the same box took 1 min 58 s end to end (sync 5 s, prepare
  21 s, run 1.4 min), against 3.8-10.9 min on the loaded PC. A warm c7a.24xlarge
  costs about $0.58/h ($0.564 spot, root volume and IPv4), and its 10-minute idle
  tail about $0.10 (20 minutes, about $0.19, until 2026-11-24).
- **Encode on boxes, score on the PC's GPU (`aws_measure`, `eval/nceval/gpuscore.py`,
  2026-11-24; no CPU fallback since 2026-11-27).** Always for nceval.quick, nceval.screen,
  nceval.levels final-check, nceval.fixedqp ab and `--batch` (train): when the GPU cannot
  score (a guard: disk floor, GPU memory, a full service, a failed round) the measurement is
  refused with what is wrong and how to fix it, never scored on a box's CPU (owner: no cloud
  scoring, no silent fallbacks; `--score` is gone). The command runs here, scored by VMAFx CUDA on one server, and its points land in the
  local point cache under today's keys. Each batch's missing points are encoded on a warm
  Graviton box in an **encode round**: the same command, run encode-only, replays the
  command's decisions from a seed of the results this run has used and writes the streams,
  rate logs, coded times and per-frame recon digests (the prebuilt layout, `cbr.Bench.prebuilt`).
  These are pulled back as they finish, and the PC decodes each stream with the first
  standard decoder, checks it against the digests, and scores it. A point a round did not
  bring back is encoded here, and counted.
  - **One scoring service, shared by every agent.** Up to 3 commands score at once, in
    one systemd slice (`nanocodec-gpu-score.slice`: CPUQuota 1600 %, MemoryMax 20G for them
    all), on one VMAFx server (`NC_VMAFX_SERVERS=1`) and 4 machine-wide GPU slots, each
    with an equal share of the workers; a batch runs 3 of its commands at once. A command
    starts only with 3 GiB of memory headroom per command in the slice (else it waits, then
    falls back), never to be OOM-killed there. A command holds a place only while a batch
    scores, kept 10 s for its next batch whose streams are already here (quick's probes after
    its L1). Waiters take places oldest first (tickets beside the place flocks under
    `~/nanocodec-data/run/gpu-score/`, since 2026-11-28: a first-poll-wins queue let later
    arrivals in while a quick waited 5 min), up to 60 min (`--gpu-wait`); then the
    measurement is refused.
  - **One encode round per quick (2026-11-28).** The box codes L1 and both probes in the
    batch's first round (`nceval.quick.encode_ahead`: nothing is scored there, so L1 cannot
    stage the probes); the PC still scores the probes only when L1 does not kill. A landing
    that changes the build starts its aarch64 gate build in the background
    (`aws_cpu_ab.py prebuild`). A run's box is left to its 10-min idle timer for the next
    screen (coordinator: ~$0.03 against ~1.5 min for a fresh box), and a box job is polled
    after a tenth of its time so far (1-20 s; every 20 s before, which made each short
    stage take at least 20 s). Scoring overlaps encoding: the batch's commands start with
    its first round, whose streams come back every 5 s, and each point is scored as its
    stream lands (`EncodeRounds.ready_order`, the round's `prebuilt.encoding` marker).
    Each command may fill every GPU slot (`worker_share`); the machine-wide slots share
    them.
  - **Guards (all tested in `eval/tests/test_gpuscore.py`).** At least 8 GB of GPU memory
    free to start, and 4 GB before each batch (3 min wait), at any hour (no fixed window).
    The disk budget before every batch. A guard or round that fails mid-run exits 75, and
    aws_measure reruns that command on the Graviton CPU path (its encoded streams are kept
    24 h for a retry).
  - **Measured:** see docs/aws-cost-guide.md "Scoring on the PC's GPU".
- **On a rented box (`tools/dev/aws_measure.py`, 2026-11-21):** when the PC is
  loaded, put the screen, final check or Fixed QP A/B in front of it, unchanged:
  `python3 tools/dev/aws_measure.py -- python3 -m nceval.screen --codec av1 --binary BIN
  --param a.b=1 --json OUT` (likewise `-- python3 -m nceval.levels final-check ...` and
  `-- python3 -m nceval.fixedqp ab ...`; `--json` is required, `--dry-run` shows the
  upload and the box's commands). Commit eval/, tools/ and the presets first: the box runs
  HEAD. It pins the draw (`--rotation`), resolves final-check's commits through the
  landed-build cache (never a local compile) and runs that command's git checks here,
  uploads the draw's clips only, the builds, libvmaf and this machine's ffmpeg and ffprobe
  with their libraries (Ubuntu's ffmpeg decoded a 29.917 fps clip from a rotated start
  differently from frame 143, so its streams differed), rents one spot box
  (sized to the job from the c7i/c6i pair, falling back through `aws_session.THROUGHPUT_X86_TYPES`; `--budget`
  caps the worst case, default $4; a spot reclaim gets one new box), checks the builds'
  stamps and that the box decodes the two likeliest-to-differ clips exactly as here, runs
  the command with the CPU metrics backend on all its cores (`NC_MAX_WORKERS`), and brings
  back the result JSON (local paths, a `cloud` block: type, price, cost, stage minutes)
  and its lever rows, recorded here. The clips are deleted on the box before it is
  terminated; every session is in the AWS ledger.
  - **Scores are not mixed with the PC's.** The box scores on the CPU (libvmaf,
    nceval.msssim), the PC on the GPU (VMAFx): on 16 points MS-SSIM differed on every
    point (at most 8.4e-7), one frame's VMAF v1 by 2e-6 (the last printed digit) on 2,
    PSNR not at all; J of a 2-clip screen moved by 8e-6 percentage points. So no local
    point goes up and cloud points never enter the local cache: they are kept in
    `~/nanocodec-data/work/cloud-measure` and seed later cloud runs only. CPU scoring is
    portable: the box's points equalled the PC's CPU-backend points (MS-SSIM and VMAF v1
    identical, per-frame PSNR within 1.4e-14). Each run prints its points' `parity` with
    the local cache, and warns loudly if any stream differs.
  - **Measured (h264, `inter_rounding_divisor=4`, L1 of 2026-11-21, 24 clips, 118 points
    uncached on both sides):** PC (4 workers, load ~46) J +0.8093 % [-0.1075, +1.7691],
    CONTINUE, 7.5 min; box J +0.8093 % [-0.1075, +1.7691], CONTINUE (per clip at most
    1e-4 points apart). The box: c7a.24xlarge (no c7a.48xlarge capacity in any zone that
    night), 8.4 min end to end, $0.07: upload 0.6, setup 1.4, the run 4.85, download
    0.05 min. That run's level took 4.7 min with the CPUs 5 % busy: MS-SSIM scored on
    threads that hold the GIL. It now scores in a worker process per point (identical
    scores), and an L1 of 117 new points took 0.6 min (CPUs 27 % busy).
    The same L1 on another draw (`--rotation aws-probe-3`, 116 new points) on a
    c7a.48xlarge: 4.6 min end to end, $0.14 (upload 3.7 GB in 1.25 min, setup 1.4, run
    0.7, of which the level 0.5 min with the CPUs 17 % busy: too few points for 192
    vCPUs; a c7a.24xlarge is the cheaper box for L1).
  - **What to expect.** About 3-4 min fixed (launch ~0.5, upload ~3 GB/min from the PC,
    setup 1.4) plus the run. At the measured ~200 points/min of an L1 level on 96-192
    vCPUs, L3's ~900 ladder points would take ~5 min and a final-check's long-window L3
    (600-frame points, ~4x the cost, on the third of the clips that long) ~10-15 min,
    plus ~3 min to upload its ~9 GB, against 17-30+ min on the PC. These two are
    extrapolations, not measurements.
- **Lens ablations go into the lever ledger:** `nceval.ctc local` leaves a
  `variants.jsonl` (parameters, build) beside its results, and `nceval.ctc
  compare --results ... --ledger nanocodec-av1@faster` records each variant
  against that base (rate and level `lens`: Weighted and J in BD points against
  x264 medium, candidate minus base). A timing session's CPU joins them with
  `nceval.levers cost --summary S.json --codec av1 --base faster --base-point P0
  --point P=PARAMFILE --how '...' --draw CONDITION` (the condition whose own command lines
  were timed; without `--draw` no lens row takes the CPU); `nceval.levers table --codec av1 --base faster
  --rate lens` lists the gradients (Weighted points per 1 % of time). The
  2026-11-16 ablations are in `eval/results/sources/doc-rows-lens-2026-11-16.jsonl`.
- **Fixed QP grids:** `tune.measure_curve(..., fixed_grid=True)` measures
  exactly the given quantizers; `tune.measure_fixed_grid` validates a frozen
  candidate on explicit per-clip grids (see the docstrings).
- **Preset studies on rented boxes (2026-11-21):** `python3 -m nceval.tune search ...`
  runs in slices on warm boxes by default (`--local` here): each slice is one
  `aws_measure` job of `--slice-minutes` (25) of trials, the study's Optuna storage
  going up and coming back, its points scored on the CPU and kept in the cloud cache
  (never the local GPU cache), callgrind on the box; slices repeat until `--trials` are
  done or the study has cost `--max-usd` (default $10). Finalists are not run there:
  `tune finalists` afterwards.
  - **Sensitivity and finalists on boxes too.** `tune sensitivity` sweeps on warm boxes
    in the same kind of slices, its `results.json` going up and coming back; the table
    and space file are then written here. `tune finalists` first measures the
    finalists' CPU on rented single cores from here (`tools/dev/aws_cpu_ab.py`:
    graviton4 for Arm, graniterapids for x86, equal weight, in place of
    the Jetson; kept in the study as `finalist_cpu`). Their long-horizon guards and L3s
    then run on warm boxes in slices. `--local` runs either here. Measured: an H.264
    Fast sweep took 11.1 min end to end on a warm c7i.24xlarge, $0.09. It covered 2
    parameters, 8 values and 16 clips. On the box: sync 1.3 min, prepare 0.4, run
    8.5, download 0.2. The finalists' CPU step took 9.8 min for two H.264 Fast candidates
    on c7g, c8g and c8a .large, in parallel. Each target measured cycles to within
    ±0.25-0.4 %, round sd 0.5-0.8 %.
  - **A between-rungs study (`--seed-preset RUNG`) takes its k from the chord.** Its
    first two trials are the two rungs, always run in full. Once both are measured,
    the stage-1 stop and the finalist ranking use the chord's slope,
    -dJ / (100 dln CPU), instead of the base rung's k. At the base k, 42 of 44 moves
    toward the slower rung were stopped as losses. The k used and its source are
    printed. An explicit `--k` is kept, with a loud warning when it is above the slope.
    `tune front` reports each front point against the chord (J minus the chord's J at
    that CPU): that is the acceptance test.
  - **A study is pinned to one CPU family.** Callgrind counts the kernels the CPU's
    dispatch picks, so a study, or a sweep, records the instance family its anchor
    was counted on (`cpu_family`, e.g. c7a). The cloud driver asks
    `aws_measure --instance-family` for it on resume. A run on another family is
    refused; `--re-anchor` counts the anchor again there, and later ratios are taken
    against that count (`cpu_families` keeps the history). Measured: a 12-trial, 2-parameter H.264 Fast
  study took 4.5 min end to end on a warm c7a.24xlarge (sync 5 s, prepare 21 s, run 3.8
  min), $0.05: about 23 s and $0.004 a trial (32 clips, one rung each, 2 at a time).
- **Tunable parameters and tuning:** heuristic thresholds are registered
  parameters (`param_group!` in `crates/nc-encoder/src/params.rs`; listed by
  `nanocodec params`; set by `--preset`, `--params FILE`, `--param k=v`).
  Search with `python3 -m nceval.tune search|front|finalists|write-presets`
  (`eval/nceval/tune_pool.py`): J_real vs x86 CPU relative to the preset, 32
  pool clips at one rung each, trust region, re-checks on fresh clips,
  finalists CPU-timed on rented Arm and x86 cores and judged on L3 of the study's draw. Nothing lands
  automatically. `docs/handoff/tuning.md`.
  - **The winner's curse (2026-11-22).** A study's best point is the best of many
    noisy trials on about 23-32 clips, so its trial-clip gain overstates the truth.
    Held-out gains measured that night: -0.58 -> -0.17 %, -0.91 -> -0.12 %,
    -0.70 -> +0.04 %, -0.64 -> +0.09 %. Re-measure every finalist on fresh clips
    (`tune finalists`, or the long-window L3 at every key share) before quoting or
    landing it; `tune front` prints this. A study aimed at a small gain (a few
    tenths) needs more clips per trial, not more trials.
  - **CPU from rented cores, not callgrind (2026-11-22).** The tuner's x86 callgrind
    count (then fixed QP on other clips; since 2026-11-23 the trials' own encodes,
    "One measurement per decision") prices the key frame poorly. AV2 t10 counted x1.002 and measured +3.6 %
    (Graviton) / +4.6 % (Zen 5) at 1 key in 150. VP9 t7 counted +4.5 / +8.4 % and
    measured +6.6 / +2.2 %. Use the count only to steer the search. A finalist's CPU
    is timed on its L3's own encodes (`tune_pool.measure_l3_cpu`, "One measurement per
    decision") on the two targets (graniterapids, graviton4), Arm and x86 weighted
    equally, each level and key share charged its own.
  - **Fishtest-style tuning: `nceval.tune spsa` / `sprt` (2026-11-23,
    `eval/nceval/tune_spsa.py`, statistics in `eval/nceval/spsa.py`).** Use this for a
    small parameter vector (2-6 terms) whose gain is a few tenths, where `search`'s best
    trial is mostly noise (docs/handoff/stop-network.md). It has two steps:
    1. `spsa` steers with SPSA. Every iteration measures u +- c_k delta on a FRESH stratified
       draw of samples (clip, key share 1/150 or 1/300, start frame) from the steering half
       of the pool's families. Both sides use the same samples. Each sample's score is
       J + k dCPU at its share, with k the rung's front slope and CPU from callgrind (for
       steering only). No point is picked for its score.
    2. `sprt` tests one point (the walk's end by default) against the shipped rung. It uses
       samples from the other half of the families that no iteration touched, in rounds,
       until the sequential test adopts (a gain of `--delta` or more) or rejects (no gain).
       If the rounds run out it is undecided, which means not adopted. With `--box-cpu` the
       candidate's CPU is then timed on rented cores on the SPRT rounds' own samples
       (rounds recorded from 2026-11-23) and the verdict is restated with it, each sample
       at its share's CPU. That restated verdict is the one that counts.
    `spsa-report` prints a run. State: `tuning/<name>.spsa.json`, resumed by the same
    command; slices of `--slice-iterations` on warm boxes, capped by `--max-usd`.
    The pool limits how much a test can see. 60 usable clips hold a 600-frame window and
    41 a 900-frame one; split in two halves that gives about 56-64 samples a half
    (2026-11-23). One sample's score against the shipped rung spreads by about 2 % (HEVC
    slow pilot), so a half-pool SPRT resolves gains of about 0.7 % (`--delta 0.7`, about
    50 samples). Smaller gains need more samples than the pool has: report them as
    undecided, never as adopted.
    Pilot (HEVC slow): an iteration of 8 samples costs about $0.03 and 2.5 min of box time
    (4 min wall in slices of 3); 4 SPRT rounds of 8 cost $0.11. Numbers are in
    docs/handoff/stop-network.md "SPSA pilot".

### Three-stage checks (fast loop → sized screen → fresh confirmation)

**The order (owner, 2026-12-03: "you MUST STOP the structural failure of doing your local work
on a narrow unrepresentative sample").** (a) The first answer is the local screen's first
stage on the day's draw (`--local --stage1-only`, about 4 min, timed) or the fast loop
(instructions), whose sample is half a fixed list of deliberately diverse and difficult clips
and half the day's stratified draw; no tool defaults to a smaller or hand-picked set. (b) Then
the sized screen. Offline per-block models (fit_gate.py, replays) fit on the whole graded dev
pool and must reproduce real screen results before they are used. Named clips (`--clips`,
FASTBD_CLIPS, frame_cost's `--clip`) are diagnosis only: those tools print "DIAGNOSTIC:
hand-picked clips, not evidence" and their JSON carries `evidence: false`. The clips come from
one place, `eval/nceval/devclips.py`.

**The hard check (tools/bench/hardcheck.py; coordinator's decision, 2026-12-03).** Every
adoption screen, local and paid, first judges the 8 fixed hard clips (the first 8 of
`eval/configs/fast-loop-fixed.json`) apart from the draw: it prints each one's dJ, dCPU and
score and the half's score, names LOOK clips (dJ above +2 %), and stops the screen early only
when the change is clearly broken on them: their chip-averaged mean score above +1.0, or one
clip's dJ above +5 % (the flat-curve clip, the vc1k android indoor darklight call, is never a
stop by itself and is always shown with its per-metric BD-rates). Local mode then codes
nothing more; on the paid chips stage 1, submitted beside it, is shown and nothing more is
coded. The hard clips are never counted in the stage-1 or stage-2 mean, bound or verdict, and
the rotating draw is exactly what it was without them. A hard clip the draw also holds is
coded once, in the hard run, and counts in its stage as the draw clip it is. An early stop's
ledger row is the hard clips' (level `devscreen-hard` or `devscreen-local-hard`, draw
`hard:<seed>`). `--no-hard-check` leaves it out (exact or identity-only checks).

**Every stream-changing adoption goes through one sized screen (owner, 2026-11-29: "improve
the methodology so it's reliable"; docs/analysis/screen-reliability-2026-11-29.md).**
`python3 -m nceval.quick` runs `tools/bench/devscreen.py screen`, the benchmark's own tools in
a small configuration, and is the one adoption path:

```sh
# 1. ideas, ranked fast (16 clips: 8 of the fixed hard list + 8 of the day's draw; one stage:
#    never an adoption; CPU = instructions, free, on the PC's general cores)
python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 --fast-loop \
    [--loop-clips N] [--instruction-workers 8] [--timed-fast-loop [--local]]
#    or the first answer timed: the local screen's first stage (16 clips of the day's draw)
python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 --local --stage1-only
# 1b. key and rate-control ideas on long windows (the same two halves, 900+ frame clips)
python3 -m nceval.quick --codec av1 --preset medium --param rate.x=1 --fast-loop --long-window
# 2. adoption: the day's draw, 16 clips then 48 more (--key-size for a key-frame-size change)
python3 -m nceval.quick --codec av1 --preset faster --param a.b=1 [--base-param c.d=2] \
    [--arm fast:a.b=1,e.f=2 ...] [--plan ARMS.json] [--commit HEAD] [--key-size] \
    [--draw SEED] [--json OUT] [--pool-boxes MAX] [--idle-minutes 20] [--dry-run] \
    [--no-hard-check]
# 2b. a code change (two builds): --both-param forces a condition on BOTH builds; --arm and
#     --param values reach the candidate only (the header and the result's "sides" show each)
python3 -m nceval.quick --codec h264 --arm fast: --base-commit SHA --commit HEAD \
    --both-param layers.count=2 --both-param layers.adaptive=0 --fast-loop
# 3. fresh confirmation of a bundle or a day's net progress: families the first did not code
python3 -m nceval.quick --codec av1 --preset faster --param a.b=1,e.f=2 \
    --disjoint-from RESULT.json
python3 -m nceval.adoption              # the rule's false accepts and power (normal model)
python3 tools/bench/devpool.py status | plan | stop --series c8i
```

- **Long windows (`--fast-loop --long-window`, tools/bench/longwindow.py; owner, 2026-12-02:
  nothing makes up its own measurement).** The one way to measure key frames, periodic keys
  and rate control over long windows. It is the instruction fast loop on 12 sources (default;
  `--loop-clips`) of 900+ frames: the fixed list's long entries and the day's stratified draw
  of the dev pool's long clips (static, crowd, lowlight and pan are the classes that have
  them), one per family, never sealed. Each arm runs at both key shares ("Key shares"): 1 key in 150 on 600 frames
  and 1 in 300 on 900, each source's window its own raw clip (`<clip>-w600`, `-w900`). Each
  share is judged on that window alone (BD-J of PSNR-YUV, VMAF v1 and MS-SSIM, every frame
  scored by score.py), CPU = instructions. The change ranks LONG WINDOW BETTER only when it
  wins at both shares, with the shares' mean beside it. A key report per share comes from the
  same points' stored per-frame scores and frame sizes: the first key's bytes as a share of
  the 1 s buffer, the periodic keys' bytes ratio and the PSNR-YUV and VMAF v1 change at the
  first and periodic keys. It describes and never ranks. Ledger rows have level
  `devscreen-local-fastloop-instr-long` and draw `fast-loop:<seed>:1/150` or `:1/300`. This
  is ranking only; adoption is the sized screen, whose draw codes the 600-frame window on its
  long clips. Private window scripts with their own encode loop or scorer are forbidden
  (2026-12-02: one sampled MS-SSIM on every 8th frame and coded sealed history clips).
  Expect about 2.5 times a fast-loop arm per share (LONG_WINDOW_COST). A day's new long
  sources need their two raw clips made first (about 20 s each, kept with the DEV clips).
- **Monotone presets (owner, 2026-11-29).** A feature's on/off pattern across a codec's
  presets is monotone along the speed ladder, never a checkerboard. Screen each change at the
  two end rungs of the range that can use it and at medium, each on its accepted state. All
  three pass: on at every rung between, unscreened. All three fail: off everywhere. Mixed: a
  CPU-costing feature goes on from the slowest passing rung toward the slow end, a CPU-saving
  one toward the fast end, with the single switch point found by bisecting (one or two more
  screens between the passing and failing ends). Only strong evidence of a real
  non-monotone interaction breaks this: both chips agreeing by more than about 0.3 in score at
  the rung that differs (e.g. HEVC's first-key cap, +0.74 against -0.67). Landed
  checkerboards of near-threshold scores (|score| < about 0.2) are made monotone by the same
  rule from their ledger scores, re-screening only where the switch point is ambiguous.
  Tooling: land.sh runs `tools/ci/check_preset_monotone.py --base <head>`, which refuses a
  change that leaves a parameter's effective values (engine default, `DEFAULT_PARAMS`,
  `slowest.toml`, the rung's file) non-monotone along the ladder unless the commit message
  or a `# Non-monotone:` comment above the pin names the parameter and the measured reason;
  `--all` lists every existing checkerboard for the clean-up. A dev screen that judges one
  change at two or more rungs prints and records (`"ladders"` in its JSON) whether the
  passing set is monotone and, if not, the nearest monotone assignment toward the end its
  CPU sign prefers and the summed score that choice gives up (`nceval.preset_monotone`):
  that assignment is the default.
- **Arms:** `--preset` with `--param`, every `--arm RUNG:NAME=V,...` and every `--plan` entry
  (`{"preset", "params", "base_params"}`) is one screen; a call submits them all at once and
  judges each as it comes back. `--both-param` (old spelling `--base-param`) is on both sides
  of every arm: a condition forced for the comparison, or a base not yet accepted, so a chain
  can screen step n+1 on top of step n while n's verdict is pending. `--param`, `--arm` and a
  plan's `params` reach the candidate only. With `--base-commit` that matters: forcing
  `layers.count=2 layers.adaptive=0` in `--arm` alone screened forced against adaptive layering
  (2026-12-02: -12 % CPU and +0.69 % dJ that were not real). A `--base-commit` screen prints
  each arm's two sides in its header (`fast: base <sha>: <none>; cand <sha>: layers.count=2`,
  with a note for candidate-only values), and every arm's result carries `"sides"` (each
  side's build and full parameter list) and prints them under its verdict.
- **Warm pools (`tools/bench/devpool.py`):** the first screen starts one driver per chip with
  spot timing boxes (c8i.2xlarge, c8g.2xlarge; fleet.py's queue boxes), staged once with the
  DEV clips; every screen of every call takes boxes from them. The size is automatic: each
  driver step targets the least of the chip's demand (its live requests' unsettled jobs over
  what a box codes in 10 min, measured; never leftover queue entries of finished, cancelled or
  abandoned requests), its demand-weighted share of the live spot headroom (quota L-34B43A08,
  1200 vCPU, less every live spot instance, the build box's 96 and 96 for other agents, and
  within the `bench` purposes' 1000-vCPU cap) and `--pool-boxes` (default 48); no budget
  (owner, 2026-11-29: the account's stop line, `fleet.ACCOUNT_STOP_USD`, re-read from the file at
  every launch so a raise reaches running drivers, is the one spend control); it does not grow while more than two rounds of scoring commands wait for the GPU.
  Boxes over the target end once the lower target has held for the idle time. Changes go to
  pool.log with their reason; `devpool.py status` shows target against actual and
  `devpool.py plan` is a dry run on the live queue and quota (`size --series --boxes N` sets
  the owner's cap). Launches from the PC overlap (up
  to 8 per region: `aws_session.MAX_LAUNCHES_IN_FLIGHT`, the room check atomic under the launch
  lock, the room reserved until the instance is launched). A box
  holds at most two units not yet coded, so a screen's 12 units spread over the pool; each
  job carries its own build, sent to a box once and checked by box.py (V2). A lost box gives
  its unsettled units back (fleet's rule) and its slot launches a replacement while the
  account's stop line allows (every running box counted at its $0.32 cap, both chips' pools and
  any other live fleet's: `fleet.COMMITMENTS`, one file per fleet, checked and written under
  one lock; each driver's target also takes only its demand's share of the boxes the stop
  line's room allows both pools, `devpool.affordable_boxes`). With
  nothing queued for `--idle-minutes` (20) the pool stops its boxes and ends. Release builds
  come from aws_cpu_ab's build cache, built once per commit and architecture.
- **Scoring on the PC (`localscore`):** each pass runs in an 8G scope with its in-memory decodes
  under a 5 GB budget (score.py's ByteBudget), and at most two passes score at once (they wait
  for a place, in order, inside the scoring service's 20G slice). A pass killed by a signal
  (OOM, systemd-oomd) keeps what it scored and scores the rest again from the stored streams,
  up to three times; a screen whose scoring still fails keeps its streams and re-encodes
  nothing (`devscreen.py judge` scores them on resume). An adoption screen is priced per arm
  from its rung's last 8 measured arms (`devscreen.measured_arm_usd`).

- **Clips (`devscreen.draw`):** a draw of the dev pool (181 usable clips in 146 source
  families), one clip per family, classes in the pool's clip mix in each stage, every ladder
  rung within the 50 % cap, never a sealed or held-out clip (checked against fast-subset,
  history-set and heldout*); a family's longest clip, coded at 600 frames with a key every 150
  (both windows scored) when it has them (about 10 to 25 % of a draw), else at 150. It rotates
  daily (`--draw`, the UTC date by default): every screen of a day codes the same clips.
  Raw clips are made on first use under `~/nanocodec-data/bench/devscreen/clips` (a name
  keeps the frames it was first made with, `clips/frames.json`); at most the pool, ~22 GB.
- **Plan:** `tools/bench/plan.py` for the rung's benchmark family (the record's CBR
  conditions, the full ladder); base = the commit's release build at the preset plus
  `--both-param`, candidate = the same plus `--param` (family `~cand`). AV1 faster: 96
  encodes per chip.
- **Timing:** the warm pools' boxes (`box.py`: one timed encode at a time on vCPU 1,
  V2/V4/V5/V7/V8/V9, references, canaries). Each queue unit is one clip of one arm with both
  families' jobs in the order A B, B A, ... over its rungs (`fleet.WorkQueue`, `unit`), so
  every pair runs back to back on one core.
- **Quality:** `fleet.py score` on this PC's GPU, the streams decoded by our own decoder
  (`NC_SCORE_OURS_DECODER`, the commit's x86 build); c8g copies c8i's scores by stream
  SHA-256 (our streams are bit-exact across chips). Scored streams are then pruned.
- **The rule (`nceval.adoption`):** per clip, score = dJ + k·dCPU (dJ the BD-J of
  candidate against base, the mean of the clip's windows; dCPU the log ratio of CPU-seconds
  over its ladder, from the same timed encodes; k the rung's front slope), averaged over the
  chips (they share quality; their timing agrees to 0.06 points).
  - **Stage 1, 16 clips:** stop as DOES NOT IMPROVE unless the mean is below 0.
  - **Stage 2, 48 more:** **IMPROVES THE FRONT** only when the one-sided 95 % upper bound of
    the mean over all 64 (Student t) is below 0 and each chip's mean is below 0; else **DOES
    NOT IMPROVE**. **NO VERDICT** when any clip lacks quality or CPU on either chip.
  - **Clips out of view (2026-12-02, the benchmark's V14 rule):** the base arm is the anchor.
    When the BASE's curve on a clip window breaks section 9's rules on any metric (fewer than
    `bdj.MIN_POINTS` rising points after the envelope, e.g. an MS-SSIM or PSNR that does not
    rise with rate), the window leaves the view for both arms, exactly as the report's
    `clip_table` drops a clip whose zero-line curve is malformed (one check,
    `nceval.bdj.anchor_refusals`); a clip with no window left is not judged, never "missing",
    and is not re-coded. The result JSON's `out_of_view` records the clips, the clip-metric
    counts and each reason; the summary prints them. Over `MAX_OUT_OF_VIEW_FRACTION` (10 %)
    of the draw out of view: NO VERDICT with that reason. Only a whole base curve (every
    rung the candidate coded, every metric scored) counts; a short one is a failed encode,
    missing and retried as before. A refusal of the CANDIDATE's curve is still missing (NO
    VERDICT): it is a finding about the candidate. Whole-clip, not per-metric: BD-J stays the
    equal-thirds mean everywhere (a per-metric re-weighting would change the benchmark's BD
    rules, an owner decision).
  - **Curves that do not overlap (2026-12-02, the same V14 rule):** when both arms' curves on
    a clip window are whole but their quality ranges do not touch on a metric (bdj
    `DisjointRanges`, e.g. H.264 veryfast, vc1k_android_indoor_slowmotion_darklight: the
    candidate's lowest MS-SSIM 18.418 dB above the base's highest 18.374), there is no BD. The
    benchmark's report neither extrapolates nor clamps: the family loses the clip
    (`report.NoOverlap`, a `CurveRefusal`) and the clip leaves the common set. The screen,
    whose base is the zero line, does the same: the window leaves the view for both arms,
    counted in the same `out_of_view` record under the same 10 % limit, with its DIRECTION
    (`kinds`: `candidate above` / `candidate below`, `mixed` when metrics disagree; `by_kind`
    counts them) and both arms' mean coded rates in the reason. The summary prints each as
    `DROPPED <clip>: CANDIDATE BETTER EVERYWHERE` or `CANDIDATE WORSE EVERYWHERE`. A dropped
    loser would raise the candidate's mean, so any clip with a `candidate below` or `mixed`
    window gives NO VERDICT, however small its share of the draw, with the reason "candidate
    worse everywhere on CLIP: look" and a `LOOK` line (`look` in the result JSON): an
    adoption never benefits from a dropped loser. A `candidate above` drop stays out of view
    (it can only lower the candidate's mean: conservative). A short curve on either side is
    still missing and retried.
    `nceval.quick --resume RUN` re-judges a finished run with the rule without coding again:
    encodes, instruction counts and scores already recorded are skipped.
  - **Key-frame-size changes** (`--key-size`, a change that makes key frames smaller): the
    owner's allowance, upper bound and chip means below +0.3.
  - **Unification moves** (`--unify`, owner 2026-11-30): a change whose purpose is one setting
    where there were several. It makes a parameter uniform across codecs, makes it monotone
    along a ladder, or removes a special case (a codec `DEFAULT_PARAMS` entry or a preset pin
    with no 64-clip reason). It is accepted at the shared-first allowance: upper bound and
    both chip means at most +0.3, and no worst-clip flag that a look shows to be a real
    failure. A change that adds or tunes a special case is not a unification move and keeps
    the plain rule (docs/analysis/perceptual-feature-audit-2026-11-30.md).
  - **Calibration** (`python3 -m nceval.adoption`, normal model at the measured spread for
    each effect size): 4.5 % of null changes accepted (12 clips "below 0 on both chips": 50 %);
    power 79 % for a 0.2-point gain, 83 % for 0.3, 92 % for 0.5; a +0.2 harm 0 %. Clips
    coded: about 40 for a null change, 60 for a real gain, 20 for a harmful one.
  - **Cost:** about $0.006 to $0.011 a clip and arm on both chips: $0.1 to $0.2 for a
    change stopped at 16 clips, $0.4 to $0.7 for one coded at 64 (veryslow about 2.5 times);
    about 10 min a stage on warm pools.
  - **A rung is not a sample:** one change screened at several rungs is one test of the
    clips (its per-clip response correlates across rungs, 0.96 for
    `rate.startup_temporal_ref`). Re-screening an arm after DOES NOT IMPROVE is a second look
    and needs a new day's draw.
- **Worst-clip flag:** a clip whose dJ is worse than +8 % is printed as `LOOK:` with its name
  and class, and listed in the ledger row's guards, whatever the mean says. It never decides:
  look at the clip (its worst frames, what the change does there) before landing. +8 % is the
  measured 99.9th percentile of per-clip dJ over 448 stream-changing arms (+5 % would flag a
  third of 64-clip screens); the catastrophes it is for lost 23 to 39 % on one clip (11-29:
  av1 veryfast without the partial-transform gate, h264 veryfast exact_finalists, h264 slower
  second ref).
- **Bundles and fresh confirmation (winner's curse):** a step is accepted because it scored
  well on its clips, so it reads better there than on new ones (11-29: about 0.4 points). A
  bundle of related changes (the same mechanism, or parameters that interact) is re-screened
  together as one arm before it is declared in; unrelated changes need no re-test. A bundle,
  and a day's net progress before it is quoted, is confirmed on a disjoint draw
  (`--disjoint-from` the accepting screens' result files): the same rule, on families the
  acceptance did not code.
- **Fast loop (`--fast-loop`; owner, 2026-12-03: "a set of deliberately diverse and difficult
  examples that are fixed (say half) + a random but diverse other half"):** `--loop-clips N`
  clips (default 16): the first N // 2 of `eval/configs/fast-loop-fixed.json` (hard clips
  chosen from 109 judged screen arms, every content class and the pool's resolutions in the
  first 8, each with why it is there) and a stratified draw of the rest of the graded dev pool
  with the screen's daily rotation seed, never a fixed half's family. The header prints both
  halves and the class mix; the result records each clip's half (`clip_halves`) and each
  half's score per chip (`halves`), so a change that wins on one half only shows. One stage,
  FAST LOOP BETTER / WORSE by the score on each chip: for ranking ideas in minutes, never an
  adoption (its rows are level `devscreen-fastloop`, draw `fast-loop:<seed>`). `--clips A,B`
  codes named clips instead: DIAGNOSTIC, `evidence: false`, draw `diagnostic`.
  - **CPU = instructions, by default (owner, 2026-12-02: about six agents' fast loops queued
    30+ min behind each other and the adoption screens on the two timing cores).** A ranking
    needs no timing, so a fast loop is free and local and takes no timing core: every job is
    coded once, untimed, at native speed under `perf stat -e instructions:u` (the CPU's
    retired-instruction counter, user space; run to run within about 0.05 %), its stream
    scored on the GPU as before. A clip's dCPU is the log ratio of the candidate's and the
    base's instructions summed over its ladder, and the score is dJ + k dInstr. Count and
    stream come from the same process, so no stream cross-check is needed. No screen runs
    callgrind any more. `--instruction-workers N` encodes (default 8)
    run at once on the CCD away from the timing cores, never on CPUs 14, 15, 30 or 31 and
    never under `host-timed.sh`'s lock (`localscreen.py fastloop`); it needs
    `kernel.perf_event_paranoid` at most 2 (the PC's is 2). An encode without a count leaves
    its clip without CPU (NO VERDICT). The verdict reads `FAST LOOP BETTER / WORSE (ranking
    only; CPU = instructions)`, the printout says "CPU = instructions (perf, user space) ...
    not time", and the rows are level `devscreen-local-fastloop-instr` with that in
    `x86_how`: never an adoption verdict, nor a speed figure to quote. Size: about the
    encodes' native CPU time over 8 cores plus scoring (H.264 medium, 16 clips: a few
    minutes).
  - `--timed-fast-loop` keeps the timed fast loop: with `--local` on the timing cores (rows
    `devscreen-local-fastloop`), without it on the paid chips. Adoption screens are unchanged.
- **Ledger:** one row per arm (level `devscreen`, draw `adoption:<seed>`, quality and both
  chips' CPU, the flags as guards).
- **Local screen (`--local`; owner, 2026-12-01: "Do you really need full [timing] of BOTH
  [benchmark chips] if the change is in shared encode, not some specific SIMD? The intent is
  not to overfit to our specific benchmark machines." Also: save cost).** The same draw,
  clips, plan, scoring, rule, allowances (`--unify`, `--key-size`), worst-clip flags, monotone
  handling and ledger rows, with one series, `pc`, in place of the two chips
  (`tools/bench/localscreen.py`):
  - **Encodes and time:** every job coded once on the PC's timing cores (CPUs 14 and 15 of
    `timing.slice`, under `tools/dev/host-timed.sh`'s lock, so one timing job runs at a time;
    the siblings 30 and 31 hold only the harness), base and candidate interleaved per clip as
    on the boxes, with box.py's own checks (V2, V4/V9, V5 page-cache residency, V7, V8, V19).
    Raw clips live on disk in one store, `work/localscreen/clips` (diskguard-checked; never
    /tmp, the agents' shared RAM tmpfs: 2026-12-01, killed screens' clips there hit its quota
    and every agent's shell failed with EDQUOT), staged outside the slice a few ahead and
    shared by every arm and the instruction counters through flock leases: the last holder
    removes a clip, a killed holder's lock goes with it, and `localscreen.sweep` (each local
    screen's start and the janitor) removes clips and PID-named scratch no live process
    holds. SIGTERM exits through the cleanup. After each clip, a rung whose base/candidate
    time ratio is more than 8 % from the clip's median pair is coded again, both sides, once
    (the PC has no timing references to bracket a disturbed moment). dCPU per clip is the log
    ratio of these encodes' CPU-seconds over its ladder: actual quiet-core time, never
    instructions alone.
  - **Instruction check:** the CPU's instruction counter (`perf stat -e instructions:u`,
    native speed, within about 0.05 % run to run; owner, 2026-12-02: callgrind's ~40x slowdown
    had 23 processes loading the PC), niced, 4 encodes at once on the CCD that does not share
    the timing cores' L3 (never CPUs 14, 15, 30, 31), beside the timing, on a matched subset:
    per stage, the 3 short-window
    clips first by the SHA-256 of their name, each at its middle rung, base and candidate;
    each count's stream must be the timed one. The median time and instruction changes of
    those pairs must agree within 2 points
    (`localscreen.AGREEMENT_PCT`; 2026-12-01: VVC AMVR at medium counted +3.1 % in callgrind
    but timed +6.7 % on both chips). Otherwise, or with no count, the verdict is
    `NO VERDICT (paid screen required)`.
  - **Quality:** our streams are bit-identical across ISAs, so the PC codes the boxes' streams;
    they are scored by the same `fleet.py score` on the one GPU scoring service (a stream any
    screen scored before is copied from the score index).
  - **Ledger:** level `devscreen-local` (`devscreen-local-fastloop`), the PC's dCPU in the x86
    field with the instruction check in its `how`, the Arm field's `how` saying why it is not
    measured.
  - **Still on the paid chips:** changes to SIMD kernels or ISA-specific code (nc-dsp tiers,
    dispatch); a change the local screen sends there (time and instructions disagree:
    memory-bound or microarchitecture-sensitive); milestone and release confirmations.
    Everything else (shared engine, codec algorithm, preset values) adopts on the local screen.
  - **Size:** no spend; about 1.2x the c8i box time of the arm on two cores (the PC codes
    about 1.2x slower), e.g. a medium-rung arm of 60 clips in 14 min (AV2) and 19 min (HEVC), against 27 and 33 min on the paid pools. Arms of
    several calls share the two timing cores in turn (the lock); scoring waits for the GPU
    service as the paid screens' do.
  ```sh
  python3 -m nceval.quick --local --codec vvc --preset fast --param vvc.dep_quant=1 \
      [--arm faster:...] [--unify | --key-size] [--timing-cpus 14,15] [--instruction-workers 4]
  python3 -m nceval.quick --local --codec vvc --resume RUN   # take up a local screen
  ```
- **Retired:** the packed, untimed quick (L1 + probes), its opt-in CPU step (`--cpu-plan`,
  `--cpu-summary`, `aws_cpu_ab --decision-plan` for screens), `nceval.screen --clips adopt`
  and `nceval.levels final-check`: each refuses with a pointer to `nceval.quick`; with them
  the queue-and-bundle path (`nceval.train`), whose rounds ran those screens. Ranking runs
  (`nceval.screen --clips train|val|NAMES`, `--mode cqp`) and the tune searches stay.
- **Still per landed change:** the `preset_identity` listing of changed presets,
  `static_recovery` when frame structure, references or rate control change, and landing
  conformance (`land.sh --verify`).

**Dev conditions match the benchmark's (owner, 2026-11-24, a general rule).** Every
dimension that changes a result is the benchmark's, through one shared definition, and
`eval/tests/test_dev_matches_benchmark.py` fails on any difference not in its list of
intended differences (below):
- **How ours is run:** the record's CBR and Fixed QP conditions
  (`nceval.fairness.own_conditions` reads docs/benchmark-fairness.toml: `--strict-buffer`,
  `--peak-bitrate` = target, the phase's `rate.key_cap_buffer`, `rate.first_key_lookahead_off=1`,
  `hold.enable=0`, `stream.encoder_info=0`; no `--temporal-layers`, so each preset's own
  structure applies, as procedure rule 4 gives every encoder). `NC_CONDITIONS=default`
  studies the shipped defaults instead (said loudly; its points carry their own identity).
  Until 2026-11-24 dev ran the shipped defaults (lookahead on, 1.15 bound, peak 2x, hold on).
- **Ladder, metrics (VMAF v1.0.16, libvmaf PSNR and float MS-SSIM), machines, CPU weight:**
  as below.
- **Intended differences:** dev scores the encoder's reconstruction (decoding is checked
  separately); it compares a candidate against its own base, so the benchmark's anchor and
  zero line do not apply; it adds the 600/900-frame key-share windows the benchmark defers;
  its CPU is a paired change on its own encodes, not an absolute speed; its scores are
  class-balanced (its draws are stratified by class); L1 and L3 code one rung per clip, so
  their score is the point quality, not a BD.
- **Decision score (2026-11-24):** the benchmark's BD-J (`nceval.bdj`, which
  tools/bench/report.py also uses): the mean of the full-overlap BD-rates of PSNR-YUV, VMAF
  v1 and MS-SSIM (dB), the BP-3.9 envelope, the monotone rule, at least 2 points and any
  overlap that is not empty (BP-3.14, owner, 2026-11-25; 4 points and half the span before).
  The earlier J_real, (full + lower-half BD) / 2, is printed beside it
  (`j_real_mean`) and no longer decides.
- **Fixed QP points:** `fixedqp ab` codes the benchmark's six base quantizers
  (`nceval.ctc.conditions.ours_points`, which tools/bench/plan.py also uses), decided on
  BD-J; one-frame key studies (`--key-share`) still walk to the key's rates.

**Same ladder and machines as the benchmark (BP-3.10, 2026-11-24).** Every dev screen and
tune (`nceval.quick`, `nceval.train`, `nceval.levels`, `nceval.screen`, `nceval.front_k`,
`tools/dev/aws_cpu_ab.py`) follows `docs/benchmark-procedure.md` on what it codes and where it
times it:
- **Ladder:** 300 / 500 / 800 / 1200 kbps at 720p30, scaled per clip ×(pixels/921600)^0.75
  ×(fps/30)^0.5, a rung above half the source bitrate not coded. One definition,
  `eval/nceval/rate_ladder.py`, read by `tools/bench/plan.py` and `cbr.clip_targets`, so the
  two cannot diverge. (Until 2026-11-24 the screens coded 150/300/600/1200 scaled by pixel
  rate^0.75: of the 221 pool clips, 217 had the screens' three legal rungs then, 206 now;
  four legal rungs 188, now 187; the pool's targets sum to 26 % more kbps.)
- **CPU machines:** c8i.2xlarge (Granite Rapids) and c8g.2xlarge (Graviton 4), eu-north-1
  spot, encodes on vCPU 1 and the harness on another physical core
  (`tools/bench/pinning.py`); zen5 (c8a.2xlarge, on demand) is an optional third target.
- **CPU weight k:** the front slopes in `eval/configs/front_k.json`, to come from the
  benchmark's c8i "ours" CBR report (`python3 -m nceval.front_k generate --report`).

The one intended difference: dev scores our encoder's reconstruction and compares a
candidate against its base, both ours, on the same encodes and box, so the benchmark's
anchor, zero line, fairness record and timing references do not apply. Base and candidate
interleaved on one core cancel the box's level and drift, which the references exist to
correct across jobs. So a dev screen does not refuse jobs on V6's reference divergence (the
benchmark's 2 % limit, `report.REFERENCE_DIVERGENCE`); it refuses only past
`report.DEV_REFERENCE_DIVERGENCE` (10 %, a broken box), owner 2026-11-29. V6 stays a refusal
for benchmark runs. A pool job handed back unsettled three times is quarantined with its
reason (`fleet.RELEASE_LIMIT`), so its screen gives NO VERDICT rather than looping.

- **Spot quota (coordinator, 2026-11-21):** the account has 512 standard spot
  vCPUs in each region, eu-north-1 for everyone first. A spot session whose region
  is full launches in eu-west-1, then eu-central-1, instead of waiting
  (`aws_session.SPILL_REGIONS`; same tags, ledger, idle self-termination and reap;
  AMI, key pair and security group per region; `aws_warm.py status` lists every
  nanocodec instance in all three regions); it waits only when all are full. `aws_measure.py` sizes the box to the job
  (`--instance-type auto`, the default: the largest of 32/48/64/96 vCPU that
  still gives each worker 8 points, never a 48xlarge for one job), and
  `aws_session.py` reads the quota and the account's spot usage before a
  launch and, when there is no room, prints `WAITING for spot quota` and
  waits in line (up to 90 min, then fails loudly; never a fallback to the
  PC), always keeping the build box's 96 vCPU free while it is not running.

### Representative dev sets (dev-A active, dev-B confirmation)

**Why (owner, 2026-12-05: "we spent ages wasting time because the dev clips are not
representative ... it's completely crippling").** The graded dev pool came from other datasets
than the published rating's: about 96 % of the rated "ours" clips come from collections the pool
never drew (Wikimedia Commons, vcd2 calls, epic_kitchens, UCF_Crimes, YouTube-UGC). So L1T2
(chunk 1) read -1.13 % (7 of 7 cells better) on the dev evaluation and +1.72 % at H.264 medium on
the history clips, carried by drones (+14..+21 %) and an orchestra (+13..+19 %). Measured the same
day: under the dev tool's own conditions those history clips give the same losses (neda_manor
+16.3, orchestra +14.0, rva_jaani +11.5); non-overlapping windows of the same source videos do too
(+19, +17, +25); the chunk evaluation's 6-7 cells per codec and rung never drew the pool clips
that also fail (otw portrait crowd +10/+16, VC-1K slow outdoor +5..+9). The record:
`~/nanocodec-data/scratch/repr-set/` (twins-, test-i-, neighbours-, wholepool-*.json).

**The definition (`eval/nceval/devsets.py`: the one definition of the dev sets; its callers
today are the dev-set chunk_eval runner and the selector's training data, and chunk_eval takes
`--definition {a,b}` from it once this lands; the graded-pool screens, `nceval.quick` and
pool_ab, still draw the graded pool until they are moved).** Two
disjoint sets mirror the three rated datasets: dev-A (`eval/clipset/devrep_a.json`, ACTIVE:
tools judge on it) and dev-B (`devrep_b.json`, CONFIRMATION: a result is confirmed there before
it lands; nothing is tuned on it). Each definition lists built clip sets
(`~/nanocodec-data/clips/<set>.json`, made by `eval/clipset/build_pool.py`):

- **"ours" (97 rated):** for each rated clip a TWIN, a window of its own source file
  (`eval/clipset/twins_select.py`: the benchmark clip's length, size and frame rate; 10 s from
  every sealed window where the source allows, else at least 1 s; not in the source's opening
  10 %), else a SIMILAR clip of the same dataset and category, nearest in the content space;
- **VC-1K (100 rated):** clips of VC-1K never used, by the benchmark's own stratified draw
  (`select_vc1k.py --dev --name ... --seed ... --disjoint-from ...`), no grade filter (the rated
  100 had none); strata the dataset has run out of (dark and low-light outdoor) are listed as a
  shortfall, with vcd2 substitutes marked as such;
- **AOM-CTC (34 rated):** CTC sequences the rated set does not use (A1 720p, A3/A5 10-bit, E),
  converted as the benchmark converts (`eval/clipset/aomctc_devrep.py`).

`python3 -m nceval.devsets status` lists each set and checks that dev-A and dev-B are disjoint
(no clip, no overlapping window of one original asset; disjoint windows of one shoot are a
repeat on new frames, not independent evidence); `draw --n N [--seed DAY]` gives the day's draw
(datasets in the rated mix 97 : 100 : 34, strata in turn, rotating daily) and runs the same
check. Membership is frozen: `eval/clipset/devrep_<a|b>.lock.json` lists each clip and its built
file's hash, every read refuses a set that differs from its lock, and `devsets freeze --set X`
rewrites a lock only after a deliberate rebuild (in the same commit as the reason).

**Who runs the representativeness monitor, and what it means.** The agent that runs a dev
adoption evaluation (today: a chunk_eval arm on a dev set; `--definition` once chunk_eval takes
it) runs the history curve check for the same build pair and prints
`python3 -m nceval.devsets monitor --dev JUDGE.json --history CURVECHECK.json --cell
h264@medium` beside its verdict. The monitor compares QUALITY with quality (dJ on both sides,
with each side's clip count); the CPU-inclusive score stays the dev adoption decision and never
enters it. It exits 1 on DIVERGENT (beyond 1.96 standard errors); a DIVERGENT or WATCH line goes
to the coordinator with the verdict, and the adoption waits until the coordinator names the
cause. It is an indicator, not a calibrated test: the dev figure pools a ladder of rates per clip,
the history one is a point per clip, and footage of one source is not independent. On 2026-12-05
it reads chunk 1's dev dJ -1.13 on 7 clips vs history +1.72 on 22 as z +2.0 DIVERGENT, the whole
pool's -0.27 as WATCH, and dev-A's +0.56 on 175 clips as consistent.

**The seal is by original asset and window, not by family, for these sets** (owner decision,
sealed log 34; `eval/nceval/benchwindows.py`, applied by `devsets.entries` to every clip and by
the builders at selection): a source is known by its asset ID (the original's canonical name, so
a symlink, a second mount, a downloaded copy or a CTC resolution variant is one asset; reviewed
alternate edits in `KNOWN_VARIANTS` or an entry's `asset_id`); a rated AOM-CTC sequence is sealed
whole; any other sealed cut seals its window, and a dev clip's FINAL cut (its stored frames at its
rate, plus a frame and the rate-rounding slack) must keep 1 s from it; a decoded or source hash
equal to a sealed one is refused; a clip without a source file that exists, or without finite
non-negative timing, is refused. The rated VC-1K recordings and those the rated selection's build
excluded are sealed whole, like the rated CTC sequences. A source is also recognised by content (its size and
the hash of its first and last MiB), so a renamed copy of a sealed file is that file; an excerpt
whose frame zero moved carries `origin_asset` and `origin_offset` and is checked on its original's
timeline. The graded pool's own whole-family rule
(`nceval.pool`) is unchanged.

**How dev clips are built (`eval/clipset/build_pool.py`, recipe `BUILD_RECIPE`).** The rate is
the source's real one (frames over the video's own time span; a declared rate only where it
agrees within 2 %); the window is cut in SOURCE time and its frames are taken one for one (every
other one above 30 fps), so a variable-rate window holds exactly its own frames, and the source
times of the first and last frame taken (`source_first`, `source_last`, and `source_end` where the
last one's display ends) are recorded for the seal; a build whose encode duplicated or dropped a
frame, or whose rate cannot be established, FAILS (exit 1, nothing published, the previous set
untouched): every new output is made and checked in a staging directory, published under a
content-addressed name, and the manifest replaced in one step only when every job passed; a scene
cut found in the stored clip is mapped to its frame's source time before the window is shortened;
a stored clip is reused only when the same recipe made it from the same source bytes; a build
deletes only regular files its previous manifest listed, in the set's own directory under a name
it publishes, by their own directory entry (never a link's target), and one build of a set runs at
a time.
The invariants (one implementation each, `eval/nceval/sourcetime.py` lists them): one interval
function for dev clips AND rated cuts (a rated cut's recorded interval, else its certificate in
`eval/clipset/sealed_intervals.json` from `python3 -m nceval.benchwindows certify`, valid only for
the exact manifest row and source bytes it was made from and with an intact check digest, else its
whole source is sealed: re-run `certify` after editing a sealed manifest; a re-run keeps every
earlier certificate it cannot renew and every earlier source fingerprint, so it never unseals; it
refuses, writing nothing, when a certified row was renamed or deleted, a manifest renamed or
dropped, or a row's cut changed, until each is migrated explicitly with `--rename OLD=NEW` (a key
or a whole manifest), `--retire KEY` (its bytes sealed whole under no row) or `--recut KEY`, all
logged in the file's `migrations`); one identity function
(`benchwindows.identities`: the file's name, ALWAYS its content fingerprint, a reviewed asset_id and
an excerpt's original, all checked), and each dev clip bound by its lock to the source bytes and cut
it was frozen from; every ffmpeg and ffprobe call on a
source names its video stream (v:0).
A clip built before this recipe carries the source interval its set's lock certified from the
source's frame times (`devsets freeze`); without a recorded or certified interval a clip is
refused (docs/analysis/clip-repeat-audit-2026-12-05.md).

**Sizing a verdict to see a tail.** A tail that hits one clip in N is missed by a draw of n
clips with probability (1 - 1/N)^n. Measured on chunk 1's L1T2 (whole graded pool, H.264 medium,
like-for-like): 7 % of the pool's clips were worse than +5 % and 1.2 % worse than +10 %, against
13 % and 10 % of the 30 history clips; a 7-clip cell (the chunk evaluation's shape) showed no clip
above +5 % in 60 % of resamples and read a negative mean in 62 %. So a structure, layer or rate
change is judged first on a 48-clip draw of the active dev set at ONE rung per codec (medium),
then on 16 clips at the other rungs, with the curve check as the guard.

### Re-fit (offline re-optimisation from whole-pool captures)

Owner, 2026-12-03: tuned values with an observable ground truth are re-fitted from captured
statistics of the whole graded pool, not guessed and screened one at a time. The runner is
`tools/dev/refit.py` over `nceval.refit` (registry: `nceval.refit_targets`; inventory and
plan: docs/analysis/offline-refit-inventory-2026-12-03.md).

**When:** after a significant change to what a family's inputs are (a new analysis input,
search, cost model or codec), and before guessing a value by hand. `refit.py list` shows
which datasets the change made stale (any commit after the capture's that touches its
inputs); re-capture those first (each dataset's README has the command and cost).

**Commands** (this PC, read-only on the datasets, one niced thread, minutes; never CPUs
14, 15, 30, 31; no GPU):

```sh
python3 tools/dev/refit.py list                       # targets, datasets: missing/incomplete/stale/current
python3 tools/dev/refit.py fit TARGET [...] | --all   # fit on FIT, report FIT and CHECK
python3 tools/dev/refit.py report                     # one table of every kept fit
python3 tools/dev/refit.py emit --out FILE            # the parameter lines + screen commands
```

- **Split:** the pool's families hashed into FIT and CHECK by `--seed` (default: the day),
  the hash `nceval.tune_spsa` uses; every clip of a family on one side. TEST and adv12 are
  never read (`devclips.graded_dev_pool`).
- **Validation gate:** each target states how its offline objective is checked against real
  whole-pool outcomes. Measured and poor (Pearson r under the target's `min_r`): refused,
  nothing emitted (`--diagnostic` shows it). Missing: the fit runs flagged, and the pool A/B
  of its emitted lines is the first validation. Stale or incomplete datasets emit nothing
  without `--allow-stale` (flagged in the file).
- **Forms:** simple (thresholds, linear terms); one engine value across codecs unless the
  data show a codec reason; monotone along the ladder (project onto the nearest monotone
  assignment before the A/B). A stub target says what dataset its fit still needs.

**What confirms a bundle:** `emit` never applies anything. The emitted lines go through one
`tools/dev/pool_ab.py run` whole-pool A/B (quality explained per class) and then the
standard adoption screen (`nceval.quick --local`, the inclusion gate) at the monotone-ladder
rungs. Offline objectives rank; only real encodes adopt.

### Fast front (a monitor of the whole front)

**A MONITOR, NOT AN ACCEPTANCE TEST.** The fast front measures how far a build moved our
speed-quality front, every codec and preset on both chips, as the end-to-end check of the
adoptions. No change is adopted, rejected or tuned on it, so its clips never become a tuning
set; adoption stays with `nceval.quick`.

```sh
cd eval && python3 -m nceval.fastfront --commit A [--against REF ...] [--codec C ...] \
    [--dry-run] [--json OUT]
python3 tools/bench/fastfront.py auto      # the scheduler's run: main against its last build
```

- **Set** (`eval/clipset/fast-front.json`, `tools/bench/fastfront.py`): all 30 clips of the
  fast subset, the full CBR ladder and all 35 presets: the 150-frame window on every clip (a
  600-frame history clip cut to its first 150 frames, `bench/fastfront/clips`) and on 2 long
  clips also the 600-frame encode with a key every 150 (both windows) and the single-key
  600-frame encode. Every job is a job from the 11-28 history with only the build swapped
  (that day's benchmark conditions). (Until 11-29 it was 10 clips chosen by a search against
  the same history it was validated on: in-sample, as accurate on a new build as 10 random
  clips.)
- **Paired:** the build and each reference (default 0.9.0 = 042fd9eb1) are coded together on
  the dev screens' warm pools, each clip and family's rungs one queue unit with the builds back
  to back on one box and core (A B, B A, ...). No stored history CPU and no machine factor
  (the factor added 0.5 to 1.0 points of per-clip noise). `--against-measured RUN` adds an
  earlier run's builds, marked UNPAIRED.
- **Decomposing a move:** `--settings-of REF [--settings-fallback REF2]` runs `--commit`'s
  code with REF's effective preset values (engine and codec defaults, slowest.toml, the rung
  files: tools/ci/check_preset_monotone.py's model), pinned per rung as `--param`. A parameter
  added since REF takes REF2's value (a later commit that restored old values). That is the
  code's own effect at fixed settings.
- **Resume:** `--resume RUN` (the run's name under `bench/fastfront/runs`, without the chip)
  collects a run already submitted, with the same `--commit`/`--against`, and codes nothing.
  Quarantined jobs do not stop a run: it scores what was routed, and each preset compares
  over the clips and windows it has.
- **Per preset**, against each reference: dJ (the set mean of per-clip BD-J, a clip's windows
  averaged), dCPU (the set mean of per-clip log CPU ratios), score = dJ + k·dCPU with k the
  rung's front slope, and its 95 % bootstrap interval over clips. No per-preset call: at 30
  clips a preset's day move has an SE of about 0.5 points.
- **The front, the calls:** each build's front is the Pareto set of its presets in
  (log Mpx/CPU-s, BD-J against x264 medium~psnr on the set), joined by chords. The front moved
  by the mean vertical gap between the two fronts over the speed range both span (BD-J at
  equal speed, negative = better), per codec and over the combined front, each with a 95 %
  bootstrap interval over clips, called FORWARD or BACK only when the interval excludes 0.
- **Automatic (`auto`): off since 2026-12-02.** `tools/dev/verify_schedule.py tick` (the hourly
  verifier timer) used to start `fastfront.py auto --commit <main>` as the `nanocodec-fastfront`
  unit once a day. It costs ~$1.48, over the signed-spend line, and a scheduled job cannot sign
  an attestation, so the launch gate refused it every day (last run 2026-12-01). It stays off
  until the owner approves a standing attestation for it; until then run `auto` by hand with
  `NC_ATTEST`. `auto` measures main's head paired against the last whole-front build measured in
  main's lineage (by any run, manual or auto; the first time, 0.9.0), skips while another fast
  front runs, when main has not moved since, and within 20 h of the last one, and raises a
  watchdog alert (`alerts.log`, journal tag `nanocodec-alert`) on any BACK call. Its record:
  `~/nanocodec-data/bench/fastfront/auto.json`.
- **Size:** two builds (the build and its reference) are 17,640 encodes over both chips:
  about $1.5 and 19 min once the pools reach it (the launch gate prices the plan before any
  build or box; over 15 min, so a run by hand passes `--justify`). A single codec (`--codec`)
  costs h264 ~$0.11; the others in proportion to their encode time. Results go to
  `~/nanocodec-data/bench/fastfront/results/<stamp>-<commit>.{json,txt}`.


### Curve check (a regression guard on the held-out history clips)

**A GUARD, NOT A TARGET.** `nceval.curvecheck` codes ONE rate rung per clip of the history's
held-out clips with a build and reads each point's distance from that clip's stored RD curve
(a history day's points). It answers "did this build lose quality on content the dev pool
does not hold, at the benchmark's conditions?" with pass or fail and the worst clips. It is
never used to tune a parameter, rank ideas or choose between arms (that would fit the held-out
set the benchmark reports on); adoption stays with `nceval.quick`. Its draw rotates daily.
Why: the 2026-12-03 history point was 1.6 to 3.4 BD-J points worse on every H.264 preset,
carried by two drone flights and an orchestra (+12 to +60 % on those clips), from a commit that
had passed the dev screens, which never held that content at 600 frames with a key every 150.

```sh
cd eval && python3 -m nceval.curvecheck run --commit C [--main M] [--codec C ...] \
    [--baseline DAY|latest|release] [--clips 12 | --all] [--json OUT] [--dry-run]
python3 -m nceval.curvecheck replay --day DAY [--main-day DAY]   # stored points, free
python3 -m nceval.curvecheck calibrate --day DAY --baseline DAY  # one point vs BD-J
```

- **When:** before any stream-changing landing (the codecs it touches) and on each day's
  head (all codecs, `--main` the previous head, so a day's own change is separated from the
  distance to the baseline).
- **Curves:** the baseline day's points of the history series (`bench/bp4-fasthist-<day>*-c8i`,
  read by the benchmark report's loader): the 150-frame view, the 600-frame view with a key
  every 150 and the single-key 600-frame view (`~k600`, `--no-single-key` leaves it out).
  Default baseline: the best released day (2026-12-01, 0.11.0); `release`, the last released
  day; `latest`, the last stored day.
- **Points:** the baseline day's own jobs (the benchmark's command, conditions checked against
  `nceval.fairness.own_conditions`), only the binary swapped. 12 of the 30 fast-subset clips
  by default, every content class present and the long clips in their share; the rung rotates
  over the ladder along the clips (every rung coded across a family's clips), all seeded by
  the date.
- **The plan is frozen first** from the baseline day's planned jobs (never from what was
  scored): every expected family, clip and window must have a stored curve holding every
  planned rung, and a scored candidate point bound to its own job's encode (the same job's
  stream SHA-256 and the manifest build's binary SHA-256), else no verdict; with `--main`,
  main's points too. A run name taken up again must match its manifest (builds, baseline
  commit, the effective commands and clip files, dataset, draw, limit). A box, scorer or report
  failure is INCOMPLETE and is recorded in the ledger with its cause; a FAIL already proven
  stands.
- **Distance:** per window and metric, the log-rate distance at the point's quality from the
  stored curve (the benchmark's envelope and rising-point rules, the BD-rate PCHIP); J the
  mean of PSNR-YUV, VMAF v1 and MS-SSIM; a clip's windows (the single-key families both, as
  the report's own-clips row) and a family's clips averaged in log. Outside the curve's range
  only the curve's monotone bound decides; the end chord's figure is printed as a diagnostic.
- **Verdict and exit status:** a clip is over the limit (`--limit-pct`, default 4 %) when its
  J or its proven lower bound exceeds it, within when its J or proven upper bound does not;
  an undecided clip is coded again at the nearest interior rung. FAIL (exit 1) when any clip
  is over, whatever else is missing; INCOMPLETE (exit 3) when any expected point is missing or
  undecided; PASS (exit 0) otherwise; 2 for an empty or unknown selection. Every `run` outcome
  is appended to `bench/curvecheck/ledger.jsonl`. False alarms, as estimates (replays of the
  tool's own draws over the stored days 11-28 to 12-03, families whose every drawn clip has a
  full-curve BD-J of at most 1 %): 1.2 / 0.22 / 0.10 % of family draws FAIL at 3 / 4 / 5 %
  (`calibrate`); the external review's replay of the first version found 3.7 / 1.2 / 1.1 %.
  Read a FAIL's clips before acting.
- **Acceptance (2026-12-04):** replay, 12-02 against its own curves (35 families, both kinds,
  30 clips): PASS, 1,470 of 1,470 decided, largest |J| 7e-14 %. 12-03 (91960d8a7) against
  12-02, H.264, the 12-04 draw: FAIL (exit 1), 96 of 96 decided, every preset and both kinds
  failing on the orchestra, drone (rva jaani) and kitchen clips; on all 30 clips the drone
  (neda manor) too (+49 to +70 %). Live, `run --commit bc39d6fb2 --codec h264 --baseline
  2026-12-02 --date 2026-12-04` through the build box, the GPU scorer and the follow-up rungs:
  PASS (exit 0), 96 of 96 decided, 108 of 108 streams (96 drawn, 12 follow-ups) identical to
  the history's; the follow-ups came from re-scored PSNR-YUV lying 1e-13 dB past a curve's
  end, since read as at the end (END_TOLERANCE).
- **Cost:** H.264, 6 presets, 12 clips: 96 encodes on the build box (about a minute of its
  CPUs; the first run also uploads the clips to its store, `nanocodec-data/work/curvecheck/
  clips`) and about a minute of the PC's GPU; no timing, no paid boxes. All codecs: about
  560 encodes. `replay` and `calibrate` read stored points only.
### Measure speed

- **No private measurement scripts (owner, 2026-12-02).** Every measurement goes through a
  standard, tested, documented tool; an agent never writes its own scorer, counter loop or
  callgrind scraper (2026-12-02: a private MS-SSIM window scorer that sampled every 8th
  frame steered key-policy decisions with wrong numbers). A need no tool covers is added to
  the tool (with a test and a line here), not scripted beside it. The tools:
  - **What the encoder holds on the heap, and where it is allocated:**
    `tools/dev/heap_census.py` (valgrind dhat on the benchmark's CBR encode, one run per
    `--config CODEC@PRESET[:nv12][,name=value...]`): every allocation site whose blocks are
    64 kB or more, with its stack (file:line), block size, live and total block counts,
    lifetime as a share of the run and bytes at exit, and `FULL-RES` on blocks the size of a
    plane of the clip's own size (a size match; the stack says what the buffer is). `--remote`
    builds the worktree's encoder on the build box with line tables and runs there. It is the
    heap half of the no-retained-input proof (docs/handoff/zero-copy-input.md, "Proof").

    ```sh
    python3 tools/dev/heap_census.py run --clip quick:crowd_mot17_09 --frames 8 --rung 800 \
        --config h264@veryfast --config av1@medium,spatial.layers=2 --config vp9@fast:nv12 \
        --remote --expect-minutes 14 --out remote-out/heap-census
    python3 tools/dev/heap_census.py report remote-out/heap-census [--config vp9@fast] [--min-kb 64]
    ```
  - **Per-frame / per-layer instruction counts and attribution:**
    `tools/dev/frame_cost.py` (callgrind, one dump per frame at the encoder's
    `frame_boundary::frame_done`; the frame's type and layer from the rate log's
    `temporal_layer` column). Two arms are A/B'd with a stream-identity line.

    ```sh
    python3 tools/dev/frame_cost.py run --codec h264 --preset veryfast --clip quick:crowd_mot17_09 \
        --frames 30 --param layers.count=2 --arm base=BIN_A --arm cand=BIN_B[,a.b=1] \
        --remote --expect-minutes 8 --out remote-out/fc1   # on the build box; local without --remote
    python3 tools/dev/frame_cost.py report remote-out/fc1 --class T1 --by fn|file|line [--match REGEX]
    ```

    `run --labels` also codes each arm natively with `--label-dump` and the report adds each
    arm's decision shares of the coded leaf area per frame class: offered to the static skip,
    static skips, exact copies of the reference, intra, and each analysis search path
    (static, one position, window at zero, hierarchical), and each leaf size (`leaf WxH`:
    the partition's mix). Use it to see which gate moved before reading the per-function diff.
    Conditions are the benchmark's CBR command (`nceval.fairness`) at the clip's ladder rate
    (`--rung`, default the middle rung). Binaries built before the frame boundary landed
    are refused (no per-frame dumps). `--by file|line` needs line tables: a `profiling` build
    (release builds attribute by function only). A 6-frame 720p veryfast arm takes ~2 s of
    callgrind; anything over about 2 core-minutes goes `--remote`.
  - **Cycles, instructions and cache refills under concurrency (PC, Jetson, Mac):**
    `tools/dev/concurrency_counters.py`: N concurrent encodes per arm, arms interleaved per
    round, whole-encode user-space counters (jperf's perf_event_open; Jetson/Graviton Armv8
    L2/L3 refill and bus events, the PC's Zen 3 L2/L3/DRAM events; on the Mac P-core cycles
    from proc_pid_rusage per `bench/bp4-mac/TIMING-METHOD.md`), stream identity per clip.

    ```sh
    python3 tools/dev/concurrency_counters.py --codec h264 --preset medium --frames 60 \
        --arm base=BIN_A --arm cand=BIN_B --concurrency 4 --rounds 3 --cores 0,2,4,6 \
        --clips quick:crowd_mot17_09,quick:pan_jaad_0117,quick:lowlight_pp22_004,quick:bodycam_airport \
        --json remote-out/cc1.json
    ```

    PC: never the timing cores (refused); Jetson: under `jetson-timed.sh`, from a repo
    copy; Mac: under `caffeinate -i`, `--clip-root` on the RAM disk, `--concurrency 3`.
    `--stdin-arm NAME` feeds that arm the clip on stdin (copied) instead of the mapped file:
    two arms of one binary isolate the input path with identical streams. The report adds
    each arm's aggregate frames/s and summed peak RSS (Linux) under the load.
  - **Long-window quality (keys, rate control):** `nceval.quick --fast-loop --long-window`
    ("Three-stage checks", "Long windows"; both key shares); never a private window scorer.
  - **Whole-encode instruction counts of a screen's encodes:** the local screen's
    `perf stat` counts (`tools/bench/localscreen.py`); **hot-path audit:**
    `tools/dev/hotpath_audit.py` (below); **Jetson single-encode counts:** `jperf.py`.
- **Host instructions** (preferred): `valgrind --tool=callgrind <binary>
  encode ...`, `callgrind_annotate --inclusive=yes`. openh264-baseline is
  44.3M instructions/frame on `crowd_mot17_09` 720p QP 36. Callgrind counts
  each `memset` byte, so confirm memset-driven wins on the Jetson.
- **Hot-path audit (every speed round, owner 2026-11-27):** run
  `python3 tools/dev/hotpath_audit.py PROFILE --binary BIN` on the round's
  release callgrind profile (`profiling` build, `--dump-instr=yes`) of each
  codec touched, medium and faster, and fix what it lists before tuning
  kernels. Self-cost rankings hide three overheads it shows: a function's
  cost split by the inlined source file it came from; small out-of-line
  helpers (many calls, few instructions each, where inlining also drops
  work a caller discards); and `memcpy` / `memset` / `malloc` by caller,
  with the fixed copy sizes and copies of read-only data (a `const` table
  indexed at run time is copied to the stack per call: make it a `static`);
  tiny hot loops outside nc-dsp (a scan, fill or clear inside a large
  function); and hot functions whose register saves and restores are a
  fifth of their cost (split the rare path out of line).
  `inline` hints are measured, not assumed: LLVM ignores `#[inline]` often,
  and `#[inline(always)]` can push a larger caller out of line. On
  2026-11-27 it found VP9 -3.8 %, H.264 -0.85 % and HEVC -0.6 % that kernel
  profiling had missed.
- **Jetson counters** (no perf or valgrind there), from its repo copy:

  ```sh
  python3 tools/dev/jperf.py --rounds 3 --input s/static720.ivf --input s/crowd720.ivf \
      bins/base bins/cand -- decode --codec av1 --input {} --output /dev/null
  ```

  Instructions are exact run to run: use them for small changes and
  bisecting. Cycles (min of 3+ rounds, ~0.5 % spread) add cache and branch
  effects. Wall time (~1 % noise, quiet machine only) is for absolute,
  rate-matched comparisons: `tools/dev/host-timed.sh python3 -m nceval speed
  --clip C --encoders ... --core 14 --runs 5` (Jetson: `--core 3` under
  `jetson-timed.sh`).
- **PC timing cores:** logical CPUs 14,15 and their SMT siblings 30,31 are
  reserved for timing (cgroup cpusets: the user's app/session/background
  slices and system.slice run on 0,2-13,16,18-29; CPUs 1 and 17 are faulty
  and stay offline). Every x86 wall-time or fps measurement runs under
  `tools/dev/host-timed.sh CMD` (one timing job at a time, in
  `timing.slice`), pinned to 14 or 15; the chart's time-x86 step and
  `tools/web/bench.py --cpu 14` do this. Setup, if a reboot or new account
  loses it: root drop-in `/etc/systemd/system/user@.service.d/delegate.conf`
  (`Delegate=cpu cpuset io memory pids`), `systemctl set-property
  system.slice AllowedCPUs=0,2-13,16,18-29`; as the user, `systemctl --user
  set-property {app,session,background}.slice AllowedCPUs=0,2-13,16,18-29`
  and `~/.config/systemd/user/timing.slice` with `AllowedCPUs=14,15,30,31`.
- **Which machine (2026-11-24): [aws-cost-guide.md](aws-cost-guide.md)**, the measured
  cost guide every tool default and agent follows; check today's prices, offerings and
  quota with `python3 tools/dev/aws_choose.py WORKLOAD --hours H --boxes N` before a
  launch, and report spend against that estimate.
- **Cloud runs (AWS, $300 total budget (owner, raised from $200 on 2026-11-21), ledger
  `~/nanocodec-data/work/aws/ledger.md`, audit `check.sh` there):** only
  through `tools/dev/aws_session.py`. It refuses a session whose worst case
  (bid cap x lifetime) exceeds its budget. It tags everything
  `Project=nanocodec` and uses one-time spot with a hard `shutdown -h`
  lifetime. It fails fast (readiness checks, a pipe-cleaner stage, stall and
  error watches with the remote log tail). On every exit it terminates and
  verifies, then deletes its key pair and security group and writes the
  ledger. The account is shared: never touch anything not tagged
  `Project=nanocodec`.
  - `tools/dev/aws_timing.py` runs the chart's paired x86 timing on bare metal
    (default `c7i.metal-24xl`). Every point is paired with x264 medium and
    SVT-AV1 M13 in rotated rounds, one pair per physical core, the whole set
    twice. It also times M13 with `--asm avx2` for the AVX-512 effect.
    2026-11-12, 23 points: 13 min, $0.10; the two repeats agreed within 1.1 %
    (median 0.4 %); streams equal to the PC's.
  - `tools/dev/aws_heldout_chart.py` re-measures the chart on held-out pool
    clips. Encodes run on a large spot box; the bitstreams, rate logs and
    recon digests come back (`cbr.Bench.prebuilt`, chart `--prebuilt`). They
    are scored here, or (`score-cloud`, about 25 min for 13k points) on a
    second box with the CPU metrics backend, and only the result files come
    back into the point cache. 2026-11-12 run: 71 clips, $0.63 encode, $0.60
    final scoring session. `score-cloud --record docs/results/bd-vs-speed-SET-builds.json` scores
    every family on its recorded build in one session, low rungs judged on the whole chart
    (a session of a few families judged on those alone); `--session I/N` splits the clips
    over sessions (only their streams go up), `--region` uses another region's spot quota
    (512 vCPU each: two c7a.metal; eu-west-1 often has no metal capacity, eu-west-2's quota
    is 5).
  - *(Legacy, pre-BP-3: the speed series below are the old charts' machines; BP-3.10 times on
    c8i.2xlarge, benchmark-procedure.md section 2.)*
  - **Server Arm (Graviton4), the old site's third speed series** (2026-11-17,
    [graviton-speed-2026-11-17.md](results/graviton-speed-2026-11-17.md)): aws_timing.py on `c8g.large`
    (2 Neoverse V2 cores, no SMT, eu-west-1, on demand), with the Jetson's aarch64 builds: our chart build from
    the board (`nceval.jetson.ensure_build`, copied here) and its references copied into
    `~/nanocodec-data/anchors/aarch64/bin`.
    CBR chart: `aws_timing.py --instance-type c8g.large --binary B
    --tools-dir ~/nanocodec-data/anchors/aarch64/bin --expect-version ... --repeats 1 --points ...` in a few
    sessions side by side, then `anchor_chart_timing.py merge --machine 'AWS c8g.large, one pair at a time'
    --build C` into `docs/results/bd-vs-speed-timing-graviton.json`.
  - **x86 without AVX-512 (Zen 3), the old site's fourth speed series** (2026-11-17,
    [zen3-speed-2026-11-17.md](results/zen3-speed-2026-11-17.md)): aws_timing.py on `c6a.large`
    (`aws_timing.ZEN3_MACHINE`: EPYC 7R13, AVX2 only, eu-west-1, on demand) with one x86 release build of
    ours and the x86 references. Its two vCPUs are one core's SMT threads: the timed thread runs on vCPU 1
    (`aws_timing.TIMED_CPUS`) beside the system's vCPU 0, and the platform note says so. The readiness stage
    records that our binary refuses `NC_DSP_ISA=avx512` and SVT-AV1's selected asm level.
    CBR chart: `aws_timing.py --instance-type c6a.large --binary B --repeats 1 --points ...` in about 8
    sessions side by side, then `anchor_chart_timing.py merge --machine 'AWS c6a.large, Zen 3, one pair at
    a time' --build C` into `docs/results/bd-vs-speed-timing-zen3.json`.
- **CPU A/B on rented cores (the benchmark's timing machines since 2026-11-24, BP-3.10;
  before, the .large targets of [cpu-targets-2026-11-21.md](results/cpu-targets-2026-11-21.md)):**
  `tools/dev/aws_cpu_ab.py` measures base against candidate (commits, or binaries, each with
  its own `--param`s) on several CPUs at once, one 2xlarge box per target and shard, both
  sides interleaved on vCPU 1 of one box (A B, B A, ...; `cpu_ab_box.py` with jperf's
  counters), the harness pinned to another physical core (`tools/bench/pinning.py`, as the
  benchmark's boxes):

  ```sh
  python3 tools/dev/aws_cpu_ab.py --base 87fe15c9 --cand da273f66 --rungs hevc:fast,av1:faster
  python3 tools/dev/aws_cpu_ab.py --base B --cand B --cand-param analysis.hme_level1=0 \
      --rungs hevc:faster --targets graniterapids,graviton4,zen5
  python3 tools/dev/aws_cpu_ab.py --plan PAIRS.json --boxes 5     # many pairs, split per target
  ```

  Defaults: the four quick clips of the decision handoffs (crowd, bodycam, pan, lowlight),
  150 frames, CBR 600, 5 rounds, targets `graniterapids` (c8i.2xlarge) and `graviton4`
  (c8g.2xlarge), eu-north-1 spot, no spill to other regions (`cpu_ab_shard.TARGETS` also has
  `zen5`, c8a.2xlarge on demand, never a default; an x86 and an Arm target need the builds
  as commits, since a binary serves one architecture; `--box-budget` caps each box, default
  $1). One run holds at most 200 spot vCPUs
  (`MAX_RUN_VCPUS`, 25 boxes): the region's 1200-vCPU quota is shared with the benchmark.
  It prints, per rung and target, the change in
  cycles (CPU time where a box counts none) as the mean of the per-round paired log ratios
  over the clips with a 95 % interval, the instruction change, the extra PMU events and the
  rounds' sd; `summary.json` in the run directory. A commit is built once per architecture
  on the build box (aarch64 cross compiled: 5 min cold, the Jetson's toolchain and default
  target CPU) and cached in `~/nanocodec-data/work/cpu-ab/builds`, keyed by commit,
  architecture and the release profile.
  - Builds of different commits run side by side, up to 4 per architecture, each in
    its own warm target directory on the box. Only two requests for the same commit
    and architecture wait for each other.
  - Every stage prints progress and fails loudly past its limit.
  - The landed-commit cache (`build_cache.py`) cannot serve these builds: it holds
    the gate profile (release without LTO), x86 only.
  - Measured on a real pair, both commits uncached, 4 builds: the builds were ready in
    6.6 min. One after another they took about 12 min (4 x ~3 min). Warm directories
    took 3.1 min; the two new directories, cold, took 4.7 and 6.4 min. Spot boxes, budget-capped,
  self-terminating, a failed box retried on spot (on demand only with `--retry-on-demand`, 2026-11-24: docs/aws-cost-guide.md rule 6); the clips go up cut and compressed
  and die with the box. Measured 2026-11-21: one rung (4 clips x 5 rounds) is about 1.5 min
  of encodes after about 2 min of launch and upload, under a cent; the 62-rung calibration
  on 15 boxes took 20 min wall and $0.15.
  - The notes below were measured on the .large targets used until 2026-11-24.
  - **The .large PMU counts cycles, instructions and one more event at a time** (seven at
    once all multiplex: the probe keeps what fits and rotates L2D refill, LL miss, backend
    stall, L1D refill and branch mispredicts over the rounds). Instructions in these VMs move
    about 0.03 % run to run (exact on the Jetson).
  - **Targets are CPUs, not judges (owner, 2026-11-21):** where they differ on a change, that
    is a fact about the change on those cores, as AVX2 against AVX-512 is. Calibration
    against 62 recorded Jetson A/Bs (results file): rung-level correlation with the Jetson
    0.78-0.83, no sign disagreement where both moved 0.3 % or more on Graviton3/4 (one on
    Graviton2); the bigger cores keep more of an instruction cut (the sub-pel surface: Jetson
    +0.04 %, Graviton -0.26..-0.41 %, instructions -0.83 %). Zen 5 (c8a.large, counts cycles
    too) correlates 0.62 with the Jetson; c7i.large (its two vCPUs one core's SMT threads)
    had a 3.2 % round sd and is not for everyday use. Per-round sd: Jetson 0.5-0.65 %,
    Zen 5 0.64 %, Graviton4 0.69 %, Graviton3 0.72 %, Graviton2 0.96 %.
  - **Proposed rule (2026-11-21, for the coordinator; `levers.combined_cpu` still weights
    Jetson 2 : x86 1).** Every day: Graviton3 and Graviton4 (and zen5 for x86) in one call. A
    CPU change is judged on the whole set: no target may regress by more than its interval
    plus 0.3 % (a per-rung interval is about +-0.3 %). The Jetson (`jperf.py`, its timing
    lock, one job at a time) is the small-cache point for a periodic pass: memory-bound or
    analysis changes before they land on a preset, release numbers and the published charts.
- **Hardware encoders (NVENC):** `nvenc-h264|hevc|av1` (P4, `-tune ll`) and
  their `-p7hq` variants (P7, `-tune hq`) are chart references on the BD
  axis only (`nceval.chart` `HARDWARE`). Measure them like any family
  (`chart measure --points nvenc-...`), at most 2 NVENC encodes at once
  machine-wide (`slots.nvenc_slots`, which also waits for 0.5 GiB per
  session plus 1 GiB of free GPU memory: VMAFx shares the card). Their speed
  (`tools/dev/nvenc_timing.py`: frames looped in GPU memory so it times the
  encoder, not ffmpeg's read-and-upload pipeline; one stream and the
  aggregate of 1/2/4/8 parallel streams, the one owner-approved exception to
  the 2-encode rule) goes in `bd-vs-speed-timing-nvenc.json`; render puts
  them in their own table and on the x86 chart only, by aggregate
  throughput in their own style, never on the Pareto front.
- **Jetson profile** (where the time goes; perf is unavailable there):
  `tools/dev/pcsample.py` samples the program counter by ptrace.

  ```sh
  ~/nanocodec-data/jetson-timed.sh python3 tools/dev/pcsample.py record \
      /tmp/p.txt -- ./nanocodec encode --codec hevc --preset fast ...
  python3 tools/dev/pcsample.py report /tmp/p.txt ./nanocodec --top 40
  python3 tools/dev/pcsample.py report /tmp/p.txt ./nanocodec --callers
  ```

  Self time per function, about 5000 samples a minute; `--callers` names
  who calls each libc hot spot (memcpy, read). Reading the input YUV shows
  up as libc `read`: harness I/O, not encoder work.
- **Off means free:** a lever that lands switched off, or any change meant to
  leave default encodes alone, must cost nothing at defaults: identical
  streams, instructions within layout noise on both platforms.
  `tools/dev/offpath_ab.sh --jetson HEAD` measures your commit against its
  parent (`--head C <path>` re-measures a landed commit at HEAD) for every
  codec at Default and Fast. If the off path costs something, test the flag
  per block or frame, not per coefficient.

### Multi-stage cloud runs

Why: the BP-3 benchmark run took about 19 h against a 3 h estimate, and its failures were found
one at a time at full scale ([RCA](analysis/bp3-benchmark-rca-2026-11-24.md); the run's numbers in
[bp3-run-lessons](analysis/bp3-run-lessons-2026-11-24.md)). Every run of several cloud stages
(benchmarks, chart refreshes, trains of many arms) follows five rules:

1. **Rehearsal first.** A small run through every stage (whole sample clips, the largest and the
   smallest, with one forced spot reclaim) passes before the full launch (`fleet.py rehearse`).
2. **Validity during the run.** Each record is checked against the report's validity rules as it
   arrives, and refused work is redone while the boxes are up, never in a fill-in pass afterwards.
3. **Stages overlap.** A stage starts as soon as its first inputs exist (scoring while encoding,
   history with the main fleets), not after the previous stage ends.
4. **Measured status and ETA.** Progress, rates, ETAs and spend come from measured records
   (`fleet.py status`), never from estimates; an ETA given to the owner names its basis.
5. **One approved envelope, no mid-run stops.** The preflight prices the whole run with a stated
   margin (`fleet.py preflight`); once approved, nothing inside it stops the run for approval.

Every tool that rents spot also follows the reclaim rules of
[aws-cost-guide.md](aws-cost-guide.md) ("Spot reclaims: every tool is designed for them"), and
`tools/ci/check_aws_launchers.py` enforces the launch rules.
Results come back through `Session.download_new` over 8 parallel ssh links in tar batches, never
one stream (a US box's single stream ran at 2-3 MB/s on 2026-11-27); measurements and the S3
staging decision are in aws-cost-guide.md "Pulling results back".

### Reference builds

Our timed encoder is a PGO, fat-LTO release build; the references it is timed against
get the same treatment as far as their own build systems go (results audit
2026-11-23, finding 12). The policy, for every reference encoder and timing machine:

- **Built by `tools/anchors/build_anchors.sh --opt`** (prefix
  `anchors/<machine>-opt`), with the distribution's gcc, each project's own release
  flags, **no `-march`**: every encoder keeps the runtime ISA dispatch it ships.
- **LTO** where the project's build offers it: x264 `--enable-lto`, SVT-AV1
  `SVT_AV1_LTO` (its default), VVenC `VVENC_ENABLE_LINK_TIME_OPT` (its default), and
  CMake's `CMAKE_INTERPROCEDURAL_OPTIMIZATION` for libaom, AVM, x265 and Kvazaar
  (policy CMP0069 set NEW for old minimums). openh264's Makefile offers none: gcc's
  `-flto=auto` in its `CFLAGS_OPT`, archived with `gcc-ar`, the harness linking with
  `-flto`. libvpx's configure offers none: built without.
- **PGO** for every encoder (BP-3.1 task T4), trained on the benchmark record's own
  commands (`tools/anchors/pgo_train.py`: every charted family of the tool but the
  `+drop` rows, CBR at 600 kbps and Fixed QP at the middle of its CTC table, via
  `nceval.fairness.command`) on the release's PGO training set
  (`release/pgo-clips-2026-11-23`), never a dataset clip. A project's own route where
  it has one: SVT-AV1 `SVT_AV1_PGO` (PGOCompileGen / PGOCompileUse), libvpx
  `--use-profile`, x264's `CFLAGSPROF`/`LDFLAGSPROF` hooks (what its `make fprofiled`
  uses, with our training instead of its eight option sets). x265, libaom (one profile
  for aomenc and `svc_encoder_rtc`), Kvazaar, VVenC and openh264 (trained through the
  harness) get gcc's generic `-fprofile-generate` / `-fprofile-use
  -fprofile-partial-training` (`gcc_pgo_flags`). AVM is not trained. The BP-3 store is
  `anchors/x86_64-opt-bp3` (with our own PGO build, `BUILD.json`, and `SHA256SUMS`).
- **Per machine:** x86_64 built on the build box; Graviton built natively on a
  Graviton box (`tools/dev/aws_reference_builds.py graviton`), with x265's SVE/SVE2
  kernels (x265 picks them at run time; the BP-3 store `anchors/aarch64-graviton-opt-bp3`
  with `--install` it, `--ours COMMIT` for our aarch64 PGO build beside them, `--no-ab`); the Jetson keeps the board's own build (its
  gcc predates x265's SVE2 kernels, which the Cortex-A78AE lacks).
- **Same streams:** LTO and PGO must not change a byte. `tools/anchors/reference_ab.py`
  codes one chart clip with the timing plan's command lines on the old and the new
  build and compares the streams (and times both, interleaved, pinned).
- **Record:** each build writes the exact configure line, compile and link flags, LTO
  and PGO to `PREFIX/build-flags.json`; `python3 tools/anchors/build_record.py collect
  x86_64=PREFIX graviton=PREFIX` copies them to `tools/anchors/build-flags.json`, which
  the pages print and `eval/tests/test_reference_builds.py` checks covers every
  reference family on every timed machine.
- **One switch:** `nceval.config.REFERENCE_BUILDS` names the build each timing
  machine uses (`aws_timing.py`, `release.py`). Quality encodes
  on x86 run the same build (`nceval.config.quality_reference`, QUALITY_MACHINE:
  `cbr.anchor_tool` and the openh264 driver), so each reference's quality and speed
  come from one binary: x264 medium codes different bytes on the rebuilt binary,
  and cached points key on the binary's hash, so its points are re-measured.
- **AVX-512:** x265 runs its AVX-512 kernels only with `--asm avx512` (x265 leaves
  them off by default); the chart's commands do not pass it.
- **Measured 2026-11-23** (`reference_ab.py`, handheld_mot17_10, 60 frames, the plan's
  commands, 3 interleaved rounds pinned to one core; new/old CPU time, median and
  range):
  - Rung 1200 kbps. c8a.large (Zen 5), old = the plain `anchors/x86_64` build (same gcc 15.2): every
    stream identical except x264 medium, whose stream also differs with a plain build
    of the same pinned source today (plain, LTO, PGO and LTO+PGO builds all give one
    stream), so the change is not LTO's or PGO's. x264 0.960-0.985, x265 0.962-0.971,
    SVT-AV1 0.949-0.969, libvpx 0.941-0.966, libaom 0.985-0.988, openh264 0.991.
    Dispatch: x264 AVX512, SVT-AV1 "up to avx512icl", x265 AVX2 unless `--asm avx512`
    (then x265 medium 0.93x of its default, but a different stream: on Zen 5 `--asm avx512`
    changes x265's output at ultrafast, superfast and medium; on Zen 3 it only warns and
    codes the default stream).
  - c8g.large (Graviton4), old = the Jetson's gcc 11.4 builds: x265 0.906-0.929 with
    different streams (also with `--asm` limited to Neon: compiler version, not SVE,
    not isolated further), SVT-AV1 0.910-0.922, libvpx 0.937-0.941, libaom
    0.936-0.961, x264 0.960-0.990; all streams but x265's identical. The Jetson's
    openh264-harness has no `--bitrate`.

### Inspect a stream (standard stats map)

`python3 -m nceval.streamstats STREAM.ivf --source SRC.yuv --width W --height H
[--json frames.json]` (from `eval/`; AV1 from any encoder; needs `aom-inspect`
from `build_anchors.sh aominspect`): per-frame bits by category, block sizes
and modes, skip share, transform sizes, MVs, qindex, PSNR. Matched-size
comparison with SVT M12: `tools/dev/compare_av1_svt.py`
(`docs/analysis/av1-vs-svt.md`).

H.264 and HEVC (any encoder): `nanocodec stat --codec hevc|h264 --input S
[--json tallies.json]` decodes with our decoders' analysis (codec-neutral
block records, `nc_common::stream_stats`) and writes per-frame tallies;
`python3 -m nceval.streamstats --codec hevc|h264 S` summarises them (key / P:
block, prediction and transform sizes, intra classes, MV precision, residual
coverage, QP behaviour, SAO, bit split). Example:
`docs/analysis/soc-encoder-tools.md`. The analysis is a Cargo feature,
`analysis`, off in every normal build, so normal decoders contain none of it.
`stat --codec hevc --records FILE` also writes every picture's block records
(position, size, prediction class, vectors, coded flags, bits);
`tools/dev/hevc_block_compare.py --ours A --theirs B --source CLIP --width W
--height H` lays two encoders' streams of one source on an 8x8 grid and prints
where their classes, bits and luma error differ (`docs/handoff/hevc.md`
"VC-1K: block-by-block diagnosis").
`stat` exists only in an analysis build of the CLI, in its own target dir:
`CARGO_TARGET_DIR=~/nanocodec-data/targets/analysis cargo build --release
-p nanocodec-cli --features analysis`. `streamstats.py` runs `$NC_ANALYSIS_BIN/nanocodec`
(default: that target's `release/`). Landing checks build only the default
configuration; `tools/ci/check.sh`'s full run adds the feature-on clippy and
tests.

## 4. How to judge a change

### Metrics and protocol

- **Quality metrics:** PSNR-YUV, VMAF v1 at native geometry (profile
  `vmaf-v1`; internal and relative, not comparable with published 1080p
  VMAF; `--vmaf-display` gives the 1080p 10-bit display protocol) and
  MS-SSIM, at equal thirds in J_real (Mark, 2026-11-11; VMAF v0.6.1 NEG is
  no longer used or measured: v1's ADM already caps the enhancement gain and
  it has no VIF). Never mix metric protocols or frame counts in one
  comparison (`eval/nceval/metrics.py` fingerprints them).
- **PSNR cap: 60 dB per plane per frame** (owner, 2026-11-20; libvmaf's 8-bit
  cap, `framepipe.PSNR_CAP_DB`, also on per-frame XPSNR). It was 100 dB: on a
  grayscale clip a DC-only chroma plane scored 100 dB and an invisible ±1
  chroma error 84 dB, swinging PSNR-YUV 4 dB and the clip's J 14 %. Cached CBR
  points (screens, charts, levels) are re-capped on read
  (`cbr.under_psnr_cap`): an old point whose per-frame Y is at most 60 dB and
  mean chroma at most 56 dB is unchanged by the cap and kept; only the rest
  (flat-chroma and near-lossless points, 956 of the site charts' 57,750) are re-measured when next used.
  Aggregate-only caches (fixed-QP screen points, tune, tune_pool, fastbd,
  fidelity, svc_chart, sweeps) have the cap in their fingerprint. Numbers
  published, screened or recorded in the ledger before that commit used
  100 dB; on the four site chart views it moves seven (family, clip) BD-J
  by more than 0.1, none by more than 0.5 (docs/handoff/eval-methodology.md
  "PSNR cap 60 dB").
- **XPSNR (reported, never in J or a decision; Mark, 2026-11-17):** final
  checks and results scoring (CBR chart `measure`, `fixedqp gap --clipset`,
  held-out cloud scoring, the standards lens) record XPSNR-YUV per point and
  report BD-XPSNR beside J (ledger column `xpsnr`, site metric "XPSNR");
  screens, tuning and sweeps do not. It is scored in the same VMAFx pass as
  VMAF and MS-SSIM (our extractor, `ext/vmafx-patches` 0011; on the CPU
  backend ffmpeg's xpsnr filter, which agrees within 0.005 dB per frame).
  Cached points without it keep serving J and are re-measured only by a run
  that records XPSNR (`cbr.Bench.xpsnr`, `REAL_XPSNR_REVISION`); no cache key
  changed. Details: docs/handoff/vmafx-gpu.md "XPSNR".
- **Metric tools:** VMAF v1 and MS-SSIM are scored on the GPU by VMAFx in
  one process per point (default; `NC_METRICS_BACKEND=libvmaf-cpu` selects
  pinned libvmaf + `nceval.msssim`), PSNR in numpy. A missing VMAFx tool or
  GPU stops the run; there is no silent fallback. Both backends give the same
  stored values (VMAF v1 at 6 decimals, MS-SSIM within 2.2e-6), so cached
  points stay valid across them. Build and numbers:
  `docs/handoff/eval-throughput.md` "GPU VMAF".
- **Benchmark procedure (BP-3.10, 2026-11-24):** [benchmark-procedure.md](benchmark-procedure.md) is the one normative procedure for published results: c8i.2xlarge spot timing, one run per encode, cloud libvmaf scoring, the 300-1200 kbps ladder, the common-set headline. **The "Results charts" rules below describe the legacy (pre-BP-3) charts only**; where they differ, BP-3.10 governs any new or republished result.
- **Results charts (the OLD method, pre-BP-3; the current one is [benchmark-procedure.md](benchmark-procedure.md)): what a published BD number was (results audit 2026-11-23, findings 2,
  7, 9, 11; `eval/nceval/chart.py`, `bdrate.py`, `jreal.regime_terms`, `buffer_use.py`):**
  - **Rungs.** Every encoder coded the real-use ladder 150 / 300 / 600 / 1200 kbps (since
    2026-11-24 `nceval.chart` codes BP-3.10's ladder, `nceval.rate_ladder`) and the
    upper rungs 2400 / 4000 kbps (720p30 kbps, scaled per clip by (pixel rate / 720p30)^0.75,
    a rung over half the source bitrate not coded), plus 40 / 75 kbps on the clips where
    some curve does not overlap the zero line's. `chart.chart_jobs` is the one job list:
    quality (`chart measure`) and timing (`nceval.chart_timing.every_job`) both take it.
  - **BD-J** is the class-balanced mean of the per-clip J quality: the plain mean of the
    BD-rates on PSNR-YUV (6:1:1), VMAF v1 and MS-SSIM (equal thirds) over the clip's whole
    curve overlap. The charts no longer add the lower-rate half a second time (the
    screens' J_real still does: it is a tuning objective, not a published number).
  - **Rate regimes** (`chart.RATE_REGIMES`): *low* = rungs with targets up to 600 kbps
    (150 / 300 / 600, and 40 / 75 where coded) and *upper* = 600 kbps to 4 Mbps (600 /
    1200 / 2400 / 4000), in 720p30 kbps scaled per clip as above. A regime's BD uses the
    same two whole curves as the full BD and integrates only over the quality range that
    the encoder's own rungs in the band span (`jreal.regime_terms`, `bdrate.bd_rate
    quality_range`; reliable when the overlap covers at least half that range): the bits
    saved at the qualities the encoder reaches in that band; the zero line scores exactly
    0. A regime needs three of the encoder's rungs in it, so the upper regime has only the
    clips whose cap allows 2400 kbps (43 of the 138 fresh held-out clips). Every regime
    column carries its clip count; a headline number names its regime and clip set.
    Rejected, measured on the 11 VAL clips (cached 0.6.0 points, AV1 medium vs x264
    medium): integrating where the zero line's achieved rate is in the band, or cutting
    both curves to the band's rungs, left AV1's low regime with BD on 3 and 5 of 11 clips
    (x264 undershoots up to 2.5x on static clips, and AV1's low rungs reach x264's higher
    ones), dropping exactly the clips where an encoder is far ahead; cutting only the
    encoder's curve scored the zero line +0.26 % against itself.
  - **Luma:** BD-PSNR-Y is reported beside BD-PSNR-YUV on every chart table, CSV and the
    explorer (never part of J), so chroma's share of the composite is visible.
  - **Rate checks, one rule for every encoder:** per point set, the points whose 1 s
    leaky bucket drained at the target peaks above 1.0 buffer, and the points more than
    10 % over their target, every bit counted (no key-loan deduction, no buffer/window
    allowance; `chart.RateCounts`). The screens' `realuse.rate_valid` (ours vs ours,
    both arms judged alike) is unchanged.
  - **Buffer facts** (`buffer_use` `intervals`, `buffer_note.facts_table`): per encoder,
    the share of points over 1 and 1.15 buffers (own rate and target), the 95th-percentile
    peak, the first key frame in buffers (median, 90th percentile) and the worst 1 s
    window over the target, each with a 95 % bootstrap interval over clips.
- **Exactly what a chart point is (validated 2026-11-23,
  `docs/results/metric-validation-2026-11-23.md`):**
  - **VMAF:** model `vmaf_v1.0.16_3d0h` (Netflix/vmaf v3.2.1's model file), on every frame, at the clip's own 8-bit
    size, with no rescale, mean over frames. VMAFx CUDA scores it on the PC and libvmaf 3.2.1 on rented boxes; a
    stored point does not say which.
  - **PSNR:** per plane per frame, capped at 60 dB, frame-averaged, then 6:1:1. Our PC points take it from the
    encoder's `--sse-log` on its reconstruction. Box points and every reference encoder compute it in numpy from
    the first standard decoder's output; our box streams must decode to the reconstruction's digests.
  - **Agreement on 143 stored points** (VC-1K, main and fresh-independent charts, 240p-720p, 12 families):
    - VMAFx vs libvmaf: 0 difference per frame at 6 decimals, and BD-VMAF identical on 9 pairs.
    - MS-SSIM: within 2.1e-5 per frame.
    - Encoder `--sse-log` PSNR vs libvmaf's `psnr` feature: within 5e-7 dB per plane per frame (65 reproduced
      streams).
    - The stored chart values are reproduced exactly.
  - Re-check each release with `python3 -m nceval.metricval` (sample, then score on both backends, then compare).
- **Reference decode of encoded clips is pinned to ffmpeg 8.0.1** (`clipframes.CLIP_DECODER_VERSION`,
  `clip_decoder`): the PC's conda ffmpeg 7.1.1 and the boxes' 8.0.1 decode 3 of 38 sampled clips (VC-1K phone
  clips) to different frames, moving a point's VMAF by up to 30.7 and a pair's BD-VMAF by up to 3.6 points; the
  stored VC-1K points match 8.0.1. The harness takes the first ffmpeg of that release (`/usr/bin/ffmpeg`, then
  `$PATH`) and stops when there is none. It runs it without the Python installation's library directories on
  `LD_LIBRARY_PATH` (`decoder_environment`): importing cv2 puts conda's `lib/` first, and the system ffmpeg
  then fails to load, which is how the PC fell back to conda's 7.1.1. The point cache does not key on the
  decoder, so a release change of the pin needs a re-score. Raw clips (the main chart) are unaffected.
- **CPU:** single-core instruction change (%), geometric mean over
  `tune.COST_CLIPS`, weighted equally, Jetson and host, when both are measured (owner, 2026-11-21); at
  matched rate when comparing encoders.
- **Bitrate targets are ceilings.** Rate control may undershoot when bits
  stop buying quality; only overshoot (excluding our by-design key loan, in screens
  between our own builds; published charts deduct nothing, see "Results charts") and
  buffer overruns are rate errors. Because BD rewards a rate collapse onto a
  similar curve, a feature that saves rate by underspending also needs an
  absolute check: per-third VMAF/PSNR at each CBR target on a long single-key
  clip (e.g. `long_static_chirla_s024c2`) must stay within about 1 VMAF point
  of the feature off.

### Adoption rule: J_real

The default objective (`eval/nceval/jreal.py` terms and aggregation,
`eval/nceval/realuse.py` runner and board; change code and this section
together).

- **Mode:** both sides in CBR on the benchmark's ladder (BP-3.10) 300/500/800/1200 kbps
  at 720p30, scaled ×(pixels/921600)^0.75 ×(fps/30)^0.5 and capped at half the source
  bitrate (`nceval.rate_ladder`; 150/300/600/1200 by pixel rate^0.75 until 2026-11-24); 1 s buffer,
  intra period 300, 150 frames. Anchors use their own real-time RC:
  openh264 (`--bitrate K`, realtime, medium, CAVLC, no frame skip); SVT-AV1
  M12 (`--rtc 1 --preset 12 --rc 2 --tbr K --buf-sz 1000 --buf-initial-sz 600
  --buf-optimal-sz 600`); x264 veryfast / x265 superfast (`--tune zerolatency
  --bframes 0 --rc-lookahead 0 --no-scenecut`, VBV = K, one thread).
- **Rate-invalid point** (`realuse.rate_valid`): peak buffer > 1.5× capacity,
  or average rate (key loan excluded) over target by more than 10 % +
  buffer/window. In A/B of our own builds the rungs are paired: a rung where
  either arm is invalid is dropped from both and counted as a compliance win
  or loss. Against external anchors invalid points stay on the curve.
- **Point terms:** worst-1 % (the lowest 1 % of 4-frame window means of
  PSNR-Y and VMAF v1, windows counted from each key: the designed coarse
  frames of an L1T2/L1T3 layer period or a 2-4 frame cadence are not visible
  bad frames at 30 fps, a run of them is; coordinator, 2026-11-10. The old
  per-frame form is reported alongside as `w1%Y1`, not guarded. Calibrated
  (`tools/dev/worst_calibrate.py`, natural VAL anchors): windows raise each encoder's worst-1 % by
  +0.23 dB (openh264), +0.27 (x264 veryfast), +0.59 (x265 superfast), +0.62
  (SVT M12 rtc), the cadenced encoders most, and keep the sign of every
  anchor-pair worst-1 % BD but one within ±3 %); flicker (mean |Δ| of the mean PSNR-Y
  of consecutive 8-frame windows counted from each key, so the designed 2-8 frame
  cadence sawtooth averages out: coordinator, 2026-11-10; the old frame-to-frame
  |ΔPSNR-Y| is reported alongside as `dFlk1`, not guarded);
  periodic-key pulse (key PSNR-Y minus the median of the 8 P frames before
  it, from a 2 s key-period pass on one clip per class); first-key pulse
  (report only).
- **Clip terms** vs the anchor (PCHIP BD on achieved rate, ≥ 3 points):
  `bd_m` (full overlap) and `low_m` (lower-rate half) for m in PSNR-YUV, VMAF
  v1, MS-SSIM; BD on the worst-1 % curves; Δflicker and Δpulse averaged over
  the rate overlap. Q_full = mean BD-rate over PSNR-YUV, VMAF v1 and MS-SSIM
  (the three `bd_m`); Q_low likewise.
- **Aggregation:** the class-balanced mean (CB: mean over content classes of
  the per-class mean) is the headline; median and per-class are reported.
- **Objective:** J_real = (CB(Q_full) + CB(Q_low)) / 2 + k · dCPU, with
  k the slope of the codec's speed/quality front at the changed rung (owner,
  2026-11-22: a preset change is accepted if and only if it improves the front;
  the fixed k 0.1 at medium and 0.6 on the fast rungs accepted the key RD search at
  +2-4 % CPU for about -0.35 % J, and the 2026-11-22 front got worse, J gap +1.0,
  speed 0.93x). `nceval.front_k` takes it from the newest history frame: the chord
  between the rung's neighbours on its codec's front (at an end, the end chord),
  -dJ / ((1 + J_rung / 100) · 100 · dln CPU) with the chart's BD-J against x264 and
  c8a fps, so moving along the front scores 0. The table is checked in
  (`eval/configs/front_k.json`; `python3 -m nceval.front_k show`), regenerated by
  a benchmark report after a preset change (`nceval.front_k generate --report`),
  and its source and date are printed in every screen report. It may only come from
  a frame whose fps time the chart's CBR encodes (history `timing_rate_mode: cbr`,
  not chained by paired timing to a fixed-QP frame): `generate` refuses any other
  frame and every screen refuses a table not marked `cbr` (the fixed-QP table of
  2026-11-23 is marked `fixed-qp`; time the first CBR frame unpaired). `nceval.quick`,
  `nceval.train` and `nceval.screen --preset RUNG` use it by default; `--k` overrides
  it with a loud warning (`nceval.screen` with a CPU charge needs one of them). Engine
  changes reach every rung: judge them at each rung's slope. Negative is better.
- **Guards** (class-balanced; reject whatever J_real says): any class's Q_full
  or Q_low > +3 %; worst-1 % BD > +2 %; Δflicker > +0.05 dB beyond the clip's headroom (how far the anchor's window
  flicker lies below SVT-AV1 M12 rtc's on that clip, calibrated in
  `nceval.flicker_reference` with `tools/dev/flicker_calibrate.py`: a candidate at or
  below the real-time reference is acceptable; uncalibrated clips get none; coordinator,
  2026-11-10); Δperiodic pulse > +0.25 dB balanced or > +0.50 dB on one clip, where
  the pulse counted is key-attributed (`jreal.key_attributed_pulse`, owner rule, in the
  tool since 2026-11-21): per clip min(Δ|pulse|, max(0, −Δkey)), the rate-matched
  change of |key − P frames before it| only as far as the key itself got worse, so
  better P frames under an unchanged key do not trip it; the raw Δ|pulse| and the
  keys' and P frames' own changes are reported beside it (`levels` prints them on the
  L3 line; `python3 -m nceval.pulse_rescore RESULT.json` re-scores a stored result
  from the point caches); more buffer-non-compliant points than the anchor; more
  compliance losses than wins.

### Key shares

The one place for the key-share rule (owner, 2026-11-22: "key frame distance must be
PROPERLY DEALT WITH, in our cost estimations, in our screening, in our decisions of
how much quality/cpu to put into the key ... at a minimum we must consider at least
150 frames and 300 frames"). Code: `eval/nceval/key_shares.py`.

- **Shares:** `KEY_SHARES` = 1 key in 150 frames and 1 key in 300 (configurable with
  `--key-shares`, never without these two). A share is periodic keys in frames, not
  seconds (the same share at 25 and 30 fps): a window from frame 0 with a key every
  N frames and at least two periodic keys after the first, 600 f at 1/150 and 900 f
  at 1/300, on the clips that have the window. A 150 f or 300 f run with one key is
  not a share: the first key follows other rate-control rules (`rate.key_level_finer`
  acts only on periodic keys and was inert there). The first key stays in the window,
  not scored apart.
- **Ranking on long windows:** `python3 -m nceval.quick --fast-loop --long-window` measures
  both shares on the fixed long set ("Three-stage checks": Long windows). Never use a private
  window scorer.
- **Where:** the long-window L3 (`nceval.screen --final-frames`, `nceval.levels
  final-check`, `nceval.train`'s final check) and `nceval.quick`'s probe measure every
  share. L1, L2 and the 150 f L3 stay one-key rankers; their CPU charge is the 1/150
  share's.
- **CPU at the same share, in the same rate mode** (superseded 2026-11-23 for every
  decision by "One measurement per decision": each share is charged the CPU of its own
  encodes): `tools/dev/aws_cpu_ab.py
  --key-shares` (CBR 600 by default, as the screens' quality; three 900-frame clips of
  clips/long.json) measures each pair at each share and prints `--dcpu 150=X,300=Y`,
  which `nceval.quick`, `nceval.train add` and `nceval.screen` take (one plain number
  still works for every share and is warned about).
- **Judging:** each share's per-clip J + k dCPU at the rung's front slope k and that
  share's CPU; the change may not lose at either share (a share decided WORSE makes the
  level WORSE); the verdict is on the shares' equal-weight mean, with their intervals
  combined as independent. Reports print each share's line and the mean. The train's
  final check now charges CPU too (it was quality-only). Once a share settles the
  level WORSE (its own interval, or the periodic-key pulse measured with the 1/150
  share) the later shares are not coded (`levels.settled_worse`, 2026-11-24: 5 of the
  106 stored train final checks; the decision cannot change). The result lists them in
  `shares_skipped`, and `levels.rejudge` calls such a level AMBIGUOUS when a new CPU
  charge no longer makes it WORSE.
- **Tune finalists:** a long-window finalist L3 is judged at every share, its x86 CPU
  per share from callgrind with the key amortised over the share's period
  (`tune_pool.share_dcpu`), the rented cores' Arm change (one share) beside it.
- **Not yet on the basis:** the tuner's callgrind CPU (`tune.instruction_cost`) prices a
  periodic key by the first frame, at fixed QP; the history chart's main view stays 150 f
  with one key (no periodic key), its stored frames timed at fixed QP while their
  quality is CBR (being re-timed with nceval.chart_timing, 2026-11-23; front_k
  refuses them).

### One measurement per decision

Owner rule (2026-11-23, absolute): NEVER combine measurements of completely different
things. A decision that weighs quality against CPU (J + k dCPU, a tune trial's CPU
axis, a front's speed axis) measures both on the same encodes: the same rate mode and
per-clip rates, buffer, clips and start frames, frames, key period and layers. CPU may
be timed on a declared subset of those commands, never on other commands.

- **The one definition:** `eval/nceval/decision_cpu.py`. A decision's CPU jobs are its
  own quality jobs (`Runner.points`, the lists the quality path measures:
  `levels.quality_jobs`, `quick.quality_jobs`, `tune_spsa.sample_jobs`), each the
  candidate's own command (`Bench.command`) with the binary, input and stream as
  placeholders. The declared subset: per protocol group (frames and key period, or
  one key; layers) and content class, the longest clip, at the first rate the
  decision codes for it. Both sides' arguments and the jobs make a digest.
- **Measure:** the decision writes its plan (`nceval.screen --cpu-plan P`,
  `nceval.quick --cpu-plan P`), `tools/dev/aws_cpu_ab.py --decision-plan P --json S`
  times it (graniterapids c8i.2xlarge and graviton4 c8g.2xlarge, the benchmark's timing
  machines; both sides on one core, interleaved), and the
  decision takes `--cpu-summary S`: it recomputes its own plan and refuses a summary of
  other encodes (digest), runs on the plan's draw, and charges each level and key
  share the dCPU of its own group (x86 and Arm at equal weight; zen5, when also
  measured, is reported, not charged). A box gets
  the verified charge (`--cpu-charge`) and checks the digest again. `--dcpu` numbers
  are gone; an aws_cpu_ab run of its own clips (`--rungs`, `--plan`, `--key-shares`)
  is for ad hoc CPU questions and is refused by every decision.
- **Where it runs:** `nceval.train run` measures every arm before its screens;
  `tune finalists` and `tune agree` measure each candidate's L3 encodes
  (`tune_pool.measure_l3_cpu`); `tune sprt --box-cpu` times the SPRT rounds' own samples
  and restates each sample at its share's CPU; `tools/dev/rejudge_cpu.py RESULT.json
  --preset RUNG` re-times a recorded screen's own encodes and re-judges its recorded
  quality rows (`levels.rejudge`).
- **The lever ledger:** `levers.resolved` joins CPU to a J row only from a row of the
  same change measured on the same encodes (rate mode, draw, level, frames); otherwise
  the row's CPU stays missing. CPU-only rows name their encodes (`levers cost --draw`)
  or lend nothing. On the 2026-11-23 ledger this took the joined rows from 1303 to 18.
- **Steering (the tuner):** callgrind may steer a search only on the same commands:
  `nceval.steering_cpu` counts a declared subset of a trial's own stage-1 single points
  (sensitivity: its values' own points; `tune spsa`: each draw's own samples at each key
  share), whole, with each setting's arguments, as a ratio to the preset's on the same
  jobs. The fixed-QP 13-frame count on `tune.COST_CLIPS` no longer prices any trial; a
  study or sensitivity directory counted that way is not resumed (start a new one;
  `--second-key-share` now takes SECONDS, `--cpu-intra-period` is gone).
- **Tests:** `eval/tests/test_decision_cpu.py` fails when the CPU plan differs from the
  encodes a level measures (single-point, ladder, every key share), when a job's
  command differs from the quality command, or when aws_cpu_ab's box commands differ
  from the plan's.

### Preset roles

Presets are one codec-independent ladder (README "Presets"): `medium` is each
codec's built-in Default, `fast`, `faster` and `veryfast` are files in
`presets/<codec>/`, SVC adds `--scalability` (`presets/<codec>/{l2,l3}-*.toml`)
and `slow` and `slower` are the quality rungs. Eval families are
`nanocodec-<codec>@<stem>`. A codec's rungs are points on its own speed / quality
front, roughly equally spaced in log(speed) (owner, 2026-11-21): a point joins the
ladder when it is on the front and improves the spacing, not by beating one named
preset at an exchange rate (docs/handoff/presets.md "The ladder").

**What the results views plot** is one list, `eval/nceval/plotted.py`: our
families are every shipped single-layer preset of every codec (read from
`crates/nc-encoder/presets`; layered `l2-*`/`l3-*` belong to the SVC chart),
and the reference encoders are its explicit `REFERENCES`. Chart labels,
head-to-head pairs (each family's codec bar, the references naming it as a
rival, its next slower rung) and scoreboard rows follow from it. Charts,
the lens (`nceval.ctc`), `nceval.fixedqp gap`, the held-out charts and the
release take their default families from it; `--families` is only a subset
(`chart_refresh.py COMMIT --families all` refreshes every shipped preset and
adds a new one to the chart's build record). A new preset file therefore
needs no other edit to be plotted; `eval/tests/test_plotted.py` guards the list itself.

- **Default** (`medium`) is the quality point: k its front slope, guards unchanged, no CPU cap.
- **Fast** (`fast`) is the speed point: HEVC/AV1 Fast ≤ SVT M12 `--rtc` CPU on the
  Jetson; every class's J_real quality ≤ 0 vs SVT M12 (H.264: openh264), and
  per-class worst-1 % BD no more than +5 points over today's shipped Fast
  (`work/presets2/fast_worst.json`).
- **Slower** is the quality-first point (`--preset slower`, named `slow` until
  2026-11-21): about 1.5-2.5× Default's Jetson CPU, judged on J at its front slope inside that
  budget, adopted on L3 against the codec's Default (docs/handoff/presets.md "Slow
  presets").
- **Separation:** Default ≥ 1.5× Fast single-core instructions.
- **Per-codec bars:** H.264 ≤ 1.2× openh264 CPU per class; AV2 ≤ our AV1 on
  BD; VP9 ≈ our HEVC; VVC J_real ≤ 0 vs our HEVC Default at ≤ ~1.3× its CPU.
- A preset that pins parameters away from Default lists them explicitly, so
  it stays byte-identical when Default moves.
- **Lever ledger:** every screen, fixed-QP ab/cost, tune trial, sensitivity point and
  final check appends its J, per-metric BD and CPU to the ledger automatically
  (the machine spool `$NC_DATA_ROOT/results/levers.jsonl` is the ledger of record; the repo copy `eval/results/levers.jsonl` is synced by hand with `nceval.levers sync` and lagged from 11-21 to 11-28; `nceval.levers`); derive a rung at
  another CPU charge by replay (`python3 -m nceval.levers replay --codec X --k 0.03`,
  `levers table` for the ranked ΔJ/ΔCPU gradients), not by re-running.
- **Idea records (owner, 2026-11-18):** the ledger also answers "have we tried X, and
  what happened?" (`nceval.levers_ideas`). Every new idea starts with
  `python3 -m nceval.levers ideas search WORDS` (try two or three phrasings); every brief's
  final step records each idea it tried, landed or not, with `ideas add --name ... --what ...
  --outcome adopted|rejected|held|partial|unclear --reason "<key numbers>" --codec ...
  --branch ... --doc path#section [--link TEXT | --row ID]`. Re-adding the same name
  revises it (e.g. held → adopted). Records go to the spool; `levers sync` brings them in.

### Which checks are worth running

Each check catches one kind of mistake. Pick by what the change could break,
land a clear win promptly (revert at once if a later check fails), and report
what you ran, what you skipped and why, both quality metrics, CPU and the
largest per-class losses.

| Check | Catches | Run it when | Skip it when |
|---|---|---|---|
| Identity (byte-identical streams) + instruction counts | accidental behaviour change; off-path cost | refactors, speedups, levers landing off | the change is meant to alter output |
| `offpath_ab.sh` | CPU cost of code that should be free at defaults | new levers off by default; shared hot paths touched | docs, eval, or only a non-default path changed |
| Staged TRAIN screen (`nceval.screen`) | quality/CPU trade of a behaviour change | any change to default output | the change is exact |
| VAL screen (`--clips val`) | overfitting to TRAIN | a tuned or searched parameter; a borderline TRAIN win | a large, mechanism-obvious win or loss; a bug fix whose effect is clear |
| Long-GOP run (`--single-keyframe`, `long-gop` sanity set) | drift and errors that accumulate over long P chains | inter prediction, loop filters, rate control, reference handling | intra-only, entropy-only or exact changes |
| Long trials (≥ 150 frames) | Horizon-dependent parameters | QP cadence and other RC parameters that pay back over many frames (30 frames understated one AV1 cadence change ~10×) | per-block heuristics, which rank the same at 60 frames |
| Targeted set | effect of a mechanism that engages only on some content | targeted features: judge TRAIN-neutral plus a clear win on named clips | broad changes |
| `nceval sanity` | absolute bugs relative screens hide (codec ordering, outliers vs SVT/openh264 > +15 %, tool activity vs the reference, PSNR decay over P chains, harness self-checks) | before milestone reports; after a change that could silently disable a tool | small, well-understood changes |
| `syntax_stress.py` | bugs on rare syntax paths that our encoder and decoder agree on | changes to syntax, prediction, transforms, loop filters or the decoder | rate control, analysis-only or eval changes |
| `adv12` board | robustness on held-out pristine content | milestone reports | individual changes (never tune on it) |
| `heldout_2026-11-23` and `heldout_2026-11-23b` (sealed) | everything, on source collections nothing else has used | release and published-chart measurement only | anything else: tuning, screens, sweeps, studies, ranking ideas |

### Sealed held-out sets

A release-only set (`nceval.sealing.RELEASE_ONLY_SETS`; today `heldout_2026-11-23` and its
re-sealed successor `heldout_2026-11-23b`, the BP-3 "ours" set;
card `docs/analysis/heldout-2026-11-23.md`) is fresh by source collection, not just
by file, and stays fresh only if nobody looks at it between releases (results audit
2026-11-23, finding 8: the earlier held-out set was re-measured at seven or more
builds and one sweep tuned `rate.key_cap_buffer` on it).

- Only a release or a published chart measures it. Its command line sets
  `NC_RELEASE_MEASURE=1` by hand, e.g.
  `NC_RELEASE_MEASURE=1 python3 tools/bench/plan.py --clips eval/clipset/heldout_2026-11-23b.manifest.json --sealed ...`.
  No tool, script or brief sets it for anything else.
- Without it, `nceval.clips.load_clipset` refuses the set (`SealedSetError`), whatever
  the file is called; its families never enter the screening pool or the learned-search
  data; `tools/ci/check_sealed_sets.py` (in `check.sh`) refuses code that names the set,
  sets the switch, or loads a set `exclusion_only` outside the files it lists.
- Its numbers are released, not studied: no per-clip digging into its results to choose
  what to work on. Each release records that it measured the set; the card counts the
  measurements.
- The next sealed set is drawn the same way (`eval/clipset/select_heldout.py`), from
  collections the `used` scan shows untouched.
- Its source files outside the sealed windows are dev material (owner, 2026-12-05; sealed log
  34): `nceval.benchwindows` refuses a dev window within 1 s of a sealed one ("Representative dev
  sets").

### Sanity report

`nceval sanity` (`eval/configs/sanity.json`) checks absolute expectations
that relative screens miss. A flag is a bug to root-cause, not a "disclosed"
loss. Use a private `NC_WORK`/`NC_RESULTS_DB` so other sweeps cannot replace
your streams.

### Syntax-coverage stress test

`--param debug.random_decisions=<seed>` makes encoder and backends take
seeded random legal decisions across the feature matrix
(`eval/nceval/stress_matrix.py`), reaching paths our shared encoder/decoder
code would agree on wrongly. `tools/ci/syntax_stress.py --quick` (under a
minute) or `--seeds 1-500`; a mismatch is a conformance bug.
