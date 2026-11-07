# Overnight continuation (Codex, 2026-11-06)

User requested autonomous continuous optimization overnight. Work branch:
`overnight`, worktree `/home/mark/nanocodec-data/worktrees/overnight`.
Validated commits are landed on the clean main mirror using CAS update-ref
and read-tree; experiments remain in isolated worktrees. Logs and scripts:
`/home/mark/nanocodec-data/work/overnight/`.

## Current state at 2026-11-07 06:13 UTC

This section is authoritative; later checkpoints/job lists are historical.
User requests continuous autonomous optimization without questions/stopping.
Primary worktree is overnight; shared phase0-harness is mirrored only by clean
CAS fast-forward. No subagents. One heavy job total, at most8 workers; wait
before new heavy work when load>24. TEST remains sealed. Quality defaults
unchanged; experimental candidate files are not built-in/default promotion.

### Accepted source and evidence

- **77ed9b7 exact speed batch landed:** planner statistics reuse, safe split
  cost bounds, AV1 DC-only inverse, omitted unused RD stats. Same-path legal-QP
  host P instructions AV1−5.80%, HEVC−2.31%, H264 unchanged beyond earlier
  accepted speed changes. Full host/ARM/WASM lint/tests/checkasm, extended
  byte parity, full decoder CI and native/WASM CLI gates pass.
- Cumulative quiet Jetson timings at77ed9b7 versus starting2e1d875:
  CPU geomean H264−1.934%, HEVC−1.889%, AV1−6.491% across bodycam/crowd;
  five alternating runs/core3/fixed1.728GHz/300frames, legal actual bitrates,
  all streams exact before/after and decoder/recon gated. Extra NEWMV bound
  rejected because native AV1+0.333% slower. Evidence native-final-summary.json,
  native-free-final.json, combined-plain-checks.json, selected-speed-commit.json.
- **0b7dee7 optional AV1 tools landed:** keyframe CfL off by default, and
  key-step/rounding knobs with exact old defaults.17 enabled cases match bytes
  on x86/ARM/WASM, standard recon checks pass, aom-inspect proves CfL used.
  Source/Rust/binary mapping accepted-cfl-commit.json/cfl-all-isa-summary.json.
  Host GOP300 overhead0.125% disabled,2.136% full CfL enabled; GOP60+9.79%.
  Native timing percentages above predate this optional feature code.
- Python harness fixes/noise guards landed;34 tests pass. Actual-rate caps,
  feasibility-before-Pareto, every speed output gated outside timing, legal
  speed QPs, clean-reference TRAIN noise constraints and official sublinear
  fixed-rate scaling. H264 v2 completed100 trials; all3 selections improve
  natural VAL but fail original noise guard. No promotion; old v1 retired.
- Saved-stream actual AV1 P headers112bits vsSVT120–152: the larger inspection
  residual is not demonstrated removable header syntax. Investigate entropy/
  symbol accounting instead. See analysis/av1-vs-svt.md and header artifacts.

### The only active heavy job

**Host session44601, PID750005**, run-av1-study.py, logav1-study.log.
Study **av1-noise-20261107-v1** targets100 completed trials,8 workers,17 documented engineering priors (13 initial,2 explicit boundary cases,
2 TRAIN-local mode/rate followups). Anchor COMPLETE:21 curves/84 scored points, all legal
actual rates and finite metrics. Trial status at06:13:42 COMPLETE,12 FAIL,8 RUNNING; default is sole eligible so far.
Natural15 TRAIN clips enter both BD objectives;6 TRAIN noise clips use clean
references and best/fixed-rate no-loss guards, never BD. Clean parents audited
as TRAIN, with matching geometry/fps/length/source bitrate. No VAL/TEST used.

Frozen binary **targets/overnight-av1-noise-v1/release/nanocodec**, SHA
**a808217df6f35d826c87f5cebf945510113b85b76d430c31856f75ffaa95609f**.
Never rebuild/overwrite it, nor original overnight-search binary e9ddcc56….
**Do not edit primary evaluation/measurement modules during this study.**
Protocol hash297159fc…; plan SHA4eb0889d…; complete identities and clip names
in av1-study-run-identity.json and av1-train-study-plan.json. SQLite/anchor
under tuning/. Anchor-rate and clean-parent audits saved under work/overnight/.
All previous native/speed/CfL validation/cost jobs ended. A lightweight
continuation controller is now armed (see below); do not launch overlapping
backfill, selection, VAL, builds or benchmarks when it advances.

### Selection and next actions

1. Monitor current study; if completed count<100 after failures, inspect terminal
   evidence and resume same frozen protocol to fill remaining completed trials.
   Do not restart live jobs solely due observation timeout.
2. Run prepared select-av1.py only after100 complete/no live/waiting trials.
   It verifies full legal curves/noise/class guards, applies frozen policy to
   ALL feasible trials, and writes experimental balanced/quality/fast TOMLs.
   Selection uses key/P costs amortised at GOP300 (caps1.005/1.05 for balanced/
   quality), also reports GOP60. No selection from VAL evidence.
3. Full supported VAL scope is predeclared in av1-val-protocol.json and
   av1-supported-val.json:12 clips (10 natural,2 noise). The master VAL clip
   crowd_mot20_06 is1884 wide; current AV1 requires dimensions divisible by8.
   This intrinsic exclusion is explicit and prior to results; report it and
   the single remaining crowd sample. Require complete/reliable both-metric
   BD, all classes≤3%, global BD≤0 and all clean-noise deltas≥0. Never TEST.
4. After selection/VAL, validate isolated exact ARM optimization first, then
   staged RD-model and CfL search work, followed by CDEF quality work. No other heavy build/benchmark while study runs.

### Isolated prototypes (NOT validated or merged)

- **overnight-neon-dot**, privatec90ab4c, base0b7dee7. Runtime-gated AV1 NEON
  signed-dot horizontal filtering, safe exact11/15-byte loads, old rounding/
  widening vertical pass. Orin reports asimddp. Python algebra640 cases/all16
  phases matches direct convolution; compiled Rust/checkasm/conformance/timing
  NOT run. Rust5120 phase/size/minimal-unaligned-window cases prepared. Source
  formatted only. Manifestneon-dot-prototype-manifest.json/mathneon-dot-math.json.
- **overnight-cdef**, privateb8f1b44, base0b7dee7. deferred frozen
  entropy intervals and late literals, optional luma off/model per64x64
  post-reconstruction SSE; modeled UV shared. Default0. Exact syntax placement
  checked against pinned libaom read_cdef and engine filter-before-end order.
  Unit/property cases written, NOT run. Onlyformat/parse passes. Manifest
  cdef-prototype-manifest.json retains precommit patch identity and commit map.

- **overnight-av1-rd-model**, private5124bad, base0b7dee7. Optional SVT-derived
  DC-quantizer RD model with distinct full-SSE and partition weights; optional
  per-sample variance flooring. Legacy defaults retained in source. Source
  audit distinguishes spatial SSE scaling from VLPD units; this is not a
  demonstrated correction or measured quality gain. UNCOMPILED/UNTESTED.
- **overnight-cfl-bound**, private6d08331, base0b7dee7. Exact nonnegative
  partial-SSE termination and cached winning improvement for CfL alpha search.
  Exhaustive-reference comparison cases prepared. UNCOMPILED/UNTESTED.

Current patch hashes and source commits for these three prototypes are saved
in work/overnight/{cdef,av1-rd-model,cfl-bound}-prototype-current.json.

Do not infer success from these prototypes. Required next gates include strict
lint, unit tests, default-disabled overhead, all ISA exactness, full standard
conformance and meaningful performance/quality measurements before landing.

### Early TRAIN evidence and prepared validation (05:15 UTC)

First8 completed: default passes all guards. Inter rounding32 improves natural
BD−4.41% PSNR/−0.61% VMAF and GOP300−3.50%, but worst class VMAF+3.60%
and clean-noise losses fail it. CfL-only−0.24%/−0.04%, GOP300+2.01%, also
fails noise. No candidate promotion or selection yet; joint study continues.
Read-only av1-progress.py writes a compact progress snapshot when invoked.

