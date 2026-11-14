# Release inverse baseline, 2026-11-14

Matching release rlibs linked successfully with fat LTO, one CGU, opt3 and
panic abort. No Cargo or full CLI build. Four deterministic fixtures matched
both scalar and dav1d before every timing process. Five alternating rounds,
200000 calls, reserved CPU14; Callgrind102-minus2; timing lock held6s.

| Case | Ours ns | dav1d ns | Ratio | Ours Ir | dav1d Ir |
|---|---:|---:|---:|---:|---:|
|32DCT DC|59.889|40.965|1.462|1258.38|647.23|
|32DCT full|502.626|302.668|1.661|7982.91|4506.54|
|16ADST DC|150.377|88.517|1.699|2665.55|1204.02|
|16ADST full|154.395|90.366|1.709|2660.89|1182.21|

Public API boundary and symmetric coefficient/pixel reset remain included.
These four cases establish a release per-call lead, not whole-decoder speed
or broad candidate correctness. Provenance hashes in manifest.json.

Emitted inverse32_sparse is24429 bytes and has1317 static vector operands
addressing rsp; ADST-capable16x16 table entry is12935 bytes with417. These
include all branches/fallbacks, so they are static code size/spill evidence,
NOT dynamic hot-path spill counts. Exact symbol disassembly is saved.

Prepared one source-only trial: initial ADST16 rotation pairs are immediately
consumed by their first butterfly, reducing rotated-output live ranges.
Narrow16 uses existing Rust intrinsics through its arithmetic methods;
rounding precedes each add/sub exactly as before. All row/column L1 guards,
clamped input loads, wide fallbacks and subsequent stages are unchanged.
A default lane hook retains scalar/clamped behavior. No assembly, no fixed
extent reroute. The source trial is unbuilt/unmeasured and must pass stage
and full-transform exactness before a performance claim. It may compile to
the same schedule; reject promptly if so.
# Rejected ADST16 initial-stage scheduling trial

The release baseline still exceeds dav1d:32DCT1.661x and16ADST1.709x;
see BASELINE.md. This bounded follow-up did not change production dispatch.

Mechanically extracted the original and candidate InverseLanes/Narrow16
methods, exact round_narrow16 helper, COSPI_12, and complete one_d::iadst16
with its dependencies into one package-local standalone source. Wrapper only
loads/stores sixteen i16 lanes per vector. Same rustc opt3/fatLTO/oneCGU/
panic-abort flags. No handwritten assembly. This isolates the entire1-D
ADST16 graph, not the2-D driver, guards or pixel addition.

4096 randomized batches (16 transforms per batch) match old/new exactly;
all lane input L1<=22400, inside existing23000 guard. This is a negative
screen, not production full-range correctness validation. The candidate's
full2-D path was intentionally not built or measured after this stage lost.

Seven alternating1M-call rounds, CPU14 and exclusive host lock2s:
baseline median46.932084ns versus candidate49.024364ns (+4.46%).
Callgrind1002-minus2:844.309 versus892.603 Ir (+5.72%). These include the
same standalone function call/load/store boundary.

Exact emitted stage symbols differ:2240 versus2376 bytes; static vector
stack references64 versus46. Reordering reduced stack traffic but added
instructions and worsened time. Reject; no broader validation/build justified.

Patch preserved as rejected-adst-start.patch; production source edits in the
private worktree restored tobbc9a4f6. Probe source and extract_stage.py remain
for provenance; extraction script requires reapplying that saved patch to
recreate the candidate. Binary and source hashes in stage-manifest.json.

Artifacts: `~/nanocodec-data/work/astra-av1-itx-release/` holds the baseline
manifest, results, source extractor, rejected patch, exact-symbol disassembly
and stage manifest. The largest measured absolute gap remains32DCT; the
ADST negative does not constitute a32DCT scheduling experiment.

## Guarded AVX2 32DCT half schedule: modest full-call improvement

