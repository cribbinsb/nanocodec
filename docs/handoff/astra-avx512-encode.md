# ICL encoder kernels, 2026-11-16

Branch: `feature/astra-avx512-encode`, based on `8f50771cb` before landing.
Selected transform evidence head: `7a2e72dde`; landed on
`variance-integration` as `1d31dac92`, including the subsequent owner preset
and rate-control updates. One Codex conversation, no subagents.
Evidence: `~/nanocodec-data/work/astra-avx512-encode/`.

## Selected forward family

`txfm/avx512_forward.rs` implements 32 signed-word lanes over the existing
`ForwardLanes` libaom graph, without copying the butterflies. AV1/VP9 full32
uses paired multiply-adds, Q15 equal-weight rotations and a register
transpose. Low16-square transposes only its retained 16x32 rectangle using
two existing sixteen-word transposes; rows reuse the AVX2 word adapter.
The existing outward-rounded range proof admits rows only when their L1
norm is at most 32000. Exceptional rows use the original dword graph in
cold helpers, without recomputing columns. Bounded entries retain exact
zero decisions, untouched output on false and unsigned limits above 65535.
Entrypoints are installed directly, avoiding jump-only dispatch wrappers.

HEVC/VVC staged32 shares the same word graph, its existing 181 scaling and
exact DC. Sixteen staged rows retain their natural sixteen-word layout,
followed by the existing sixteen-dword AVX-512 columns. Original 16-point
transforms, inverse/64-point entries, the shared SIMD facade, exact HEVC
matrix lines and intra kernels are retained. The global ICL/GFNI contract
and all other ISA tiers remain. No preset or encoder policy changes.

The layout reference is SVT-AV1 v4.3.0. This source carries BSD-2-Clause
and the AOM patent license, both preserved under
`docs/licenses/svt-av1-forward/` and recorded in `THIRD_PARTY.md`.

## Checks

At `7a2e72dde`, strict all-target Clippy passes for DSP/checkasm. Native
AVX2 and ICL, SDE `-icl` and `-spr` each pass **2,749,090** scalar
comparisons. Cases include signed extrema, misaligned/strided blocks,
thresholds straddling the narrow guard and unsigned saturation boundary,
and untouched output on false. Both transpose-coordinate tests and three
graph/range tests pass. Haswell emulation passed the AVX2 fallback before
the final removals; AVX2 arithmetic is unchanged. NEON/SIMD128 production
code is unchanged: this is an x86-only extension.

The final frozen release pair passes **297/297 preset_identity cases**, all
six codecs. Every timed stream also hashes identically across builds and
rounds. Post-landing conformance passed **538/538 streams**, all standard
and own decoders, at `1d31dac92` (shared verified-streams receipt).

## Native Zen 5 ns/call

Same samples and timer as the full checkasm suite, through
`--bench-encoder-wide`; quiet C8a, one pinned process. Control runtime
`8f50771cb` plus benchmark-only commit `f9df3c09f`; candidate `7a2e72dde`.

| Kernel | AVX2 | Previous ICL | Selected ICL |
|---|---:|---:|---:|
| Full32 column output | 431.05 | 193.77 | 130.28 |
| Full32 raster output | 413.05 | 216.42 | 144.78 |
| Full32 bounded | 452.16 | 216.15 | 140.78 |
| Low16-square32 column output | 261.35 | 133.13 | 113.88 |
| Low16-square32 raster output | 256.52 | 141.33 | 118.26 |
| HEVC/VVC staged32 rows | 2937.11 | 2018.01 | 1861.15 |
| HEVC/VVC staged32 both axes | 3027.04 | 2094.52 | 1887.37 |

## Whole-encode pair

Results: `zen5-word32/{raw.jsonl,summary-with-ci.json,metadata.json}` under
the evidence root. All trials and the selected bundle are recorded in
`nceval.levers` (repo and machine ledgers).

| Codec / preset | CPU change | Paired timing 95% interval | Derived FPS gain |
|---|---:|---:|---:|
| AV1 Default | -1.386% | [-1.510, -1.183]% | +1.406% |
| AV1 Fast | -1.469% | [-1.601, -1.260]% | +1.490% |
| AV1 Faster | +0.021% | [-0.280, +0.297]% | -0.021% |
| AV1 Veryfast | +0.147% | [-0.483, +0.515]% | -0.147% |
| VP9 Default | -4.111% | [-4.345, -3.994]% | +4.287% |
| HEVC Default | -1.280% | [-1.396, -1.034]% | +1.297% |
| VVC Default | -2.606% | [-2.722, -2.493]% | +2.675% |
| H.264 Default (control) | +0.970% | [+0.758, +1.140]% | -0.961% |
| AV2 Default (control) | -0.530% | [-0.652, -0.400]% | +0.532% |