Two additional endpoint priors were queued from registry/cast semantics,
not VAL evidence: keyframe_intra_modes2 and intra_min_log2=6/intra_plan1.
The original claim that float sampling cannot reach these values was wrong:
intra modes use0.5/1.5 thresholds and min_log2 rounds. These remain valid
explicit engineering trials, not a sampler repair. Original plan hash/selection
policy and100-complete target unchanged;
amendment av1-integer-endpoint-priors.json and study metadata document them.
Total engineering priors17 after two TRAIN-local mode2/rate-scale followups. Supporting25 evaluation module hashes captured
in av1-study-supporting-code.json, verified unchanged from start0b7dee7.

Prepared select-av1.py is unexecuted and checks these source hashes, full
curves/caps/class/noise guards before applying frozen GOP300 policy.
Prepared validate-av1-selection.py is unexecuted; uses owned av1-val-data
root/results database with read-only clips symlink and frozen binary. It
runs only the predeclared12 supported VAL clips and reports the excluded
1884-wide crowd clip explicitly. An automatic post-study continuation is now armed; see the next section.

### Armed continuation at 06:13 UTC

**Host session49027, controller PID1318599**, continue-av1-study.py, log
av1-continuation.log, state av1-continuation-state.json. Verified live in
waiting-owned-study stage; original heavy PID750005 remains live. The
controller holds an exclusive lock, watches original PID birth identity,
and verifies frozen binary/plan/all25 evaluation module hashes before each
child. It waits for the original process to end, refuses unexpected RUNNING
or WAITING trials, then repeats the unchanged study runner until100 COMPLETE.
No-progress backfill or any unexpected error stops for inspection. It then
runs select-av1.py and only runs validate-av1-selection.py if a distinct
non-default TRAIN-eligible point exists. No preset promotion, source commit,
or subsequent optimization build is automatic. Treat the controller and its
children as the owner of the one-heavy-job slot until terminal. Do not launch
another job merely because PID750005 exits; inspect controller stage/PID.

Frozen NEON archive native-neon-dot-c90ab4c5.tar.gz and config
native-neon-dot-config.json are prepared for later validation; no build ran.
CDEF literal arithmetic audit cdef-literal-range-audit.json passes65536
normalized range/bit combinations in Python; compiled/conformance pending.

### Follow-up audit at 06:03 UTC

Live PID750005 verified;37 COMPLETE/8 FAIL/8 RUNNING, default sole eligible.
Interim TRAIN diagnosis av1-noise-failure-diagnosis.json finds failures spread
across static, pan and crowd noise, including both best and fixed-rate checks;
this is not evidence to relax the frozen guards. Selection helper now checks
frozen binary SHA, finite values and aligned curve arrays before ranking.
No primary evaluation module or study binary changed. Resume logic subtracts
COMPLETE count from the100 target, so failed trials can be backfilled under
unchanged identity after the current batch ends.

NEON source arithmetic audit neon-dot-range-audit.json bounds first-stage
values to[-892,4973] and vertical accumulator magnitude to400382 for all
regular4/8 tap phases; rounding offsets fit. This is algebra only, not a
compiled ARM or speed result. RD-model, CDEF entropy and bounded CfL source
review found no additional change justified before their pending compiled
gates. No extra heavy job was launched.

## Superseded status checkpoints (04:28–04:59)

- Continuous autonomous optimization remains active. Quality defaults unchanged;
  TEST sealed. Main mirror last7dc2a0f; primary branch now includes Python
  fixes ab27e1d/fda4bd3/53a19c9 plus TRAIN-noise guards (f8529da original).
- H264 v2 complete:100 complete/2 failed, all source caps audited. Full VAL
  natural gains remain strong, but all three preselected candidates fail the
  predeclared noise guard. No promotion. See h264-v2-val-summary.json.
- Combined exact-speed winner candidates are frozen in overnight-integrated
  (diff13d94780) and overnight-integrated-bound (diffab0bc8d4). Both combine
  planner statistics reuse, partition cost bounds, AV1 DC-only inverse and
  omission of unused RD statistics. Bound variant adds the simpler NEWMV
  lower bound; tighter bound, fused DSP and early-RD variants rejected for
  complexity without sufficient incremental benefit.
- combined-cost.json uses the SAME executable/scratch paths for all probes.
  Baseline repeat is exactly identical: H26449.3264M, HEVC95.7828M,
  AV1 92.1150M instructions/P. Bound candidate: H26449.3264M (unchanged),
  HEVC93.5747M (−2.31%), AV1 86.4111M (−6.19%); AV1 key−3.84%.
  Plain candidate AV1 86.7750M. All streams byte identical; no quality change.
- Both variants pass workspace tests. Bound passes full host/AArch64/WASM
  lint, checkasm, extended default/override parity, full standard-decoder CI,
  plus full SIMD128 WASM CLI smoke:9 codec/QP cases,18 streams, native bytes
  equal WASM and encoder reconstruction equal standard decoders.
  Evidence combined-checks.json, wasm-codec-smoke.json.
- ONE active heavy job: Jetson native-resume.py, host session57233/log
  native-resume.log, remote work/overnight-native/. All three native builds,
  candidate workspace tests, NEON clippy/checkasm pass. Initial timing failed
  before measurements because old ffmpeg rejects -fps_mode; external timing
  script now translates to equivalent -vsync0. Strict error checking and
  both standard decoders/reconstruction remain enabled. Rust sources frozen.
- Native policy fixed before timing: select bound only if AV1 CPU geomean
  improves≥0.2%, neither clip regresses>0.5%, wall geomean≤1.0; else plain.
  Then compare original2e1d875 vs selected across all3 codecs, same owned
  executable path, core3,5 alternating runs,300frames, actual cap enforced.
  Copy native-checks.json/native-bound-comparison.json/native-free-final.json
  and logs back before landing. If plain selected, run its full host CI too.
- Python harness: feasibility BEFORE Pareto dominance; gate every warmup,
  timing/perf output outside timed regions; ignore overcap speed QPs. New
  opt-in --noise-guard adds all6 TRAIN noise clean references, best measured
  and baseline-covered fixed200/400kbps quality guards; no noise BD-rate.
  Clean references/report logic fingerprinted.32 Python tests pass.
  Do not resume completed v2 under changed protocol.
- Next: finish native selection/timing; commit selected frozen source, cherry
  to primary, update docs and CAS mirror clean main. Then integrate/build
  off-by-default CfL/quantizer-knob prototype from overnight-cfl; conformance,
  default exact parity, cross ISA, and capped TRAIN screens before joint search
  with noise guards. No VAL-driven parameter tweaking. Never touch TEST.
- No additional heavy job until native runner ends. All experiment manifests,
  patches, rejected results and runners remain work/overnight/. Frozen search
  binary targets/overnight-search/release/nanocodec must never be rebuilt.
- Native comparison COMPLETE: chose **integrated (plain)**. Bound increased
  CPU geomean +0.333% (clip ratios1.002631/1.004025), wall +0.324%; it fails
  the predeclared policy. Native-free-final is now timing original baseline
  vs plain across3 codecs. Host plain-only cost AV1−5.80%, key−3.85%,
  HEVC−2.31%, H264 unchanged; use these selected figures instead of bound's.
- Post-native queue session50335 (`post-native.py`, post-native.log) waits
  for native_wall_passed, copies evidence, then runs plain full host/cross
  parity/CI and full WASM CLI smoke. NO additional heavy job until queue
  ends. If native fails, inspect/fix own runner rather than start more jobs.
- CfL prototype archived privately5d18c75; refreshed own worktree
  overnight-cfl-current nowdd089d5 atop7dc2a0f. Still uncompiled/unvalidated.
  Pinned-libaom table regeneration matches exactly. Merge selected speed
  commit into this branch after landing; then build/check. Original prototype
  worktree and frozen manifests remain intact.

### Native completed; selected host validation running (04:28 UTC)

Native-resume session57233 finished successfully. Cumulative results compare
starting2e1d875 to selected plain diff13d94780, not just the last speed batch.
All6 pairs/60 timed streams are exact before/after; preflight reconstruction
also exact against both standard decoders. Core3, fixed1.728GHz,5 alternating
runs,300frames. Actual payload cap enforced; no TEST input.

