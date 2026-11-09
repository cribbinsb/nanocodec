# Independent VVC chroma modes

Implemented on `feature/h266-experimental` in its isolated worktree; main remains untouched.

The backend now refines chroma after luma selection. It compares derived mode
with all four explicit candidates (planar, vertical, horizontal and DC, replacing
any duplicate of luma with direction 66). U and V share the selected direction,
as required by the supported single-tree 4:2:0 subset. CCLM remains disabled.
Encoder and decoder share bounded chroma binarization, checked against BSD VVenC.

The shared engine still owns partitions, motion, intra/inter admission and rate
control. Candidate deduplication uses `nc_encoder::with_neighbours`; predictions,
DCT-II, quantization, reconstruction and SSE use shared DSP with existing
AVX2/NEON/SIMD128 dispatch. References are prepared once per plane. There is no
new picture pipeline or duplicate arithmetic kernel.

All five candidates receive reconstructed chroma SSE plus estimated mode,
chroma-CBF and coefficient bits. Derived mode wins ties. This is a chroma-only
refinement after the existing luma search, not exhaustive joint luma/chroma RD;
partition estimates still use derived chroma. CABAC costs use a snapshot and
remain estimates rather than exact final encoded lengths.

Registered parameter `vvc.chroma_search` defaults to 1; 0 restores derived-only
selection. The decoder needs no parameter to interpret either stream. No
compression-efficiency or timing improvement is claimed without matched-quality
measurements, which remain deferred at the user's request.

Validation includes a synthetic case selecting horizontal chroma while luma is
vertical, candidate uniqueness for every luma mode, and cropped key/P roundtrips
with search enabled and disabled. The forced syntax gate now combines all 67
luma directions with all five chroma choices at three block sizes and two QPs:
six streams / 2,010 independently decodable pictures. All match encoder
reconstruction, our decoder, FFmpeg and VVdeC. The normal engine suite also
passes: 73 streams / 662 pictures. Together: 79 streams / 2,672 pictures.

Required `tools/ci/check.sh --quick` passes, including host SIMD checkasm.
aarch64 and WASM SIMD128 all-target clippy pass. No new SIMD arithmetic was
introduced by this extension; native NEON and WASM execution coverage for the
underlying angular kernels is recorded in `vvc-angular-simd.md`.
A new seeded fuzz run and instruction probe were deferred when the user asked
to stop feature work and prepare the branch for integration. Prior fuzz and
instruction evidence remains historical, not validation of this extension.

Logs under `~/nanocodec-data/work/h266/`: `chroma-forced.log`,
`chroma-conformance.log`, `chroma-ci.log`, `chroma-cross.log`.

## Integration handoff

User requested stopping feature work and handing this branch to another agent
for integration. Worktree: `~/nanocodec-data/worktrees/h266-experimental`;
branch: `feature/h266-experimental`. The branch starts after `8497d16e` and
contains the entire VVC implementation, not just the latest chroma changes.
Angular selection is committed as `2ad01f09`; the following chroma commit is
the final feature checkpoint. Main and the integration checkout were untouched.

Follow `docs/PROCEDURES.md`: integration must use `tools/dev/land.sh`, with
an isolated target and checks after rebasing. Shared-engine exports, CLI codec
registration, manifests and status documentation are likely overlap points with
other agents. Do not cherry-pick the SIMD subagent's original commits again:
they are already included on this branch.

Next implementation priorities are richer merge lists and shared-engine
intra/inter costing. Current P frames have one merge candidate, two AMVP
predictors, quarter-pixel luma motion, skip/residual coding and intra fallback.
Affine, AMVR, MMVD, geometric prediction, multiple reference selection and MTT
remain absent. No work on those tools is included in this checkpoint.

