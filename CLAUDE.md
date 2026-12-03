# nanocodec — working rules

> **ABOVE EVERYTHING (owner, 2026-11-29): the end goal and common sense.** The goal is the
> shipped encoder's measured speed-quality front (and correct, fast decoders) getting better.
> Keep asking whether the whole effort is actually moving that, end to end, measured the way
> the benchmark measures it; never lose the wood for the trees by perfecting a step, a tool or
> a rule while the result is failing. Rules here are aids, not substitutes for judgement: when
> one does not fit the situation, do the sensible thing and say why. Do not add a new rule
> for every incident; fix the cause and keep looking at the big picture.

> **OVERRIDING RULE (owner, 2026-11-28): use common sense; time and money are the
> cost.** Every rule below is a default, not a law. Before launching any job, and while
> it runs, check that it is an efficient use of time and money: state its size (encodes,
> boxes, wall time, $) and ask whether a smaller, faster or cheaper check answers the
> same question. If it does, do that instead. Never run a check because a rule names
> it when common sense says it is oversized, redundant or not needed. Where a rule
> below conflicts with this, this wins.
>
> **Plan before launch, not after (owner, 2026-11-28).** Efficiency is designed in up front,
> never chased afterwards. Every brief and every job launch states its plan first: what
> question it answers, the smallest check that answers it, and its expected encodes,
> boxes, wall time and $. Tools refuse a job with no expected wall time, and alert when a
> job runs past twice its expectation. Anything expected over 15 min or $2 gets a
> one-line justification of why a smaller check will not do.
>
> **Signed spend (owner, 2026-12-01, mandatory).** Nothing expected to cost more than $0.50
> launches without a signed attestation (`NC_ATTEST="cheaper: ...; likely: ...; minimal:
> ..."`, enforced by `nceval.launch.gate`, recorded in the launch ledger): why no free or
> cheaper check (the local screen, a clip subset, one rung, free windows) answers it; the
> free evidence that it is likely to pass; why this scope is the smallest that decides. No
> mega screens: one likely arm on a subset first, expand only likely passes.
>
> **Pace targets (owner, 2026-11-28).** An idea's first answer comes in about 2 minutes
> (direct build-box loop, small and parallel); a decision in about 15 minutes; a winner is
> landed within about 30 minutes of the idea. A step that cannot meet these is a tooling
> problem to fix, not a schedule to accept.

Start here: `docs/STATUS.md` (where things stand), `docs/PROCEDURES.md` (how to
build, measure, profile, and the multi-agent rules), `docs/handoff/` (per-area
notes). Keep them current: they are how work is handed over.

Extreme-speed, low-latency video encoder for a constrained subset of
H.264 / HEVC / AV1, with initial VP9 / AV2 support, plus matching subset decoders. Live camera content,
low bitrate, forward prediction only. Full design: `docs/ARCHITECTURE.md`.

## Code quality is a hard requirement

The project MUST be cleanly structured, with well-written, understandable code.
Speed is not an excuse for unreadable code. Speed lives in small, isolated
kernels; everything else must read clearly. When a fast hack conflicts with
clean structure, choose clean structure.

### Language and layout

Rust (stable, edition 2021+), as a Cargo workspace. All maintenance is done by
AI agents. Rust was chosen (2026-11-06) so that the compiler enforces safety
and module boundaries that conventions alone would not keep.

```
crates/
  nc-common/      buffers/planes, bit writer/reader, YUV I/O, errors, logging
  nc-dsp/         pixel kernels: scalar reference + x86 (AVX2) / aarch64 (NEON)
                  / wasm32 (SIMD128) versions, runtime dispatch. The ONLY crate
                  that may contain `unsafe` (besides nc-capi).
  nc-analysis/    pyramid, motion estimation, pre-analysis, AQ
  nc-encoder/     shared engine: mode decision, rate control, ref/GOP manager,
                  the `CodecBackend` trait
  nc-h264/ nc-hevc/ nc-av1/ nc-vp9/ nc-av2/   one backend each: syntax, entropy, transforms,
                  loop filters, and that codec's subset decoder
  nc-capi/        C ABI (staticlib/cdylib + generated header) for embedding
  nc-cli/         command-line encoder/decoder
  nc-checkasm/    SIMD-vs-reference tests and kernel benchmarks
tools/  eval/  docs/
```

### Rules