| Codec / clip | QP | kbps | CPU ms/frame before → after | Change |
|---|---:|---:|---:|---:|
| H264 bodycam |26|381.8|8.4312 →8.2525|−2.120%|
| H264 crowd |39|845.4|12.5616 →12.3420|−1.748%|
| HEVC bodycam |26|398.9|27.5492 →27.1461|−1.463%|
| HEVC crowd |40|857.2|26.8456 →26.2245|−2.314%|
| AV1 bodycam |87|401.9|24.1503 →23.0241|−4.663%|
| AV1 crowd |190|932.4|27.1185 →24.8723|−8.283%|

CPU geomean changes H264−1.934%, HEVC−1.889%, AV1−6.491%. Full samples,
source/binary hashes and protocol in native-free-final.json; concise summary
native-final-summary.json. Native build/workspace/neon logs copied locally.
Post-native session50335 now runs plain host validation, logplain-validation.log
(currently default parity). It will then build/run full WASM CLI smoke and
write native-selected-ready.json. Only then commit frozen plain source and
cherry to primary. Keep candidate source manifests/binaries unchanged.

Primary now has34 Python tests, official sublinear noise rate scaling and
study metadata for noise guards. Header diagnostic follow-up committed22cc339:
actual saved P headers112 bits vsSVT120–152; investigate symbol accounting
rather than speculative header rewrite. Read-only traces/JSON preserved.
Prepared AV1 plan av1-train-study-plan.json:100trials,15natural+6noise TRAIN,
13 engineering priors, fixed seed and selection policy before results. Select
by measured key/P costs amortised at GOP300 (also report GOP60), since CfL
adds key work; natural BD/class and clean-noise guards all required. This
plan is not launched until CfL/default/cross/decoder validation passes.
validate-cfl.py and cfl-smoke.py prepared, not launched. Latest CfL worktree
97bb237; source formatted/parse checked only, pinned tables regenerate exactly.

### Speed batch landed; CfL validation started (04:30 UTC)

All selected plain gates PASS, including full cross/lint/checkasm/extended
parity/decoder CI and9-case native/WASM full CLI smoke. Original source
commit7fada21 cherry-picked to primary as77ed9b7. Provenance mapping in
selected-speed-commit.json proves committed Rust files match the native
archive rust_sha256 and the tested host binary. Old source manifests retain
the precommit HEAD+diff identities; do not rewrite those historical facts.
Post-native session50335 ended0; native-resume57233 ended0. No native heavy
job now. Next main CAS mirror will include77ed9b7 and these notes.

ONE active heavy job: host session4468, validate-cfl.py, cfl-validation.log.
Tree overnight-cfl-current commit e949b906 merges current accepted speed+
noise-aware harness into archived optional CfL/quantizer prototype. Source
is clean and formatted; no build claims yet. Runner serially executes unit,
lint, default byte parity vs selected accepted binary,17 enabled CfL cases,
full conformance, cross lint, host checkasm, WASM build and17 native/WASM
CfL cases. Fix failures in own tree, update source identity and rerun affected
gates. Do not start another heavy job concurrently.

After host CfL gates: native archive/build/tests/checkasm/17 enabled cases,
then legal-rate TRAIN screens and measured key/P costs. Default CfL is off;
no quality/default promotion without all noise/class and held-out guards.
Prepared AV1 plan remains unlaunched until feature validation succeeds.

### CfL feature gates complete; cost probe active (04:37 UTC)

Prototype source20a2216 fixes strict lint and encapsulates CfL eligibility;
all workspace tests, host/AArch64/WASM lint, default byte parity (all3 codecs),
full decoder CI, host/NEON checkasm and17 enabled cases PASS. The17 cases
are byte-identical across x86/ARM/WASM, each standard-decoder/recon gated.
Independent aom-inspect confirms first correlated case selects CfL on all
1500 MI cells of both keyframes (counts1500,0,1500,0), not merely enabled
but unused. Results cfl-checks.json, cfl-smoke.json, cfl-all-isa-summary.json,
arm-cfl-* logs and native-cfl-config.json. Source hashes and native archive
20a22169 are frozen. Full-CfL validation67475, inspection-smoke60790 and
native-CfL52689 ended0; old4468 stopped at lint and is superseded.

ONE heavy job now host63175: cfl-cost.py, logcfl-cost.log. Same executable
path and cost scratch for accepted, prototype-off, prototype-CfL, accepted
repeat; AV1 calibrated cost QPs228/241. It measures P/key separately and
GOP60/300 to expose key-only search cost. Do not start another heavy job.
First accepted result exactly matches prior same-path cost86.7750M P and
139.8763M key. Next decide whether disabled-path overhead is acceptable and
whether enabled feature earns full TRAIN search. No quality gains claimed.

Prepared AV1 100-trial plan and13 priors are still unlaunched. After cost:
land only gated optional tool/parameter code (defaults byte-identical), preserve
committed-to-tested Rust hash mapping, freeze a dedicated search binary and
run21 TRAIN clips including6 clean-reference noise constraints. Selection
uses GOP300 cost, both natural BD objectives, class and noise guards; VAL only
after selection. No TEST inputs. Main mirror latest8822ead before this note.

### Optional AV1 tools landed; TRAIN search active (04:42 UTC)

CfL cost probe63175 ended0. Accepted-repeat is exactly identical. Compared
to accepted speed binary, prototype-off P+0.122%/key+0.663%/GOP300+0.125%;
CfL-on key644.63M vs139.88M, P86.9507M vs86.7750M; GOP300+2.136%,
GOP60+9.79%. This is key-heavy work; selection must include measured key cost.
No compression/default-quality gain is claimed yet.

Optional source landed as0b7dee7 after applying only validated code/license/
codegen files to primary (no WIP merges). Committed Rust fingerprint exactly
matches cross-ISA validated prototype20a2216. Mapping accepted-cfl-commit.json.
CfL defaults off; new key-step and rounding knobs retain exact previous values.

ONE active heavy job: host session44601, PID750005, run-av1-study.py,
av1-study.log. Study **av1-noise-20261107-v1**,100trials,8workers,13 engineering
priors; anchor currently calibrating/scoring its21 TRAIN curves. Natural15
clips alone enter BD; all6 TRAIN noise clips use clean references and best/
fixed-rate no-loss constraints. TEST never used. Frozen search binary
**targets/overnight-av1-noise-v1/release/nanocodec**, SHA a808217df6f35d826c87f5cebf945510113b85b76d430c31856f75ffaa95609f.
**Never rebuild or overwrite it. Do not edit primary tune.py/report.py/sweep.py
or other measurement inputs while this study runs.** Source Rust may only be
experimented with in isolated trees; one heavy job total remains the rule.

Plan av1-train-study-plan.json SHA4eb0889dcb515c83c739c241ed85fec25e92f1c669a6db822b777fd0592b0641;
run identity av1-study-run-identity.json records accepted/prototype commits,
Rust/binary/protocol fingerprints and all TRAIN clip names. Selection policy
stored on the study: require both global BD≤0, every class≤3%, every TRAIN
noise delta≥0, then balanced/quality/fast by GOP300 instruction cost (caps
1.005/1.05 for balanced/quality). Report GOP60 too. Select before any full VAL.
Baseline cache/SQLite under tuning/. Do not touch retired H264 studies.

Old native and CfL validation queues all ended. No armed post-CfL queue.
Next light work while search runs: inspect/prepare off-by-default per-SB CDEF
in a new isolated worktree; do not build/benchmark it concurrently. Main
mirror will include current0b7dee7 and these notes. Current quality defaults
remain unchanged, including CfL off and optional presets unpromoted.

### Light CDEF preparation while anchor runs (04:49 UTC)

AV1 study44601/PID750005 remains the sole heavy job; eight natural TRAIN
clips calibrated so far, valid capped QPs logged. Baseline anchor scoring is
ongoing. No protocol/source/binary changes to that running study.