A separate experiment completes the graph's independent odd half before the
even half, following dav1d's scheduling order. The generator checks every
`step`/`output` dependency through stages1–8 stays within its half; final
stage9 and every expression/clamp remain identical. Only AVX2 `Narrow16`
selects this generated variant. Existing input clamps, row/column L1 guards,
wide fallbacks and sparse graphs are unchanged. No assembly or fixed-extent
rerouting is introduced.

The mechanically extracted full1-D stage matches both original and scalar
for4096×16 transforms, including±22999 impulses at every position. Stage
instructions fall939.626→843.475 (−10.23%); stage timing was noisy and is not
used to claim the final gain.

Full API screen uses the frozen release baseline and a DSP-only release
candidate, both linked opt3/fatLTO/oneCGU/panic-abort against pinned dav1d.
Seven rotated200000-call rounds on reservedCPU14:

| Full public call | Baseline ns | Candidate ns | dav1d ns | Baseline Ir | Candidate Ir |
|---|---:|---:|---:|---:|---:|
|32DCT full|505.919|491.178|302.521|7983.72|7552.62|
|32DCT DC control|58.544|59.116|40.739|1259.10|1258.58|
|16ADST full control|149.841|149.665|88.878|2660.03|2659.31|

Full32DCT improves2.91% time and5.40% instructions, but remains1.624x dav1d.
DC timing is about1% worse with flat instructions; the DC arithmetic is
unchanged. No whole-decoder gain or parity is established. Candidate full
API matches scalar on256 cases, including signed22999/23000/23001 guard
boundaries and full i16 coefficient range;116 moderate-input cases also
match dav1d. All timed fixtures compare scalar and dav1d first.

Artifacts `work/astra-av1-itx-release/full-trial-*` retain the raw results,
manifest, patch and exact-symbol assembly. The candidate symbol shrinks
24429→22701 bytes with static stack-vector references1317→1114; these counts
include every branch and are not dynamic hot-path spill measurements.
The later generated x86-only cfg annotation changes no measured x86 body.
Generator regeneration after rustfmt is byte-identical. Strict native nc-dsp
and nc-checkasm all-target clippy passes, as does the signed guard-boundary
unit test and full AVX2 checkasm (2,407,752 cases). AArch64 and WASM SIMD128 strict all-target nc-dsp clippy also pass.
The trivial default hook is forced inline and directly calls the unchanged
generic graph; only AVX2 Narrow16 overrides it, and the specialized graph
is compiled only on x86. No non-AVX2 arithmetic or graph is changed.

### Whole release guard: exact, very small instruction savings

One fat-LTO release binary098ed879 switches function pointers only during
DSP construction. It freezes both original avx2_inverse.rs and
narrow_inverse.rs byte-for-byte; the baseline driver still directly invokes
the original graph. All affected encoder/decoder entries are switched,
including sparse32 and the16x32/32x16/32x64/64x32 rectangles. Independent
source audit passed. Benchmark selector and frozen modules never land.

| Decoder fixture | Baseline Ir | Candidate Ir | Change |
|---|---:|---:|---:|
|SVTp8 crowd720,150frames|3261028317|3260122045|−0.027791%|
|libaom good4 crowd720,40frames|1372045938|1372011447|−0.002514%|

Both full decoded outputs equal baseline and dav1d. AV1 Default/Fast on
lowlight_city_night, crowd_mot17_09 and bodycam_bc1 (13frames each,720p,
CBR600,buffer1s,keyperiod300) gives six identical stream/reconstruction/
own-decode triples. No other codec consumes the changed inverse graph.
The single six-round simultaneous swapped-core timing pass does not establish
a reliable whole-decoder gain; it was not repeated. These small whole results
do not change the remaining1.624x per-call gap to dav1d.

Build2m46s; no separate baseline build. Artifacts are in
`~/nanocodec-data/work/astra-av1-itx-whole/`, including raw results, selector
source manifest, caller audit and encoder-identity results. Binary SHA256:
`494332ff1ae5f8db89909c79144332df1ab54366f995c52af5a34449bf5d8fbe`.
Adopted by coordinator decision for the modest per-call and whole-instruction
improvements. The remaining1.624x reference gap and very small whole savings
are explicit limits; no whole-speed or parity claim.