- **One-way dependencies, enforced by Cargo:** codec crates → nc-encoder /
  nc-analysis → nc-dsp → nc-common. nc-encoder never depends on a codec
  crate; it sees codecs only through the `CodecBackend` trait.
- **One encode path per codec (owner, 2026-11-15):** a codec encodes only
  through its `CodecBackend`, driven by `nc_encoder::Encoder`: no second,
  standalone, legacy or test-only encoder, in `src/`, `examples/` or tests
  (tests code their streams through the engine). `tools/ci/check_encode_paths.py`
  enforces it.
- **`unsafe` is confined to nc-dsp kernels** (and the C ABI in nc-capi). Every
  other crate has `#![forbid(unsafe_code)]`, with one documented exception
  (owner, 2026-12-02): the CLI's memory-mapped input reader
  (`nc-cli/src/input/mapped.rs`, one `Mmap::map` call; nc-cli is
  `#![deny(unsafe_code)]` for it). Each `unsafe` block carries a `// SAFETY:`
  comment.
- **No global mutable state.** All state lives in explicit context structs; the
  SIMD dispatch table belongs to each encoder/decoder instance.
- **Small modules and functions** with one job each. Every file starts with a
  `//!` doc comment saying what it does and where it fits.
  `tools/ci/check_file_size.py` caps a file at 1,500 non-test lines (its
  allowlist of older offenders only shrinks).
- **Comments explain why, not what.** Bitstream code cites the spec section
  (e.g. `H.264 §7.3.4`, `HEVC §7.3.8.5`, `AV1 §5.11.5`).
- **Every SIMD kernel has a scalar reference** and a bit-exactness
  (checkasm-style) test in nc-checkasm. SIMD modules contain kernels only,
  never control logic.
- **One kernel per pattern across codecs (owner, 2026-11-16):**
  - **Sharing is the default.** Similar kernels in different codecs (transforms,
    quant, intra predictors, MC filters, loop filters, metrics) share one
    implementation, parameterised by codec tables, rounding or shifts. Accept a
    small measured cost for this.
  - **A codec-specific copy states why in its module doc:** the arithmetic
    difference that stops sharing, and the shared family it belongs to.
  - **Family kernels follow one pattern:** the same data layout, SIMD technique
    and ISA tiers (AVX2, AVX-512, NEON, simd128). A better technique found for
    one codec is carried to the rest of its family.
  - **Record:** `docs/analysis/encode-kernel-sharing.md`.
- **Every speed heuristic / early termination** has a comment: what it skips,
  why that is safe, and its measured speed and BD-rate effect.
- **Shared first (owner, 2026-11-15):** a heuristic, cost model, search or
  early exit that is not bitstream syntax has one implementation, in the
  engine (nc-encoder / nc-analysis) or nc-dsp; the codec supplies only its
  syntax-dependent inputs through `CodecBackend`.
  - Prefer the shared mechanism even at equal or slightly worse measured
    results (about +0.3 % J, no guard tripped): it is more robust and harder
    to overfit. Count non-shared code as a cost.
  - A codec-local heuristic states its codec reason (the syntax or tool
    difference) in its doc comment.
  - A codec's value for a shared parameter is justified by a codec reason in
    its `DEFAULT_PARAMS` comment, or it is the shared default; a value every
    codec sets becomes the engine default.
  - See `docs/analysis/shared-vs-specific-audit-2026-11-15.md` for the
    candidates still to share.