New own worktree overnight-cdef, branchsame, base0b7dee7. Uncommitted385LOC
prototype: SymbolWriter optionally freezes CDF intervals (adapting CDFs now,
coding ranges once at finish), late literal slots at normative read_cdef
position(after skip_txfm), and optional luma off/model choice per64x64 from
sampled post-reconstruction SSE; UV modeled strength shared. Frame header
signals2 strengths only when parameter active and modeled luma nonzero.
Parameter av1.cdef_per_superblock defaults0. Pinned libaom decoder syntax
checked; engine filter_frame-before-end_frame ordering checked. Unit cases
for deferred/adaptive byte equivalence, late bits, exact header fields,
local-vs-global filter outputs, edges and all-skipped units are written but
NOT RUN. Only rustfmt/parse/diff checks pass. Source is NOT validated/landed.
Patch+source identity savedcdef-prototype.patch/cdef-prototype-manifest.json.
Do not compile it concurrently with active TRAIN search. Future concerns:
strict lint, default disabled overhead, exhaustive normative conformance and
cross-ISA parity, mode costs/quality, and fresh TRAIN/held-out gates.

### Additional light preparation and split audit (04:59 UTC)

Study44601/PID750005 remains live and sole heavy job; anchor18/21 clips
calibrated. Clean-reference parent audit confirms all6 TRAIN noise parents
are TRAIN with matching dimensions/fps/frame counts/source bitrate; evidence
av1-train-clean-parent-audit.json. No change to frozen measurement protocol.

CDEF prototype privately committed92211f8;385 added LOC, still uncompiled.
Old base+diff manifest preserved and private commit mapping appended.

Second isolated worktree overnight-neon-dot, base0b7dee7, private commit
c90ab4c: AV1 horizontal signed-dot filtering using halved even taps, exact
8192 unsigned correction, safe overlapping8-byte source loads for4/8-wide
output groups, existing AV1 rounding and widening vertical pass. Runtime
std dotprod check gates installation; other codec kernels unchanged. Orin
metadata confirms asimddp. Python proof640 phase/pattern cases reads actual
source shuffle masks and compares signed-dot first stage to direct unsigned
convolution; ALL16 phases match. This is algebra only, NOT compiled/native
correctness or speed evidence. Rust unit5120 fullphase/size/minimal-unaligned
window cases are written but NOT RUN. Source formatted only. Future heavy
gates listedneon-dot-prototype-manifest.json; mathneon-dot-math.json and
check-neon-dot-math.py. Do NOT build/benchmark alongside active TRAIN search.

Potential order after current selection/VAL: validate NEON exact speed path
first (zero quality effect if proven), then per-SB CDEF and fresh TRAIN gates.
No armed heavy queues besides active run-av1-study.py. Both prototype trees
are clean private commits and not merged into primary. Main quality defaults
remain unchanged. Historical STATUS now distinguishes validated WASI CLI
builds from still-pending browser integration/subset decoders.

## Validated so far

- Cherry-picked `av1-round6-wip` (`d0dd165`) onto `2e1d875`, as `e23eaa5`.
- Corrected formatting and two clippy documentation warnings (`b6c80fb`).
- Host clippy/tests/layering, AArch64 and WASM clippy pass; AVX2, native NEON and SIMD128 checkasm each pass 248,600 cases.
- All 36 default stream comparisons match the baseline byte for byte:
  three codecs, all six quick clips, two quantizers, 60 frames, IP 30.
- The full default standard-decoder conformance matrix passes.
- `fastbd.py` now gates **each** point using both standard decoders and
  the encoder reconstruction, before metrics (`d0fe3b1`). Previously it
  assumed reconstruction correctness from separate conformance tests.

- `9c89791`: configurable H.264 inter rounding (default divisor 6), with
  offsets cached once per QP. Defaults remain byte-identical on all 36
  comparisons; default and experimental conformance matrices pass.
  Zero-SAD safety tested across all QPs and five rounding divisors, on
  host and native NEON.
- Deterministic two-TRAIN-clip cost: **64.23693M → 63.78659M instructions
  per P frame (−0.70%)**, frozen binaries and all cost streams decoder-gated.
  Source/logs: `work/overnight/smoke-and-cost.py`, `quant-cost.json`.
- `4ea2ad7`: tuner now verifies every quality/cost stream, fingerprints
  anchors, rejects missing quality overlap and enforces scratch limits.
  Three new guard tests and the existing evaluation tests pass; real
  gated tuning smoke runs passed for all three codecs (four points each).

## Running / pending

- Completed the 150-frame screens in `screen-CODEC-SETTING.log` (8 workers,
  each point verified by two decoders). Mean PSNR-YUV / VMAF-NEG vs full
  external anchors; these **approximate** figures are screening only:

  | Codec | Default | Nonzero subpel bias 1.0 | Intra planner |
  |---|---|---|---|
  | AV1 vs SVT | +17.7 / +6.0 | +14.7 / +5.2 | +16.5 / +4.2 |
  | HEVC vs SVT | +0.7 / +10.8 | −0.6 / +9.7 | −2.2 / +6.2 |
  | H.264 vs openh264 | −7.1 / −18.6 | −9.6 / −18.4 | identical |

- AV1 intra planning harms crowd/pan/bodycam/low-light despite its static
  gain; do not adopt globally. H.264 subpel bias hurts VMAF, especially
  low-light; keep its old default. AV1 and HEVC subpel need full confirm.
- Exec session **5771** runs `confirm.sh` after the completed cost job:
  full baseline + subpel comparisons for AV1 and HEVC; then H.264
  150-frame baseline + rounding divisors 4/3. Frozen binary:
  `targets/overnight-next/release/nanocodec`. It must not be rebuilt.
- Fastbd JSON export/replay is prepared (uncommitted until exercised by
  those comparisons). Saved anchors permit direct equal-length A/B,
  avoiding shortened-clip vs full-anchor bias. JSON includes binary SHA.
- Native Jetson source: `/home/mark/nanocodec-tools/src/overnight-codex`,
  target: `/home/mark/nanocodec-tools/targets/overnight-codex`.
  Logs: `next-neon.log`; local full checks: `next-*.log`,
  `nondefault-conformance.log`.
- Start a **new** H.264 joint-search study using the frozen next binary;
  old un-fingerprinted studies are deliberately rejected. Include the
  rounding divisor along with the original ten parameters. TRAIN only;
  choose front points and validate full-length VAL. TEST remains sealed.

## Next

1. Finish cross-codec screens, then full-length confirm subpel winners;
   measure instructions and official curves before changing defaults.
2. Build/check H.264 rounding experiment separately; default byte-compare,
   both-metric screen, conformance. Adopt only measured winners.
3. Run a fresh H.264 TRAIN joint search with verified streams, stable
   binary and new study name, choose Pareto points, full VAL validation.
4. Continue measured optimization (AV1 intra set/CfL, CDEF, HEVC SAO,
   fused H.264 kernels). TEST remains sealed.

## Later progress (21:55)

- Landed the validated neutral-default changes through `8fe33fe` on
  `phase0-harness` and refreshed the clean main mirror with `read-tree`.
- `deacc52` commits the exercised saved-curve fastbd support.
- Full-length equal-curve AV1 subpel confirmation: **−2.1% PSNR-YUV /
  −1.2% VMAF-NEG**, every clip improves both. HEVC: **−1.0% / −1.1%**,
  four clips improve; static regresses +0.1/+0.2%. Logs/points in
  `full-{av1,hevc}-{base,subpel}.{log,json}`.
- Session 5771 has advanced to H.264 rounding screens (divisors 4/3).
- Uncommitted next performance experiment in this worktree: cache zero-SAD
  limits per QP, plus `Dsp::h264_forward_quantize_mb` (four 8x8 transforms
  and quantisation in one dispatch, respecting every proven-zero quadrant).
  Composed scalar reference, checkasm coverage and a benchmark added;
  **not compiled or measured yet**. `validate-fused.sh` builds into
  `targets/overnight-fused` and checks all platforms/matrices/parity.
- Separate preparation worktree/branch `overnight-defaults` at
  `/home/mark/nanocodec-data/worktrees/overnight-defaults`: measured
  codec-specific parameter defaults through `CodecBackend::PARAM_DEFAULTS`,
  explicit user overrides preserved; `params --codec NAME` and tuner
  codec-effective default listing; AV1 subpel defaults to 1.0, H.264 and
  HEVC unchanged. Tests added but Rust not compiled yet. Python tests pass.
  Do not land until official metrics and candidate/default equivalence pass.
- `official-subpel.sh` is prepared (not started): full quick-suite official
  default/candidate curves for AV1 and HEVC with frozen next binary.
  Candidate preset is `presets/candidates/subpel-nonzero.toml` (uncommitted).
