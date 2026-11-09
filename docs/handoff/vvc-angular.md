# VVC angular mode completeness and shared selection

Branch/worktree: `feature/h266-experimental`,
`~/nanocodec-data/worktrees/h266-experimental`. Main is untouched.
DSP commit `3d709574` was integrated as `410c3d8b`.

## Implemented

The emitted square-block subset now supports all 67 ordinary intra modes:
planar, DC, and directions 2–66. Encoder and decoder use the same shared DSP
entry point. Negative/positive slopes, cubic or Gaussian luma interpolation,
linear chroma interpolation, angular PDPC, integer-diagonal reference smoothing,
MPM wrapping and non-MPM truncated binary are covered. This does not implement
rectangular/wide-angle blocks, MIP, ISP, multiple reference lines, CCLM or
independent chroma selection at this milestone; the subsequent
[chroma extension](vvc-chroma.md) adds all ordinary independent chroma modes.

The DSP has independent scalar pixels and generic AVX2, NEON and SIMD128 lane
kernels. Contract and derivation details are in [vvc-angular-simd.md](vvc-angular-simd.md).
Reference availability/substitution stays codec-side. References are prepared
once for each plane and reused across every candidate, with separate raw and
smoothed edges. Source-neighbor partition estimates remain separate from
reconstructed-neighbor coding; candidate trials never mutate reconstruction.

## Shared mode selection

`nc_encoder::shortlist_intra` owns mandatory-mode retention, deduplication,
budgeting and stable proxy ranking. Codecs supply proxy costs; no codec
crate is imported by the shared engine. VVC retains planar/DC/horizontal/
vertical and scores every other direction using shared DSP SATD plus square-root
lambda times its actual MPM/non-MPM signalling estimate. It then compares
reconstructed YUV distortion and estimated coefficient/mode bits for the
shortlisted candidates, using shared transforms, quantization and SSE kernels.

The normal shared engine still owns partition planning, motion search and
intra-versus-inter decisions. The backend refines intra direction, as other
codecs do. Inter-frame intra admission still uses the existing shared DC gate;
this change does not claim joint inter/intra RD or replace the picture pipeline.

`vvc.angular_candidates` is a registered backend parameter, exposed by the CLI:

- `0`: retain the previous four core modes, without an angular proxy sweep.
- `8` (experimental default): core four plus eight ranked alternatives; all
  65 angular directions remain eligible for selection.
- `63`: exhaustive full RD over all 67 modes, bypassing unnecessary proxy work.

`vvc.planner_angular_candidates` separately controls source-based partition
estimates and defaults to `0`, retaining the previous four-mode planner.
The final leaf search still considers all directions. Set this planner budget
to 8 or 63 for angular-aware or exhaustive partition estimates. The initial
profile repeated angular search at every hypothetical tree node and incurred
much greater key analysis cost; separating planning from final leaf search
follows the shared engine's existing approximate-planning contract.

The shortlist avoids 67 full transform/RD evaluations per block and cannot
remove any of the old four candidates. For identical references and context
snapshots its winning estimated RD cost is therefore no worse than the old
four-mode search. It can miss a better angular mode outside the shortlist, and
future-reference effects mean this local guarantee is not a whole-stream
compression guarantee. No BD-rate/quality gain or tuned budget is claimed:
quality benchmarking remains deferred at the user's request. Instruction costs
are measured separately, not interpreted as quality-adjusted speed ratios.

## Validation

- Shared helper tests cover mandatory retention, duplicate candidates, stable
  proxy ties, zero budget and exhaustive bypass.
- MPM lists are checked over all 67×67 neighbor pairs; estimated signalling
  costs match binarization over representative neighbor combinations/all modes.
- A diagonal synthetic block selects a new angular mode with strictly lower
  estimated RD than core-only search; exhaustive RD is no worse than shortlisting.
- A forced-direction syntax gate rotates all 67 modes and neighbors through
  8/16/32 coding blocks, with 4/8/16 chroma, at QP 0 and 37. Six streams / 402
  pictures match encoder reconstruction, own decoder, FFmpeg and VVdeC. These
  tests do not depend on the encoder choosing rare directions naturally.
- Normal engine-selected conformance retains its 73 streams / 662 pictures.
- Budget 0/8/63 roundtrips cover cropped geometry, keys and inter frames;
  invalid budgets fail config validation.

Host DSP quick CI and 696,647 checkasm cases pass on each of AVX2, direct
WASM SIMD128 and native Jetson NEON. Cross-target clippy also passes. Native
Jetson ran git archive `3d709574` in isolated source/target directories with
nice 19 and two jobs. Evidence: `work/h266/angular-validation.txt`,
`angular-cross.log`, `angular-wasm.log`, `angular-native-neon.log`.
Integrated quick CI, the final 73-stream external conformance suite, and
aarch64/WASM all-target clippy passed. Logs: `angular-integrated-ci.log`,
`angular-final-conformance.log`, `angular-integrated-cross.log`.

## Instruction-only diagnostic

The shared full-gated probe on `static_chirla_s000c3_360p`, 640x360/QP48,
records these counts (one key, and key-subtracted mean of two P frames):

| Search configuration | Key instructions | Estimated P instructions |
| --- | ---: | ---: |
| Core four, prepared references | 658,094,027 | 61,835,518.5 |
| Angular budget 8 at every planner node and final leaf | 3,896,358,194 | 62,579,960 |
| Final default: planner budget 0, leaf angular budget 8 | 1,574,410,930 | 62,276,573.5 |

The core-four configuration keeps the preceding scan-optimized bitstream and
reconstruction hashes exactly. The expanded search changes decisions and
reconstruction; equal QP is not a matched-quality comparison. The default
P cost is about 0.7% above core-only in this short static case; key cost is
higher because it evaluates many more predictions. No timing or compression
improvement is inferred. The planner budget separation avoids repeating full
angular analysis at every hypothetical node while retaining all directions
in actual leaf selection.

Results/metadata/hashes are under `work/h266/instructions-angular-{core,default,final}/`.
Here `default` is the initial all-node experiment, not the final settings;
`final` is the committed default. The probe accepts repeatable `--param`
arguments to reproduce budgets. These are diagnostics, not tuned presets.

Run the forced gate (compressed temporary files only; raw pixels stay in memory):

```sh
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/h266-experimental"
export NC_VVDEC="$HOME/nanocodec-data/work/h266/vvdec/bin/release-static/vvdecapp"
cargo test -p nc-vvc --lib all_directions_match_standard_decoders -- --ignored
```

Logs: `work/h266/angular-{forced,codec-unit,codec-clippy,engine-conformance}.log`.