- **Every change is considered for every codec and preset (owner, 2026-11-19):**
  when any change lands for one codec or preset (speed-up, quality lever,
  heuristic, preset value, bug fix), check whether the same pattern exists in
  the other codecs (H.264, HEVC, AV1, VP9, AV2, VVC) and in the other presets of
  each. "Considered" means a common-sense judgement, not a forced evaluation:
  where it plausibly helps, carry it over (shared code they all call, a copy
  only where the codecs' arithmetic differs; screened per preset) or queue it in
  the ideas ledger; where the answer is an obvious no, a one-line reason in the
  commit is enough.
- **No magic numbers:** named constants and enums.
- **Narrowest data type (owner, 2026-11-14; decoders amended 2026-11-15):** encoders code
  8-bit only; decoders also take high bit depth for conformance, with u16 samples only for
  streams deeper than 8 bits (the code is generic over `nc_common::Sample`, compiled once
  for u8 and once for u16; `docs/handoff/high-bit-depth.md`). Store and compute in the
  narrowest type the value range allows (u8 samples, i16 coefficients, residuals and
  transform intermediates, u16 small-block SADs), citing the spec clamp or the arithmetic
  bound. Widen only where a value can exceed it (products before their shift, large
  accumulators, a 10-bit bound that 16 bits no longer holds); see
  `docs/analysis/integer-width-audit-2026-11-14.md` for the places where 16 bits is not
  safe.
- **Hot loops:** avoid per-element bounds checks with slices/iterators or one
  up-front length check; verify with benchmarks. No `unsafe` outside nc-dsp to
  "go faster".
- **Borrowed code** (openh264, kvazaar, SVT-AV1, libaom, dav1d — BSD-style
  only) is reimplemented in idiomatic Rust, not transliterated wholesale. Keep
  the licence attribution in the module doc comment and in `THIRD_PARTY.md`.
  **Never copy GPL/LGPL code** (x264, x265, ffmpeg, libde265); ideas from
  papers are fine.
- Tooling: `cargo fmt` (checked-in rustfmt.toml), `cargo clippy --all-targets
  -- -D warnings`, `cargo test`, Miri where feasible for nc-common, and fuzz
  targets for the decoders. No dead code, no commented-out code.
- Toolchain: rustup in ~/.cargo (PC and Jetson). Targets: x86_64,
  aarch64 (Jetson), wasm32-unknown-unknown (+simd128).

## Key design decisions (see docs/ARCHITECTURE.md for detail)

- **SVT-AV1 real-time (M12 `--rtc`) is the primary guide and the bar.** Our AV1
  must match or beat it on BD-rate and CPU; its real-time pipeline is the
  reference architecture for the shared engine (docs/ARCHITECTURE.md §2).

- All three codecs are built together on one shared analysis/mode-decision
  engine; each codec plugs in through the `CodecBackend` trait.
- Single-threaded for now (one core should encode 1080p), but keep code
  thread-ready (no globals, per-row state).
- No slices: one slice/tile per frame. The loss model is "frame arrives whole
  or not at all". Frame-level resilience (temporal layers, intra refresh,
  LTR + feedback, keyframe on request) is required.
- Bitstreams are strictly standard-conformant: no custom syntax, ever (scope
  and testability). Our WASM decoder is the primary browser decode path and
  only needs to handle our own subset; WebCodecs is an optional extra.
- Codecs: H.264, HEVC and AV1, plus initial VP9 and AV2 on `feature/vp9-av2`.
  See `docs/handoff/vp9-av2.md` for their narrower supported subset. EVC was
  considered and rejected.

## Working in parallel (multiple agents)

- **Each agent works in its own git worktree** (e.g.
  `~/nanocodec-data/worktrees/<name>`), rebased on the branch. Never run
  `git checkout`, `restore`, `reset` or `stash` on another tree's files, and
  never edit or `git add` in the shared checkout's index.
- **Each agent builds into its own target directory** and points the
  harness at it (`NC_NANOCODEC_BIN`), so it never measures another agent's
  build.
- **To measure an existing commit, never compile:**
  `NC_NANOCODEC_BIN=$(tools/dev/binary_for.sh <commit>)` (the landed-commit
  cache, else built on the build box). Build your own target dir only for code
  you have changed, and then on the build box.
- **Load:** measure only through the shared streamed point engine
  (`nceval` tune/sweep/sanity, `tools/dev/fastbd.py`, `nceval.point`): it
  writes no video files and takes machine-wide CPU slots, so never sleep on
  `uptime`. One heavy job per agent; ≤ 8 workers and `cargo -j8` while other
  agents are busy, but on an idle machine (load under about 8) use the cores
  (up to `-j28`): waiting on a slow build beside 20 idle cores is the wrong
  trade (owner, 2026-11-15). No private point loops that write YUVs.
- **Timing runs only on a quiet machine;** otherwise report callgrind
  instruction counts. Code layout alone moves whole-encode time by up to
  ~2 % on Zen 5 (sd 1.5 %, docs/handoff/avx512.md): a smaller gap between
  builds whose executed code is unchanged is noise unless it holds over
  at least four shuffled links per side.
- **Review the generated assembly before benchmarking intrinsic changes.**
  Compare the baseline and candidate hot loops in the linked release binaries
  on each affected SIMD tier. Check for register spills and reloads, redundant
  loads, bounds checks, and unexpected calls or scratch copies. Iterate on
  the code and disassembly, then record the relevant differences alongside
  the benchmark results.