- Only one heavy job at a time: let 5771 finish, then validate fused path,
  measure against frozen next binary, native NEON checks, official metrics,
  and start the fresh H.264 TRAIN search. Keep TEST sealed.

## Validated results at 22:16

- `89f6047`: batched H.264 forward/quantisation and cached zero bounds.
  **63.78659M → 62.77753M P-frame instructions (−1.58%)**, or −2.27%
  including the earlier offset cache. All 36 byte comparisons, both full
  conformance matrices, host tests and all target clippy checks pass.
  AVX2, native NEON and SIMD128 each pass 250,200 checkasm cases.
- Official subpel sweep completed: **24 curves, all streams pass**.
  Candidate vs each codec's default, PSNR-YUV / VMAF-NEG:
  - AV1 **−3.5% / −1.2%**; worst class +0.4%.
  - HEVC **−1.6% / −1.0%**; worst class +0.4%.
  Against SVT, AV1 moves **+31.9/+4.2 → +25.7/+3.0**;
  HEVC **−6.4/+8.1 → −7.9/+7.0**. Small class regressions are explicitly
  retained in the reports, inside the tuning protocol's 3% guard.
  Reports: `official-subpel-{nanocodec-av1,nanocodec-hevc,svtav1-m12}.log`.
- H.264 rounding divisors 4 and 3 rejected as standalone defaults:
  relative PSNR/VMAF means +0.6/+0.1 and +3.5/+1.8, respectively.
  Retain divisor 6; the registered parameter remains useful for joint tuning.
- Active validation session **67261**: `validate-batch.sh`, external target
  `targets/overnight-batch`. Pending experiment: batch four quadrant-SAD
  blocks per AVX2 vector and two per WASM vector, matching NEON's existing
  batching approach. Checkasm now covers every remainder length.
  Host tests/clippy/checkasm (262,200 cases) and WASM checks passed;
  default parity and conformance are in progress. Not committed yet.
- `overnight-defaults` now includes the fused H.264 code and prepares
  subpel=1.0 defaults for **both AV1 and HEVC**; H.264 stays 1.1. It remains
  uncompiled. Codec-effective listing and override-priority tests included.
- Additional isolated worktree/branch **overnight-intra** at
  `/home/mark/nanocodec-data/worktrees/overnight-intra` (base 89f6047).
  Rich AV1 keyframe intra experiment is implemented but **uncompiled**:
  `av1.keyframe_intra_modes` 0=old DC, 1=DC/smooth/Paeth, 2=add V/H;
  SATD+mode-rate selection; correct mode/angle/transform CDFs; mode-info
  stores luma mode; predictor edge and rounding tests; generated angle CDF
  and mode-context tables from pinned libaom. Defaults preserve old behavior.
  Need build/clippy, default byte parity, enabled two-decoder conformance,
  both-metric screens and speed. All licensing attribution updated.

## CPU trade-off and landed speed work (22:22)

- `ad18ac7` commits the quadrant-SAD batching after every target check,
  native NEON and both conformance matrices passed. All ISAs now check
  262,200 cases, including partial-batch tails. Two-TRAIN-clip P costs:

  | Codec | Fused baseline | Batched SAD | Change |
  |---|---:|---:|---:|
  | H.264 | 62.77753M | 62.17387M | −0.96% |
  | HEVC | 134.38528M | 133.86778M | −0.39% |
  | AV1 | 116.19036M | 115.67286M | −0.45% |

  H.264 totals **64.23693M → 62.17387M (−3.21%)** including earlier
  caching and fusion. Streams remain byte-identical.
- **Important: do not adopt subpel=1.0 as the default yet.** Cost on the
  same TRAIN probe is AV1 **123.69966M (+6.94%)**, HEVC **140.99588M
  (+5.32%)**, versus the batched baseline. Quality wins are real but
  represent a quality/CPU trade-off, not a free improvement. Keep as the
  candidate preset; joint tuning may recover its CPU cost.
- Consequently `overnight-defaults` is **deferred preparation**, not an
  accepted default change. Leave it isolated/uncommitted until a better
  Pareto combination justifies adoption. Current codec defaults stay 1.1.
- `overnight-intra` now includes the validated SAD batching. Release build
  succeeded; a single unused-import lint was fixed. Active session **5092**
  rebuilds and runs host checks. Target `targets/overnight-intra`.
  Next: default parity, enabled rich-intra decoder conformance, cross-target
  checks, two-metric screen and cost. New params default off.
- Before concluding native speed, compare the frozen pre-fusion and latest
  H.264 binaries on the idle Jetson (all streams gated). Only host
  instruction improvements are claimed so far.

## Continued validation and active search (23:18 UTC)

- `ffd4346`: tuner records keyframe instructions from its existing probes and
  reports amortised IP60/IP300 costs; P cost remains the search objective.
- `aef8c34`: remove discarded backend rate calculations during distortion-only
  subpel refinement. Byte-identical output (72 comparisons); AV1 P cost
  115.67286M → 109.65172M (−5.21%), HEVC 133.86778M → 132.17203M
  (−1.27%); H.264 unchanged. Host/cross checks and conformance pass.
- `91e3f57`: optional rich AV1 keyframe intra is now validated and committed.
  Defaults stay DC-only. Mode 2 full comparison: PSNR −0.2%, VMAF −1.3%
  bitrate; uncapped variable intra planning regresses crowd/bodycam and is
  not adopted. Enabled and default conformance, parity and all target checks
  pass. Measure I/P cost before enabling by default.
- SVT diagnostic correction: saved SVT M12 bodycam keyframe has **100% DC
  luma modes**, matching docs/reference/svt-av1-m12-rtc.md. Rich intra is an
  additional experiment, not a missing SVT feature. trace_headers confirms
  every inter frame refreshes all slots and uses ref slot 0: previous-frame
  only. The four-frame effort cadence is not a reference-depth cadence.
- Active heavy job: exec session **42077**, script work/overnight/tune-h264.sh,
  log work/overnight/tune-h264.log. Study h264-overnight-20261106-v1 in
  data/tuning; 100 trials, eight workers, TRAIN only, both metrics and 3%
  class guard. Eight trials complete at this update. Six near-default warm
  starts enqueued (marker h264-warm-starts.json).
- Frozen binary targets/overnight-search/release/nanocodec combines all above;
  SHA in work/overnight/search-binary.sha256. **Do not rebuild it or edit
  eval/nceval/tune.py while the search runs.** One heavy job at a time.
- Next: inspect feasible TRAIN Pareto points, validate selected presets on
  VAL with both metrics; never touch TEST. Then native Jetson wall times.
  Prepared native-wall.py and baseline source are described earlier; remote
  latest source still needs syncing/rebuilding after search. No native wall
  improvement claimed yet. Keep subpel=1.0 optional (extra CPU cost).

### Search neighbourhood and next AV1 prototype (23:27 UTC)

- H.264 trial 12 (zero-based) is a promising TRAIN proxy: PSNR −5.59%,
  VMAF-NEG −12.63%, P instructions x0.995, GOP300 x0.996. All class means
  improve. Params differ from defaults: keyframe_qp_offset=8,
  split_gate_satd=32, subpel_skip_variance=20, eliminate_luma_8x8=3.
  **Not VAL-validated or adopted.** Eight local TRAIN-only priors enqueued
  around it; marker work/overnight/h264-local-priors-2.json.
- Saved SVT bodycam key accounting confirms CfL signs in 76/1068 intra
  blocks (alpha U nonzero64, V36). Artifact svt-bodycam-key-accounting.json.
- New isolated worktree/branch overnight-cfl, based c94fc57. **Uncommitted,
  uncompiled prototype**: av1.keyframe_cfl default0, allowed ≤32 luma,
  reconstructed-luma 4:2:0 Q3 AC, search slopes ±1..16 and zero by SSE,
  compare syntax-priced improvement over DC; generated sign/magnitude CDFs,
  syntax emission and signed-rounding/known-slope tests. Only fmt/diff check
  so far. Do not claim conformance or quality until built and gated. Build
  after the active heavy study finishes, in a fresh target (not search).

### Prepared follow-up work (23:30 UTC)