H.264 and AV2 do not call the changed kernels. Their measured changes are
reported as controls; the H.264 loss is unexplained, not discarded as noise.
Unchanged-kernel timing can shift with linked code layout. This run does
not establish that mechanism, nor demonstrate a benefit for every codec or
preset. Faster and Veryfast have no resolved improvement.

Method: identical remote release toolchain/profile; public FourPeople,
KristenAndSara and Johnny 720p sources, 96 frames, CQP, key period 300.
Child user+system CPU time comes from the chart harness's
`pinned_cpu_ms_per_frame` (`wait4`): child core 1, parent core 0,
16 rotated AB/BA rounds after discarded warm-up. QPs: H264 43, HEVC 46,
VVC 44, AV1/VP9 214, AV2 176. Preset layer policies are preserved. Bootstrap
intervals describe timing variability conditional on these three clips,
not a population estimate over other content. No private clips uploaded.

Veryfast changed while frozen builds were being tested. Both receive the
six layer-field overrides from `895c29551`; old embedded TOML plus those
fields was mechanically checked against that TOML. Overrides and recipe
are preserved. Integration subsequently changed Veryfast again
(`92ec16fe3`) and rate control (`3652eedf8`); the table measures the frozen
recipe, not those later changes. Post-landing canonical verification uses
the current presets.

Five completed C8a leases cost **$0.16**, below the approved $2 cap. Each
instance was verified terminated, and its key/security group deleted. One
failed pre-launch attempt cost $0 and cleaned its access resources. Its
cause was a manually reformatted shared ledger footer; the manual audit
was preserved as a note and the SDK's closed-row counter format restored
under its lock. No running-box costs were silently added or removed.

## Rejected trials and implementation lessons

`zen5/` retains the initial full-transform/VNNI and intra trial. Wide intra
increased AV1 CPU time (Default +0.53%, Fast +0.24%, Faster +0.66%) and was
reverted. Dense HEVC dependent VNNI was 8-10% slower in native microbenchmarks
and restored to independent paired multiply/adds.

`zen5-selected/`, `zen5-compact/` and `zen5-full-only/` preserve the mixed
16-point/full32/low32 trials. Faster lost 0.50%, 0.86%, 1.02% CPU; the last
two also lost 0.71%, 0.98% on Veryfast. Restoring the original pruned graph
alone did not remove those losses. Do not attribute them solely to the
pruned kernel. The selected `7a2e72dde` restores original 16-point kernels
and the SIMD facade, installs direct 32-point pointers, and handles the
retained rectangle without transposing discarded frequencies.

Cold wide helpers reduced packed entrypoint sizes about 25%. An early
`array::map` closure lost the ISA wrapper's target features and outlined
48 intrinsic calls; explicit loops removed them. All abandoned results
remain trial verdicts in the lever ledger; do not land early trial commits
in isolation.

## Other brief priorities

H.264 ME uses the shared analysis search. `pixel/avx512.rs::install` already
overrides grid, grid_x4 and even-row 16x16 scan entries; narrow shapes that
previously lost retain AVX2. No SAD dispatch changes were needed.

VVC linear ALF now has a separately measured 32-word ICL row; see
`astra-icl-alf.md` for its +0.62% VVC throughput and unchanged-kernel control
results. Its six-codec identity and expanded native/SDE checks pass.
H.264/HEVC/VVC deblock is untouched. Single-edge deblock APIs
expose at most 16 byte lines or 8 word lines; useful widening needs batching
independent edges with dependency/order checks. The latest user steering prioritises AV1 speed; these landings address
forward transforms and linear ALF, not the deblock batching/API work.


An SDE ICL control check after ALF timing found no comparable increase in
H.264 executed work: 555232458 ->555237757 instructions (+0.000954%) for
control f9df3c09f versus selected forward 7a2e72dde, 12 public FourPeople
frames, identical streams. Reported hot encoder/DSP self-counts match.
This limits the diagnosis; the native H.264 timing loss remains in the
ledger. Full counts and ALF's corresponding control check: `astra-icl-alf.md`.

The separate ALF landing `b2af94d71`, including these transforms and current
owner updates, passed **539/539** post-landing conformance streams in every
standard and own decoder. See `astra-icl-alf.md` for the ALF evidence.