- **Heavy work runs on the remote build box (owner, 2026-11-16):** builds,
  tests, clippy, callgrind, conformance suites and fuzzing go through
  `~/nanocodec-data/bin/nc-remote run -- <command>` (one shared AWS box, your
  worktree synced, your own target dir kept there; docs/PROCEDURES.md
  "Remote build box"). Local work is landing, verify, wall-clock timing and
  the GPU (screens, VMAF). Clips may be copied to our AWS boxes whenever that
  is faster (owner, 2026-11-20); delete them there afterwards, and never
  publish clips or frames (VC-1K stays numbers-only).

## Testing

- **The PC runs agents, git, landing and orchestration only (owner, 2026-11-21).**
  Any job over about 2 core-minutes goes to AWS (measurements: `aws_measure.py`,
  cloud by default; everything else: `nc-remote run`, including verify,
  preset_identity and static_recovery); GPU scoring for published charts and the
  Jetson are the exceptions.
- **Which AWS machine (2026-11-24):** `docs/aws-cost-guide.md` (measured, per workload);
  the cheapest machine that works: never x86 where AWS Arm is cheaper and will do (owner);
  run `tools/dev/aws_choose.py WORKLOAD` before any launch: spot in eu-north-1, the
  smallest valid box, an estimate first and spend reported against it, no on-demand
  without a stated reason, no idle boxes. Every tool that rents spot is designed for reclaims (the guide's
  four rules: copy off as units finish, act on the notice, retry only what is missing, a
  reclaim test).
- **Parallel checks against one base (owner, 2026-11-21).** Changes go fast loop → sized
  screen → fresh confirmation (`nceval.quick`; docs/PROCEDURES.md "Three-stage checks"):
  checks run in parallel against one base; related changes are re-screened together as a
  bundle, unrelated ones are not; long checks go to rented boxes, several at once, so the
  one-heavy-job and ≤ 8-workers limits apply to the PC only; the AWS budget is $300.
- **Have we tried it? (owner, 2026-11-18).** Before starting an idea, run
  `python3 -m nceval.levers ideas search WORDS`; every brief's final step records
  each idea it tried, landed or not, with `python3 -m nceval.levers ideas add`
  (outcome, one-line reason with the key numbers, branch, doc section, ledger
  rows). The ledger is the one record: never a parallel markdown table
  (docs/PROCEDURES.md "Idea records").