- `work/overnight/validate-h264-study.py` selects quality-neutral feasible
  TRAIN front candidates only after study finishes, writes candidate presets,
  runs full main.json **VAL** curves versus defaults, reports PSNR/VMAF-NEG.
  Run from primary eval directory with PYTHONPATH=. (script is outside repo).
  Do not select based on VAL outcomes or touch TEST.
- native-wall.py now covers H.264, HEVC and AV1 on two clips each, still five
  alternating pinned-core runs with decoder gates and byte-identical assertions.
- Additional isolated worktree/branch `overnight-reuse` at 3b538b7 has one
  uncommitted, uncompiled engine change: exact ranking reuses planner stats
  for whole-pixel search/zero MVs through existing stats_of, since integer
  prediction is filter-independent. Potential free AV1/HEVC saving; needs
  build, parity, conformance, host/cross checks and callgrind measurement.
  Priority after search/VAL: validate this small exact change before CfL.
- CfL prototype's own docs/handoff/cfl-experiment.md has implementation and
  validation checklist. No prototype has been landed or measured.

### Additional exact planner bound prepared (23:33 UTC)

- overnight-reuse now also stops intra/inter child planning once accumulated
  split cost already loses to an allowed parent, using the identical biased
  comparison/tie rule as the final decision. Remaining distortion and syntax
  costs are nonnegative, so this cannot change the chosen partition/cost.
  Current planner evaluates all children even after that bound is established.
  **Uncompiled/unmeasured, not landed.** Test independently from stats reuse
  to attribute instruction savings, then combined byte parity/conformance.
  Both changes default-exact; no new quality heuristic or parameter intended.

### Residual reuse candidate and planner parameter gotcha

- Isolated overnight-residual worktree/branch, base 2b66450: uncommitted,
  uncompiled AV1 change computes prediction SSE from the already-calculated
  i16 residual, avoiding a second load/subtract pass and unused residual sum.
  Pure exact change; whether compiler vectorisation beats DSP variance needs
  measurement. Patch saved as work/overnight/residual-sse.patch. All three
  speed candidates must be independently costed before integration.
- Planner gotcha: intra_bias description currently says higher keeps larger
  parents, but formula multiplies parent cost, so **higher favours splitting**.
  Default1000 unaffected. Correct the description, preserving semantics.
  Future TRAIN intra-planning screens should include floor log2=4 and5,
  rather than only unrestricted floor3 (which regressed crowd/bodycam).

### Sequential automatic VAL continuation is armed

- Exec session **51796** runs work/overnight/post-h264.py, log post-h264.log.
  It is currently an idle waiter on our search PID **3416378**. When that
  process exits, it requires ≥100 COMPLETE/no RUNNING trials, then executes
  validate-h264-study.py from primary eval with PYTHONPATH=.
- **Do not start another heavy job merely because the search has ended:**
  this waiter automatically starts the full VAL sweep immediately afterward.
  Poll post-h264.log / session51796; only build/benchmark after it finishes.
- No preset adoption/promotion is automatic. Selection is TRAIN-only;
  full VAL class regressions and both metrics still require inspection.
  Interrupted/failed studies leave the waiter stopped by its guard; resume
  study to 100 completed trials before running validation manually.

### TRAIN trade-off selection refined before VAL

- Near-neighbour trial25: TRAIN PSNR −8.31%, VMAF-NEG −14.08%, P x1.0204,
  all class means improve. Trial24: −7.87/−14.11%, P x1.0293. These spend
  some CPU for extra quality versus balanced trial12 (−5.59/−12.63%, x0.995).
- Before any VAL run, validate-h264-study.py now fixes two TRAIN selection
  rules: balanced minimises mean of the two BD metrics among feasible,
  globally improving front points with P≤1.005; optional quality selects the
  same objective with P≤1.05. Write one preset if they coincide, otherwise
  `h264-overnight-balanced` and `h264-overnight-quality`. No adoption implied.

### Exact-change probe sequence prepared

- New overnight-zero worktree/branch (base1565e41): uncommitted exact zero-cost
  refinement exit. With nonnegative variance/rate, start_cost==0 cannot be
  strictly beaten; skip all eight neighbours even when heuristic threshold0.
  Patch zero-refinement.patch. Unbuilt/unmeasured.
- overnight-stats and overnight-bound split the two overnight-reuse patches
  into individual worktrees, both base1565e41; uncommitted/unbuilt.
- work/overnight/bench-exact.py is prepared **but not running**. After study
  AND automatic VAL session51796 finish, run it. It sequentially measures
  frozen search baseline, builds zero/residual/stats/bound/reuse in separate
  targets/overnight-<name>-probe, records gated I/P costs for all codecs,
  checks byte parity against frozen search with default and subpel1, plus
  enabled small/large intra planning for planner changes. exact-cost.json and
  exact-*.log hold outputs. Then run host/cross checks on accepted combined
  source before commits, and native wall timings. Never rebuild search.
- Third TRAIN-only H.264 seed group: six coefficient/speed neighbours,
  marker h264-local-priors-3.json. Still 100 total trials, no VAL selection.

### Sequential exact probes also armed

- Exec session **75940** runs work/overnight/post-exact.py; log post-exact.log.
  It waits on post-h264.py PID **3594257**, requires its VAL-success sentinel,
  then runs bench-exact.py sequentially. It never integrates source changes.
- **One heavy pipeline now owns the queue:** search session42077 → VAL
  session51796 → exact probes session75940. Do not build/benchmark elsewhere
  until post-exact finishes or fails. Read logs/SQLite for progress.
- Hold zero/residual/stats/bound/reuse sources fixed while queued probes run.
  CfL is separate and not included. After probes, inspect exact-cost.json and
  parity logs, integrate winners into primary, run required host/cross/full
  conformance checks, then commit and measure native wall times.

## Rate-domain repair validation (2026-11-07 ~00:10)

- Old study process has exited (48 COMPLETE,3 WAITING); both continuation
  waiters are dead. No v1 preset was created. Only active heavy job is
  session **74551**, cap-fastbd-smoke.py, export/replay validation.
- `overnight-cap` contains uncommitted harness changes: per-clip full-rate
  calibration using source cap/headroom and encoder floor; actual overshoot
  retry; legal-curve cost QPs; retained per-trial curves/cost QPs; reliable
  overlap guard; metadata-aware fingerprints and trimmed references; capped
  historical reports; gated official rate probes; actual-cap exclusion before
  official quality metrics; capped fastbd export/replay with protocol identity;
  retired-study preset prohibition; round-trip preset float values.
- **21 Python tests pass.** Real all-decoder/recon checks passed on H264 TRAIN
  bodycam_bc1, crowd_mot17_09, static_otw_homes432; AV1 and HEVC bodycam_bc1.
  Bodycam caps710kbps require H264 QPs45/47/49/51 (608/441/326/216kbps),
  AV1 214/229/241/253 (639/438/298/203), HEVC44/47/49/51 (624/394/285/198).
- Official sweep smoke uses a disposable Paths.data_root/results DB (no
  production result edits). It gated/excluded an actual810kbps overshoot,
  retained five legal points and passed. Session91914 finished0. Cross smoke
  session90766 finished0. Logs cap-smoke*, cap-official-smoke*.
- Fastbd first capped default/export run succeeded vs the external anchor;
  default self-replay currently running. After it passes: commit cap changes
  and cherry-pick onto primary; update STATUS warning about historical rate
  domains; start **h264-overnight-20261107-v2** with frozen search binary and
  new protocol. Remeasure old parameter vectors only as engineering priors.
- Recreate later VAL/benchmark continuation scripts for v2; old scripts are
  pinned to retired v1 and must not be restarted. Update bench-exact.py to
  pass calibrated cost QPs (legacy instruction helper intentionally remains
  fixed-QP for historical reproduction). No further heavy queue is armed.

## Capped search and additional exact bound (00:38 UTC)

- v2 baseline complete: **49.3M P instructions** at calibrated cost QPs (a
  different rate-domain probe from historical62.2M). First8 trials completed;
  capped trial4: PSNR −8.55%, VMAF-NEG −5.62%, P x0.945, class guard passes.
  Trial2: −9.16/−6.04%, x0.991. Trial7: −5.09/−2.74%, x0.928, near the class
  guard boundary. **TRAIN only; no adoption before full VAL.** Four local
  trial4 neighbours enqueued; marker h264-v2-local-priors.json.
