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
