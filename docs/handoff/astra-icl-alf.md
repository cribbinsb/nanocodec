# ICL VVC linear ALF, 2026-11-16

Selected runtime evidence: `aa62ce95b`, `feature/astra-avx512-encode`.
Control: `22d567b1c` (runtime `1d31dac92` plus the same benchmark harness).
Landed on `variance-integration` as `b2af94d71` (kernel `17d2e318a`,
final code/style `50d86b2f6`). Landing checks passed, followed by
**539/539 conformance streams**, bit-exact in all standard and own decoders
at that head. Native/SDE exactness, 297/297 all-codec identity cases and
the quiet Zen 5 pair also pass.

`vvc_alf/avx512.rs` extends the existing paired-tap AVX2 layout to thirty-two
word lanes. Four 128-bit groups carry four independent 4-pixel blocks per
unpack; the other unpack carries the intervening blocks. Twelve coefficient
broadcasts are reused across four output rows. Tap differences stay in
[-510,510], while products and accumulation widen to i32 (at most twelve
products of magnitude 128*510 plus rounding). Signed saturation before
adding the centre preserves the final byte clamp. Negative words are
zeroed before unsigned byte narrowing. Source windows read exactly the
thirty-two pixels plus the existing three-pixel reach on each side.

The remaining columns use the original AVX2 row kernel, with scalar tails
inherited from it. Classification, statistics and nonlinear/high-depth ALF
are unchanged. Both encoder reconstruction and the decoder use the shared
linear row dispatch. The global ICL/GFNI contract is unchanged. ALF's VVC
7x7 diamond arithmetic differs from the other codecs' loop filters; this
extends the existing shared VVC ALF family rather than adding a codec copy.

The focused timing flag reuses `bench_filters::bench_vvc_alf`, including
its original samples and timing helper. The new entrypoint is 2772 bytes
in the gate checkasm binary; all hot helpers inline. No hot intrinsic
closure outlines into a baseline wrapper.

Checks at `aa62ce95b`: strict all-target DSP/checkasm Clippy, six ALF unit
tests, and native AVX2/ICL plus SDE ICL/SPR, each **2,749,571** scalar
comparisons. Filter cases include short outputs, 16/32-lane boundaries,
AVX2/scalar tails, virtual-boundary row selection, coefficient and sample
extrema, shifts 7/10 and contract extremes 1/16. Production NEON and SIMD128
code is unchanged; this is x86 only.

Evidence: `~/nanocodec-data/work/astra-avx512-encode/remote-out/astra-avx512-encode/alf/`;
control in adjacent `alf-base/`; the whole-encode pair is in `zen5-alf/`.
It uses the same public CTC sources, 96 frames, sixteen rotated AB/BA rounds
and pinned child CPU-time helper as the forward-transform pair. The current
embedded presets (`1d31dac92`) are identical in both builds, including the
latest Veryfast and rate-control updates; no recipe overrides are used.


## Quiet Zen 5 result

Same 64x4 row benchmark: AVX2 **112.75 ns**, previous inherited ICL
**119.12 ns**, selected ICL **64.76 ns** (45.6% less time than previous ICL).
These quiet measurements supersede the exploratory shared Ice Lake timing.

| Codec / preset | CPU change | Paired timing 95% interval | Derived FPS gain |
|---|---:|---:|---:|
| VVC Default | -0.616% | [-0.837, -0.452]% | +0.620% |
| AV1 Default (control) | -0.318% | [-0.478, +0.136]% | +0.319% |
| AV1 Fast (control) | -0.075% | [-0.309, +0.304]% | +0.075% |
| AV1 Faster (control) | +0.219% | [-0.154, +0.570]% | -0.218% |
| AV1 Veryfast (control) | +0.206% | [-0.209, +0.708]% | -0.206% |
| VP9 Default (control) | -0.771% | [-0.945, -0.618]% | +0.777% |
| HEVC Default (control) | +0.043% | [-0.245, +0.351]% | -0.042% |
| H.264 Default (control) | +1.414% | [+0.953, +1.724]% | -1.394% |
| AV2 Default (control) | -0.170% | [-0.379, +0.116]% | +0.170% |

All codecs other than VVC are unchanged-kernel controls. AV1 results are
unresolved; no AV1 gain is attributed to ALF. Intervals describe timing
rounds on these three public clips, not a content-population estimate.
Every timed stream matches across builds and rounds. All nine rows,
including control losses, are recorded in `nceval.levers`.

The H.264 timing loss prompted an additional SDE ICL instruction-mix check:
12 frames of public FourPeople, QP43, Default, same command as the timing
pair, four frozen binaries. Output SHA256 is identical across all four.

| H.264 comparison | Before instructions | After instructions | Change |
|---|---:|---:|---:|
| Forward control f9df3c09f ->7a2e72dde | 555232458 | 555237757 | +0.000954% |
| ALF control 22d567b1c ->aa62ce95b | 555236691 | 555245692 | +0.001621% |

All reported hot encoder/DSP functions have identical self-instruction
counts. The largest difference is libc memcpy; other differences are tiny
startup/tail work. This rules out a comparable increase in executed H.264
instructions; it does not prove a cause for the native timing loss or make
that loss disappear. Binary layout/cache/branch effects remain possible.
Selection rests on the clearly faster exact ALF kernel and the resolved VVC
gain, not a claimed improvement of the control codecs. Full mixes and the
parsed counts are preserved in `remote-out/astra-avx512-encode/h264-mix/`.

The sixth C8a lease cost $0.03, verified terminated with its key and security
group deleted. Total for this brief: **$0.19**, below the $2 cap. No private
clips were uploaded; duplicate staging copies are removed after the run.