- **THE INCLUSION GATE: IMPROVES THE PARETO FRONT (owner, 2026-11-28, overrides every
  other acceptance wording).** A stream- or speed-changing change is included only if it
  moves its rung's measured speed-quality front forward on the sized screen
  (`nceval.quick`, `nceval.adoption`): the 95 % upper bound of the per-clip dJ + k·dCPU
  (k the rung's front slope, `eval/configs/front_k.json`) below 0 and each chip's mean
  (c8i and c8g) below 0, with quality and CPU from the SAME pinned, timed encodes, exactly
  as the benchmark times them. Neutral or marginal is out: no allowance (except the
  owner's +0.3 for a change that makes key frames smaller), no "no ladder holes" exception (a
  failing rung is pinned off and goes on the remediation list). A missing quality or CPU
  figure means no verdict, never "0 % CPU". (2026-11-24..28: the CPU half silently scored
  0 % and three days of adoptions moved the front backwards:
  docs/analysis/front-regression-rca-2026-11-28.md.)
  **Where it is timed (owner, 2026-12-01: "the intent is not to overfit to our specific
  benchmark machines"; save cost):** a shared engine, codec-algorithm or preset change adopts
  on the free local screen (`nceval.quick --local`: the same draw, rule and allowances, one
  series, every encode timed on the PC's quiet cores and checked by callgrind counts; streams
  are identical across ISAs, so quality is machine-independent). The paid both-chip screen
  (c8i and c8g means) stays for SIMD kernels and ISA dispatch, for a change whose local time
  and instruction counts disagree (the local screen then says "paid screen required"), and
  for milestone and release confirmations (docs/PROCEDURES.md "Local screen").
- **Monotone ladder (owner, 2026-11-29).** A feature's on/off pattern across a codec's
  presets is monotone along the speed ladder: a CPU-costing feature runs from one rung to the
  slow end, a CPU-saving one from the fast end to one rung. Screen a change at the two end
  rungs of its range and at medium (each on its accepted state): all pass, on throughout; all
  fail, off; mixed, one switch point found by bisecting. A checkerboard has a real cost and
  suggests noise or overfitting: it stands only with a `Non-monotone:` reason citing the
  measured interaction (both chips, |score difference| > ~0.3) in the commit or beside the
  pin. `tools/ci/check_preset_monotone.py` enforces it at landing; the dev screen reports
  the nearest monotone assignment (docs/PROCEDURES.md "Three-stage checks").
- **Every ledger row has quality AND cost (owner, 2026-11-28).** Each attempted or
  adopted change in the ledger carries its quality figure and its CPU cost on both chips,
  or a written reason why a cost is not needed (e.g. "exact: streams identical"). A row
  with neither is an error, alerted by the watchdog.

- **Speed and common sense (owner, 2026-11-11).** Check the one thing that
  covers this change's risk, first, then stop:
  - **Exact speed-ups need no speed proof (owner, 2026-11-16).** Proof is not needed
    for a small, clean change that leaves streams identical and is plainly faster:
    less work, fewer copies or checks, a better kernel. Its only check is identity
    (`preset_identity` or the unit tests). Land it, and do not reject it on noisy
    timings. Many small gains add up. Measure only changes that alter streams, or
    whose speed is genuinely in doubt. Speed is in doubt (so take one release
    callgrind count) when a similar attempt measured slower before, or a kernel
    is restructured (new data layout, packing or lane width), not just trimmed.
  - **Never overfit (owner, 2026-11-11, top priority).** Adoption evidence
    comes only from the sized screen on the day's rotating draw of the graded pool
    (`nceval.quick`), and a bundle or a day's net progress is confirmed on a disjoint
    draw. No agent picks its clips; the fast loop (`--fast-loop`: half a fixed hard list, half
    the day's draw) only ranks ideas, and named clips are diagnosis only. TEST and adv12 stay
    sealed for milestones.
  - **Proportionate checks (owner, 2026-11-28, replaces "L3 + full final-check for every
    preset bundle"):** size the check to the risk, never run the whole pool on every
    rung by default. Land on the sized screen's IMPROVES at the rungs the monotone-ladder
    rule screens (its draw codes the long window on its long clips, so key and rate
    changes are covered) and a look at any clip it flags. Full-pool final checks are for
    milestones and releases only.
    (2026-11-28: ~850 long encodes per rung x 7 rungs for one AV1 key change wasted
    hours and money.)
  - **A codec `DEFAULT_PARAMS` or engine-default change reaches every preset
    that does not pin the value.** Run `tools/dev/preset_identity.py` over all
    presets and list each preset whose streams change in the commit message.
    Pin the old value in any preset that was not screened (2026-11-16: AV1 Fast
    and Faster silently inherited Default-only settings, +45–52 % key-frame
    work).
  - Anything that changes frame structure, references or rate control: run
    `crates/nc-cli/tests/static_recovery.rs` and a long single-key run
    *before* screening.
  - Guards are judgement calls, not tripwires: a guard missed by a few
    tenths while the score and most metrics improve gets a quick look at
    what it flags (e.g. the worst frames) and is adopted if nothing is
    visibly wrong; say why in the commit. The periodic-key pulse guard is
    relative (key against the P frames before it); a pulse that comes from
    better P frames, with the key at most a few tenths worse, is not a block
    (owner direction: frontier, not a no-loss bar). The tool computes this
    since 2026-11-21: per clip the pulse counts only as far as the key itself
    got worse, min(d|pulse|, max(0, -d key)), with the raw pulse, key and
    P-frame changes printed beside it.
  - Guards apply to the final bundle, not each step: a change that gains
    overall but misses a guard can be paired with another that wins the
    guard back (single-change screening otherwise stalls at local maxima).
  - The score is PSNR-YUV, VMAF v1 and MS-SSIM in equal thirds
    (`eval/nceval/jreal.py`). Before quoting what any tool measures, read
    the code that computes it.

- **Bounded disk usage (hard rule).** Never fill the disk.
  - **Retain only what is needed (owner, 2026-11-28, mandatory).** Every tool and agent
    cleans up its own workspace (worktree, target, staging, scratch) when done. The
    200 GiB floor is a hard stop, not a budget; caches get small caps sized to need.
    The janitor timer (`tools/dev/janitor.py`) sweeps finished work's scratch every 6 h
    and the watchdog alerts on growth over 20 GB a day (docs/PROCEDURES.md "Data retention").
  - The eval harness enforces a 100 GiB budget on `~/nanocodec-data/work` and
    stops a sweep if fewer than 200 GiB are free (`eval/nceval/diskguard.py`).
  - Keep only bitstreams; delete decoded and reconstructed YUVs as soon as they
    have been checked.
  - Keep one result version per curve.
  - Delete scratch files when done, with explicit literal paths only:
    `rm -- /abs/path/a /abs/path/b` or `rm -r -- /abs/literal/dir`. Never
    rm with globs, variables, command substitution, loops or
    `find -delete` (each needs owner approval); for long lists, have a
    script remove its computed list path by path.
  - Never write to `/mldata`, except long-term nanocodec datasets under
    `/mldata/nanocodec-datasets/` (owner, 2026-12-03; `nceval.datasets`).
  - **Keep vs delete is explicit (owner, 2026-11-21).** What is kept is listed in
    `tools/dev/retention.toml` and marked by a `NANOCODEC-KEEP.md` in its directory.
    Nothing under `~/nanocodec-data` is deleted unless `tools/dev/retention.py check`
    passes. It refuses anything kept, marked or UNKNOWN (undeclared). "Old", "big" and
    "agent finished" are never reasons. Exception: your own scratch
    (`~/nanocodec-data/scratch/<agent>/`) and target (`targets/<agent>/`). Never put
    durable outputs under scratch (docs/PROCEDURES.md "Data retention").
  - **Our files have our names (owner, 2026-11-21).** All nanocodec files live
    under `~/nanocodec-data`, the repo, or a name starting `nanocodec`. Nothing
    goes in `$HOME`, `/` or bare `/tmp` names. Temporary files use
    `nceval.tempdirs` (`$TMPDIR/nanocodec-<user>/`, swept). Outputs take an
    absolute path. `tools/ci/check_names.py` enforces this.

- **Dev conditions match the benchmark's (owner, 2026-11-24).** Screens, trains and CPU
  A/Bs run our encoder under the benchmark record's conditions, on its ladder, metrics and
  machines: one shared definition per dimension (`nceval.fairness.own_conditions`,
  `nceval.rate_ladder`, ...), checked by `eval/tests/test_dev_matches_benchmark.py`; the
  intended differences, each with its reason, are listed in docs/PROCEDURES.md "Three-stage
  checks".
- **Correctness and evaluation are separate tasks.**
  - **Conformance is checked right after landing (owner, 2026-11-13: land
    first, verify beside; occasional rewinds are accepted for speed):**
    `tools/dev/land.sh --verify` runs
    `tools/ci/landing_conformance.py` (also run on demand) for any change
    that can alter a stream (encoder, codec, DSP crates, presets). It codes
    short streams for every shipped preset of every codec (layers, holds,
    intra refresh, starved keys, the main coding tools) and requires each to
    decode bit-exactly (per-frame hashes, no decoded files) against the
    encoder's reconstruction in both standard decoders (H.264 JM + ffmpeg,
    HEVC HM + ffmpeg, VVC VVdeC + ffmpeg, AV1 aomdec + dav1d, VP9 vpxdec +
    ffmpeg, AV2 avmdec + dav2d) and our own. Any error or mismatch is fixed
    forward or reverted at once. Mirroring and publishing never wait for
    verify (owner, 2026-11-15); a verify failure in a page/eval test is fixed
    beside, only a real stream mismatch reverts. Verified streams are cached
    by bitstream hash. Docs/README-only changes skip the landing queue.
  - **Evaluation never decodes our streams:** screens, boards, sweeps,
    charts and tune score our encoder's reconstruction (`--display-recon`);
    `--gate sample|full` remain for explicit use only.
  - Published numbers come from verified heads (builds that passed the
    landing conformance check).

- Platforms: this PC (Ryzen 9 5950X, AVX2), the Jetson Orin Nano
  (`ssh $NC_JETSON`, Cortex-A78AE NEON) and the Mac mini M4 (`ssh mac-mini-2`:
  4 P + 6 E cores, work directory `~/nanocodec-bench`; the owner's machine: check
  `uptime` first, P-cores only, clean up after). The Jetson and the Mac are timing
  machines for speed checks (docs/PROCEDURES.md "Timing machines"). WASM is tested
  on the PC.
- Test clips: `/mldata/video`, `/mldata/tracking_original`. Many are already
  compressed, so **only encode a clip at ≤ 50% of its source bitrate**.
- Compare against openh264 (the baseline) using BD-rate on VMAF, XPSNR,
  MS-SSIM and PSNR, plus single-core encode speed.