- **One automatic heavy pipeline armed again:** session **48965**, script
  post-h264-v2.py/log post-h264-v2.log, waits search PID3719052. It can resume
  unchanged v2 to100 completed trials (resource guards, max5 resumes), audits
  all stored curves against caps, runs validate-h264-v2.py, then bench-exact.py.
  Do not run other heavy jobs until this pipeline ends/fails. The old v1
  waiters remain dead. No adoption or source integration is automatic.
- VAL selector uses all feasible completed TRAIN points (avoids losing a
  feasible point behind an infeasible Pareto dominator). Balanced minimises
  mean BD within P≤1.005, quality within P≤1.05, fast minimises P while both
  global BD metrics improve. Duplicates removed. Full VAL JSON requires every
  non-noise clip and both metrics/class guards; no partial means for adoption.
- Added sixth isolated exact candidate: **overnight-new-bound**, base136c045,
  uncommitted/uncompiled. CodecBackend::new_mv_bits_lower_bound defaultsNone;
  AV1 returns mandatory inter/ref/NEWMV/DRL bits only with near_count≥3.
  Rank cheap candidates first; if their best cost≤λ·new_scale·lower_bound,
  refinement cannot win (duplicates already ranked, all other vectors pay
  NEW plus nonnegative distortion/MV bits). Otherwise reuse cheap ranking
  and preserve search/new strict tie order. Unit property test spans stacks,
  adapted CDFs and shortened-NEAR fallback. Not run yet. Patch new-mv-bound.patch.
- bench-exact.py now uses calibrated cost QPs and includes new-bound last,
  plus parity with near_count1/2.99 and new_rate_scale0/.5. This is part of the
  armed pipeline; keep all six candidate sources fixed until it finishes.
- overnight-cfl also exposes keyframe_step_permille240 [100,500], and key/P
  rounding offsets48 [16,64], cached per frame. Defaults preserve original
  scale240/1000=0.24 and rounding48/128. All remain uncompiled/unmeasured.
  Use PRIMARY capped harness for its eventual quality tests.
- 6eb7f76 adds missing SVT-AV1 attribution, retaining the exact BSD-3-Clause-
  Clear notice verified from the pinned Jetson source commit. No encoder
  change. Source guide's generic BSD wording should be read with that notice.

### Final probe preparation (00:55 UTC)

- Seventh candidate overnight-zero-transform (basecd011f5): exact SSE==0
  proves all residual/transform coefficients zero, so skip AV1 DCT/quant
  for that plane and clear levels. Uncompiled/unmeasured. zero-transform.patch.
- All seven exact candidates now have source HEAD/diff SHA manifests. Runner
  asserts them before each build. new-bound manifest intentionally refreshed
  once for a comment-only spec citation correction. Hold all sources fixed.
- Official approved AV1 PDF verified CfL prediction §7.11.5 and alpha syntax
  §5.11.45; corrected prototype citations. Mandatory inter/ref/NEW syntax is
  §5.11.23–5.11.26. New-bound still needs unit/build/parity/cost validation.
- Future AV1 tuning: near_count currently truncates floats, so continuous
  suggest_float rarely samples exact maximum3 (which enables NEW-only bound).
  Keep it fixed3 initially or use discrete engineering priors; do not silently
  change semantics in the exact candidate.
- Read-only capped baseline report regenerated: AV1 vs SVT +30.0% PSNR /
  +4.2% VMAF-NEG; HEVC −6.4/+8.1. Log capped-baseline-report.log. This is a
  domain correction, not an encoder quality improvement.

### Capped search monitoring (01:32 UTC)

- 64 COMPLETE / 8 RUNNING; no failed trials. Frozen binary and protocol remain
  unchanged. Twenty engineering priors total (initial eight, four quality
  neighbours, six fast neighbours, two conservative-refinement neighbours).
- TRAIN trial28 improves PSNR BD −8.63%, VMAF-NEG BD −2.17%, with P instruction
  ratio0.8608. All five TRAIN class means improve both metrics. Cost quantizers
  remain crowd45/body49. Provisional; no VAL or adoption yet.
- Selector policy fixed before VAL: balanced minimises PSNR BD + VMAF BD +
  100*(P ratio−1), within P≤1.005; separate quality minimises mean BD within
  P≤1.05; fast minimises P. Deduplicate. The older 00:38 balanced description
  above is superseded. h264-v2-selection-policy.json records this policy.
- Full VAL also requires clean-reference noise nonregression: best quality
  and common 200/400kbps points on both metrics. Missing candidate coverage
  fails when the baseline covers that rate. Natural clip completeness and
  3% class guards remain mandatory. No tuning on VAL.
- Pipeline waiter rearmed with load guard before any search resume; current
  PID4130581, post-h264-v2.py, same log. Search PID3719052 untouched. It still
  runs VAL then all seven exact probes sequentially. Do not start another
  heavy job until that pipeline ends/fails.
- plot-h264-v2.py writes h264-v2-pareto.png after VAL; optional plotting cannot
  block the exact probes. Figure distinguishes class-feasible TRAIN points,
  actual three-objective Pareto frontier and selected VAL pass/reject results.

### Parity gate preparation (01:35 UTC)

- 70 completed v2 trials, no failures. No source or search-protocol changes.
- External parity.py now decoder/recon-gates **both** binaries. Natural-clip
  comparisons use AV1 q254/255 or H264/HEVC50/51 and assert actual payload
  rate≤source/2. Old parity-only broad fixed QPs were not source-capped.
- Deterministic 64x64 moving synthetic texture adds q1/128/255 AV1 and
  q0/26/51 H264/HEVC byte parity without compressed-source restrictions.
  Full conformance matrices still cover larger sizes and edges before landing.
  Script syntax checked; queued execution has not begun. Candidate manifests
  and capped cost quantizers are unchanged.

### Late search audit and native preparation (01:55 UTC)

- 91 COMPLETE / 2 FAIL / 7 RUNNING. Failed trials84/88 both lack four legal
  bodycam_bc1 rate points (rounding divisor≈2), with no decoder failure.
  First100 attempts therefore need two replacement completions; waiter
  handles this automatically using the identical command/protocol.
- Last full audit (87 completed): all15 TRAIN clips present, ≥4 retained
  legal points each; frozen search binary SHA matches its recorded manifest.
- Current TRAIN selectors: fast52 (PSNR−7.756%, VMAF−1.395%, P×0.85766),
  balanced51 (−9.370/−4.824%, P×0.87904), quality2
  (−9.164/−6.043%, P×0.99065). Provisional; no VAL selection result yet.
- All seven exact candidate worktrees pass cargo fmt --all --check without
  edits and still match their source manifests. CfL prototype also passes
  formatting/parsing; none has been compiled/tested yet.
- Host native-wall.py now preflights both binaries with recon matching outside
  timing, asserts every timed stream matches those exact bytes and legal
  payload rate, raises QP if required before timing, records architecture,
  kernel/governor/min/max frequencies and requires initial load<0.5. It must
  be copied again after syncing/building final accepted free-speed sources.
  Jetson currently idle; core3 min=max1728000kHz, schedutil. No heavy remote
  work was started while the host search remains active.
- summarise-exact.py prepared for read-only result tables (cost fields are
  already millions of instructions). No isolated costs exist yet.

### TRAIN complete; full VAL active (02:05 UTC)

- **100 COMPLETE / 2 FAIL / no RUNNING** after the automatic two-trial resume.
  Final audit passed every retained curve's completeness and actual cap.
- VAL selection fixed from TRAIN: balanced51, **quality95** (−9.478% PSNR,
  −7.228% VMAF-NEG, P×1.00857), fast52. Full class means in
  h264-v2-validation-selection.json. Quality95 supersedes earlier quality2.
- post-h264-v2.py PID4130581 now owns validate-h264-v2.py PID134700;
  sweep PID134840. Baseline plus three candidates, **13 VAL clips** (11
  natural and two noise), full length,8workers,300-frame GOP. Log h264-v2-val-sweep.log.
  These are unadopted candidate files in primary's presets/candidates/.
- Seven exact probes follow automatically. Do not rebuild the frozen search
  binary or start another heavy job while this queue runs. Full validation
  and natural/noise guards must be inspected before promoting any preset.

- Correction to earlier informal planning: main VAL is13 clips, not seven.
  The running script loads the complete split and derives expected coverage
  from it, so no clip was omitted. Natural classes: static3; bodycam, crowd,
  lowlight and pan2 each; plus two synthetic-noise clips.
- Separate reporting fix prepared/committed as02ea691 on overnight-front:
  filter class feasibility before computing nondominance, so infeasible
  dominators cannot hide valid front points. Seven tuning tests pass,
  including regression for hidden feasible points, ties, and unfinished
  trials. Hold this commit outside primary until the frozen queue ends.

### Isolated harness fixes during VAL (02:21 UTC)

- Active VAL continues unchanged; baseline and balanced13/13 curves finished,
  quality11/13, fast in progress. No conformance errors reported so far.
- overnight-speed-gate branch holds **5a05622** (gate every warm-up/timed/perf
  stream outside timing, verify warm-up recon and timed hash for nanocodec,
  actual payload rate enforcement, bounded decoder/recon scratch, filenames
  safe for candidate names) and **5fd80dd** (filter historical over-cap points
  before choosing a speed quantizer). **28 Python tests pass** on this branch.
- Tiny real smoke:64x64 synthetic,4frames,all3codecs,1warm-up+5timed each.
  All18 streams pass two standard decoders; all3 encoder recons match and
  subsequent bytes match the preflight. Timings discarded on this busy host.
  Artifact speed-gate-smoke.json. No long concurrent encode job was started.
- Hold these commits and front fix02ea691 outside primary until the queue
  ends. Combined suite should then contain29 tests. Native timing script's
  old `_timed` import corrected to the actual `_timed_run` helper; it remains
  prepared, not launched. All seven encoder patches remain unchanged.

### Full VAL complete; no tuning preset promoted (02:27 UTC)

All52 curves measured; all streams passed standard decoders and recon checks.
Every candidate has complete11-natural-clip comparison; every natural class
improves on both metrics. However **all three fail the predeclared clean-noise
nonregression guard**, so none becomes a built-in preset or default:

| Candidate | TRAIN P ratio | Full VAL PSNR BD | Full VAL VMAF-NEG BD | Noise blocker |
|---|---:|---:|---:|---|
| balanced51 | 0.87904 | −14.506% | −12.556% | high-noise best-measured PSNR −0.0356dB |
| quality95 | 1.00857 | −11.955% | −10.991% | peak PSNR/VMAF losses; low-noise400kbps PSNR−0.0418dB |
| fast52 | 0.85766 | −12.621% | −7.605% | peak losses; high-noise400kbps VMAF−0.4779 |

- Balanced improves every common200/400kbps noise comparison on both metrics;
  its sole guard failure is the small high-noise peak PSNR loss. This is the
  **best measured** peak, not a claim about all possible quantizers. Keep the
  original rejection; do not loosen thresholds after seeing VAL. Any future
  noise-aware tuning must use TRAIN noise clips and a new frozen protocol,
  not parameter adjustments selected on VAL. Optional measurement refinement
  would need the same fixed dense noise grid for baseline and all candidates.
- Candidate TOMLs retained with explicit failure/provenance comments for
  review, not registered in CLI PRESETS. JSON h264-v2-val-summary.json contains
  all class means and each noise comparison; log h264-v2-val-report.log.
- h264-v2-pareto.png shows all100 trials,48 class-feasible points, actual
  three-objective front and separate VAL rejection markers. Labels adjusted
  for readability. Do not confuse natural improvements with full guard pass.
- Automatic queue is now **bench-exact.py**: calibrated H264 and starting
  HEVC/AV1 cost QPs, then baseline and seven isolated builds/cost/parity probes.
  No other heavy job should start until it ends or fails.

### Isolated speed results and two follow-ups prepared (02:42 UTC)

- Legal baseline cost QPs (crowd/body): H26445/49; HEVC47/49; AV1228/241.
  Baseline P/key millions: H26449.34235/180.57719;
  HEVC95.77043/321.73797; AV192.11681/145.46807.
- exact-cost.json is authoritative. Zero shortcut: no useful host gain
  (+0.002/+0.026/+0.015% P for H264/HEVC/AV1), parity passed. Residual-slice
  SSE: AV1 **+0.970%** P, so reject this form; parity passed.
- Statistics reuse: HEVC−1.194%, AV1−1.166% P; default/subpel parity passed.
  Partition bound: HEVC−1.088%, AV1−1.169%; extended parity in progress.
  H264 is effectively unchanged (≈−0.026%). Reuse combination, original
  NEWMV bound and zero-transform still queued. Do not add isolated savings.
- Tiny unchanged-code cost drift (H264≈0.03%) likely reflects argument/scratch
  path lengths and allocation alignment. Treat such differences as neutral.
  Final combined comparison should use the **same executable symlink and
  cost-work path** for baseline/candidate to remove this avoidable variation,
  then verify actual wall time on quiet Jetson. Significant ≈1% effects exceed
  the observed drift, but repeated broad sweeps are not warranted.
- New **overnight-residual-fused**, base023eb9a: uncommitted/uncompiled,
  formatting/parsing passes. Adds Dsp::residual_sse with scalar reference and
  generic AVX2/NEON/SIMD128 implementations, computes residual+SSE in one pass
  without unused sum. AV1 calls it instead of residual then variance. Checkasm
  independently compares output/padding and SSE against existing scalar
  residual+variance; microbench compares both-call baseline and fused kernel.
  Patch residual-fused.patch, frozen source residual-fused-manifest.json.
  **Outside active queue.** bench-fused.py is prepared but NOT armed: requires
  old post PID gone/all7 parity passes, builds/checkasms host, gated costs at
  existing QPs, default/subpel byte parity, saves fused-cost.json. Full cross
  and integration checks still needed. Run serially after original queue.
- New **overnight-new-bound-tight**, base023eb9a: original NEWMV patch plus
  MvCdfs::nonzero_bits_lower_bound (minimum nonzero-joint bits + minimum
  component-sign bits). Any unoffered vector differs from stack0, so both are
  mandatory. Backend uses base+(mode+vector_bound), preserving actual cost's
  f32 addition grouping. Unit properties include adapted MV CDFs and broad
  nonzero differences; tests NOT RUN. Formatting/parsing passes. Patch and
  manifest new-bound-tight.patch / new-bound-tight-manifest.json. Outside
  current queue; no runner armed. Measure if original bound justifies it.
- Active heavy job remains post-h264-v2.py PID4130581 → bench-exact.py
  PID218657. No other heavy job was started. Do not compile these follow-ups
  or CfL until queue finishes/fails. Candidate source manifests unchanged.
- Remote light readiness: Python /usr/bin/python3, NumPy1.26.4; decoders are
  ldecod, **TAppDecoder** (not TAppDecoderStatic), aomdec/dav1d. Remote timing
  script still needs copying anew after accepted sources/builds are ready.

### Follow-ups and unused distortion audit (03:10 UTC)

- Fused runner session21350 finished0; DC runner61686 finished0; automatic
  waiter12140/PID385155 and tighter runnerPID454852 finished successfully.
- DC prototype base648eada: inverse_dct_dc_add computes normative constant
  using two cospi[32] multiplies, per-pass clamps/rounding and existing SIMD
  residual add. EOB1 dequantises only DC. Patch dc-inverse.patch and manifest.
  Numeric tests compare all supported ISAs against full scalar inverse for
  transform4..64, signed/large DC and clipping, preserving row padding.
- New RD-stats prototype base648eada, uncommitted: predicted SSE delayed until
  after nonzero quantisation; both SSEs computed only for inter Y with MV
  within residual_rd_max_mv, exactly matching old consumer eligibility.
  Zero/key/chroma/high-MV planes carry None. RD drop consumes Some and clears
  it when dropping residual. No new heuristic or parameter. Patch/manifest
  rd-stats.patch / rd-stats-manifest.json. Generic runner supports rd-stats,
  adds max-MV0/64 and rich-intra parity. Active session19592, no other job.
- If RD gating wins, test whether conditional residual/SSE fusion adds value
  before accepting a new DSP API; prefer omission of unused work over doing
  it faster. Never add isolated savings without measuring the combination.
- Source archive/native builds and CfL are still pending. The old exact queue
  completed safely; no default tuning change was adopted despite large
  natural-clip gains, because the original noise guard remains binding.
