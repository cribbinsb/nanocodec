# VP9 handoff

> Removed 2026-12-03 (dormant-parameter clean-up, `docs/handoff/uniform-settings.md`):
> `vp9.high_precision_qindex` (1/8-sample vectors stay under random decisions only),
> `vp9.filter_sharpness` and `vp9.chroma_delta_q_coarse` (with `_start` / `_end`; AV2's
> ramp stays). Mentions below are history.

Updated 2026-11-09 (decoder conformance: VP9 decoder agent, branch
`vp9-dec`). Owner: the VP9 quality agent (worktree
`~/nanocodec-data/worktrees/vp9-quality`, branch `vp9-quality`).
The objective is in `docs/STATUS.md`: VP9 BD-rate about equal to our own
HEVC (`nanocodec-hevc`), CPU like HEVC's bar.

## RD partition search (2026-11-21, `rd-vp9`)

The engine's RD partition search (`planner.rd_split`, `nc-encoder/src/rd_split.rs`; HEVC Slow
-7.8 % fixed QP, docs/handoff/hevc.md "RD partition search") now runs on VP9:
`Vp9Backend` sets `NODE_TRIALS` and implements the node-trial hooks in
`backend/node_trial.rs`, a stack of snapshots as HEVC's and VVC's. A snapshot of a node
holds everything coding its blocks changes that a later stage reads: the reconstruction
of the node in all three planes; its mode-info cells (loop filter, segment map, vector
prediction, skip / reference / filter contexts); the above/left entropy contexts, copied
whole (`EntropyContexts::copy_from`: coefficient nonzero flags and partition contexts);
the frame's symbol counts (`Counts::copy_from`: forward coefficient updates at
`end_frame`, backward adaptation at `commit_frame`); the tile recording, as a mark
(`TileRecorder::mark`; a kept coding also keeps its bits and the segment-id statistics
that give the frame's segment-tree probabilities, `RecordedRun`); and the block
quantizers' segment assignments (`SegmentQuantizers`). The cached reference vectors are
dropped on every snapshot and restore. Price: SSE of the three planes over the node,
chroma at the residual RD's weight (`distortion_weight`, factored out of `block_sse`),
plus the frame λ times the bits recorded since the trial began at the probabilities they
were coded with (segment ids at the tree probabilities of the ids written so far).
`last_cu_skipped`: an inter block without residual on `NEARESTMV` / `NEARMV` / `ZEROMV`.

Checks: `preset_identity` 306/306 (the search is off in every preset);
`landing_conformance --codecs vp9 --param planner.rd_split=1` 223/223 bit-exact in every
decoder at every VP9 preset. Test: `roundtrip::rd_split_streams_reconstruct_exactly_and_differ`
(74x42 and 200x136: partial superblocks and a size that is not whole 8x8 units; AQ
segments; the skip segment; 8x8 inter blocks; on and off differ; coding every frame twice
changes nothing).

x86 callgrind P instructions (`nceval.fixedqp cost`): against VP9 Slow, `rd` +90.9 %,
with 8x8 inter blocks (`planner.inter_min_log2` 3) +145.2 %, no deeper split
(`rd_split_deeper` 0) +47.9 %; against the Default, `rd` +97.3 %, with 8x8 +154.0 %.
Fixed QP (`nceval.fixedqp ab`, draw fixedqp-2026-11-21 quick, 24 clips, cloud-scored), J
against the preset: Slow `rd` -6.5 % [-7.1, -6.0], **`rd8` -7.7 % [-8.4, -7.1]** (PSNR -9.4,
VMAF v1 -7.0, MS-SSIM -8.4), `rd_d0` -3.0 % [-3.4, -2.6]; Default `rd` -6.8 % [-7.3, -6.3],
`rd8` -7.9 % [-8.5, -7.3], `rd_d0` -3.1 % [-3.7, -2.6]. The Default's adoption rule
(J + 0.1 dCPU% < 0) fails at every arm (`rd` +2.9, `rd8` +7.5), so the Default keeps it off.
Jetson cycles of `rd8` on Slow (`tools/dev/jperf.py`, 13-frame 720p encode at qindex 180,
key included, 2 rounds): crowd_mot17_09 +59.6 %, static_chirla_s000c3 +118.0 % (geometric
mean +86.5 %). Stage 1 (`nceval.quick`, L1 24 clips CBR single-point): J -9.09 %
[-9.95, -8.19] CONTINUE, worst class static -7.05 %; probe (6 clips, long window) -8.70 %,
key pulse -0.01 dB (worst clip +0.43). `static_recovery` passes with the Slow change.
**Shipped in VP9 Slow** (`planner.rd_split` 1, `planner.inter_min_log2` 3; `nceval.train`
against 7910373e0, draw 2026-11-21, k 0): L3 J -8.79 % [-9.40, -8.20] n 108 BETTER,
final-check (34 clips, 600 f, keys every 10 s) J -8.76 % [-9.37, -7.85] BETTER, no guard
tripped (periodic-key pulse included). The Default is not changed (see the rule above).

## State: VP9 runs on the shared engine

`Vp9Backend` (crates/nc-vp9) is an ordinary `CodecBackend` (no
`OWN_PICTURE_PIPELINE`). The engine supplies partition planning, motion
estimation, mode decision, rate control, QP cadence and scene detection;
the backend writes VP9 syntax.

| Area | Module | Notes |
| --- | --- | --- |
| Engine callbacks | `backend.rs` | partition, mode bits, mv candidates, intra_leaf_cost, encode_block (TX and residual RD), filter, headers |
| Decoder | `decoder/` (`stream.rs` re-exports) | full Profile 0, bit-exact on all 303 libvpx vectors; see "Decoder conformance" |
| Headers | `header.rs` | uncompressed + compressed header (coefficient updates), writer and parser |
| Probabilities | `probs.rs`, `subexp.rs`, `recorder.rs` | frame context, counts, backward adaptation; forward coefficient updates; the tile is recorded and written after them |
| Reference vectors | `mvref.rs` | libvpx `find_mv_refs`, previous-frame vectors |
| Contexts | `contexts.rs` | coefficient, partition, skip, intra/inter, single-ref, tx-size, key-frame mode contexts |
| Tokens | `coeff.rs` | every transform size and scan; writer, reader and bit cost share one emitter |
| Transforms | `transform.rs`, `hybrid.rs`, nc-dsp `vp9_txfm.rs` (+ generated `vp9_txfm/adst.rs`) | 4x4 DCT/ADST/WHT; 8/16/32 DCT and 8/16 ADST; forward DCT on the AV1 SIMD kernels |
| Prediction | `intra_pred.rs`, `inter_pred.rs`, `recon.rs`, nc-dsp `vp9_mc.rs` | all ten intra modes (libvpx above-right rule); 8-tap regular inter with VP9's vector clamp |
| Loop filter | `loopfilter.rs`, nc-dsp `vp9_deblock.rs` | masks of libvpx `vp9_filter_block_plane_non420`; filter4/8/16 kernels in nc-dsp |
| Stress | `stress.rs` | `debug.random_decisions`: filter level, inter-mode representation, intra modes, residual drop |
| Tables | `tables.rs` | generated: `tools/codegen/gen_vp9_tables.py` |

Coded subset (encoder; the decoder takes profile 0 and 2 streams, not yet 1 and 3): Profile 0, 8-bit 4:2:0, any even size
up to 4096 (the header carries it; decoding walks whole 8x8 units, inter
prediction replicates the visible edge, the output is cropped), one tile,
backward adaptation into context 0 with previous-frame vectors (error
resilient frames for temporal layers and LTR recovery: see below), forward coefficient
updates (nodes 0/1), 64x64 superblocks with NONE/SPLIT partitions to 8x8,
`TX_MODE_SELECT` (4x4 WHT when lossless), all ten intra modes in key and inter
frames, LAST-only inter prediction with NEAREST/NEAR/ZERO/NEW, the four
interpolation filters (per frame or switchable per block), optional 1/8
vectors, segmentation (explicit or temporally predicted map, per-segment
filter levels), skip, one frame loop-filter level from the quantizer
(libvpx `LPF_PICK_FROM_Q`, key frames 4 lower), optional chroma delta-q.

Encoder decisions beyond the engine's: key-frame partitions by
`intra_leaf_cost` (transform RD of a DC leaf); intra modes by first-TX
prediction SSE + mode bits; transform size per block by RD (inter: down two
sizes, skipped when the largest codes nothing; intra: down two sizes);
inter residual dropped when skipping costs less; deadzone quantization
(1/3 intra and inter chroma, 1/6 inter luma). Parameters (all registered):
`vp9.lambda_per_step_squared` 0.09, `vp9.keyframe_step_permille` 240,
`vp9.chroma_delta_q` -8, `vp9.chroma_rounding` 2 (nearest),
`vp9.filter_level_scale` 1, `vp9.residual_rd` 1, `vp9.inter_tx_depth` 2,
`vp9.intra_tx_depth` 2, `vp9.coef_updates` 1, `vp9.chroma_sse_weight` 4,
`vp9.interp_filter` 3 (switchable per block), `vp9.tx_search_min_levels` 0,
engine motion overrides as AV1 (DEFAULT_PARAMS: sub-pel margins 1, integer probe, cheap-vector refinement; J_real -1.4%), `vp9.high_precision_qindex` 0 (1/8 vectors
off: mixed quality, +30-70% encode time), `vp9.leaf_cost_transform_domain` 1.

Temporal layers and LTR recovery: every inter frame of a layered stream, and
any frame whose reference is not the previous frame, is error resilient
(default probabilities, no previous-frame vectors, no adaptation). This is
normative, not a choice: decoders derive `use_prev_frame_mvs` from
error_resilient, size, intra_only, show_frame and key alone
(vp9_decodeframe.c), so a frame decoded after a dropped upper-layer frame
would take candidate vectors from a different frame than the encoder; and
error resilience resets every frame context (`vp9_setup_past_independence`),
so per-layer `frame_context_idx` cannot keep adaptation across it (WebRTC
also runs VP9 layers error resilient). Cost vs flat (60 frames, PSNR-Y BD):
crowd +9.0% (TL2) / +8.6% (TL3), pan +8.1% / +8.1%, static +3.3% / +4.4%.
Layers are used only when asked for (`--temporal-layers`, default 1; the
adaptive rule reads only layered configurations), so default streams do not
pay it.

Every stream checked decodes bit-exactly in vpxdec 1.16.0, FFmpeg's
native VP9 decoder and our decoder; `tools/ci/syntax_stress.py --codecs
vp9` passes. Tests: `crates/nc-vp9/tests/roundtrip.rs` and unit tests.

## Decoder conformance

The decoder (`crates/nc-vp9/src/decoder/`) decodes VP9 profile 0 and 2
streams (8-, 10- and 12-bit 4:2:0), not just ours (no known gap in those
profiles, but only 2 high-bit-depth vectors and no official suite): all 305 libvpx v1.16.0
vectors of those profiles (303 `vp90-2-*`, `vp92-2-20-10bit-yuv420`,
`vp92-2-20-12bit-yuv420`) decode MD5-identical to vpxdec (native AVX2; the
8-bit ones also as the WASM SIMD128 build under Node). Deeper streams are
described in `docs/handoff/high-bit-depth.md`; profiles 1 and 3
(`vp91/93`: 4:4:4, 4:2:2, 4:4:0) are out of scope and rejected.

Run it on the generic conformance harness (suite `vp9-libvpx`): fetch once
with `tools/dev/conformance_fetch.py --suite vp9-libvpx` (the vectors and
`.md5` files named in `tools/conformance/vp9_manifest.txt`, SHA-1 checked,
into `~/nanocodec-data/conformance/vp9/streams/<name>/`, WebM rewrapped as
IVF by `tools/conformance/webm_to_ivf.py`), then
`NANOCODEC=<target>/release/nanocodec tools/ci/vp9_conformance.sh [--only
NAME,...]` (under a minute at 4 jobs). The manifest
`tools/ci/vp9_conformance_libvpx.json` (rebuilt by
`tools/dev/conformance_manifest.py --suite vp9-libvpx --profiles "Profile
0,Profile 2" --max-bit-depth 12 --chroma 4:2:0`) holds vpxdec's output MD5,
whole and per picture, from a vpxdec built with high bit depth
(`tools/anchors/build_anchors.sh vpxhbd`); 241 of them also agree with
libvpx's shipped `.md5` files and FFmpeg (the other 64 change picture size,
which those checks cannot split). Do not use `ffmpeg -c copy` to make the
IVFs: it drops the leading packets of streams that start with an intra-only
frame (`vp90-2-16-intra-only`).

Gap audit (2026-11-09, before the rewrite): the subset decoder rejected all
303 vectors (301 at the colour-space check, libvpx writes `CS_UNKNOWN`; the
others on a hidden frame and on an IVF header with zero size). What the
vectors use, from their uncompressed headers, and what the rewrite added:

| Feature | Vectors | Where |
| --- | ---: | --- |
| loop-filter ref/mode deltas | 303 | `header.rs`, `loopfilter.rs` `Levels` |
| LAST/GOLDEN/ALTREF in distinct slots, sign bias | 302 | `modes.rs` reference contexts, `mvref.rs` |
| rectangular and sub-8x8 partitions (per-4x4 modes and vectors) | nearly all | `frame.rs`, `modes.rs`, `mvref.rs` `append_sub8x8_mv` |
| sizes not a multiple of 8 / odd sizes | 130 / 7 | `recon.rs` intra frame-edge rules, `DecodedFrame` |
| frame size changes / scaled references | 64 / 28 | `recon.rs` `Scale`, nc-dsp `vp9_convolve_scaled` |
| hidden frames, superframes | 37 / 38 | `mod.rs` `decode_packet` |
| compound prediction | 33 | `modes.rs`, `recon.rs` averaging |
| error resilient / frame-parallel (no adaptation) | 33 / 26 | `mod.rs` |
| frame context index 1-3, `reset_frame_context` | 33 / 1 | `mod.rs` `starting_contexts` |
| segmentation: map update, temporal prediction, alt-Q, skip, ref | 32 / 31 / 28 / 3 | `modes.rs`, `header.rs` |
| tile columns / tile rows | 30 / 3 | `frame.rs` `decode_tiles` |
| lossless (WHT) | 5 | `header.rs` `Quantizer::lossless` |
| show-existing frame | 4 | `mod.rs` |
| intra-only frames | 1 | `header.rs`, `mod.rs` |
| separate luma-DC / chroma-DC / chroma-AC deltas | 1 | `recon.rs` `steps` |
| frames wider than 16384 (`vp90-2-13-largescaling`, 20400x120) | 1 | nc-common plane limit 65536 per side, area capped |
| IVF header with zero size (`vp90-2-22-svc_*`) | 1 | nc-cli IVF reader |

libvpx behaviours that are normative in practice (all needed by vectors):
inter blocks of 8x8 or more without coefficients count as skipped for later
contexts and the loop filter; `vp9_setup_past_independence` zeroes the
sign biases of error-resilient frames; intra-only frames with
`reset_frame_context` 0/1 decode from saved context 0, not defaults;
`cm->intra_only` survives key frames (previous-frame vectors); the scaled
prediction phase uses the luma block position plus the plane offset
(`vp9_scale_mv(mi_x + x)`); intra edges replicate beyond the 8-aligned
width, references beyond the visible (crop) size; forward-updated
probabilities that a frame does not adapt are kept.

Speed on our own streams (crowd_mot17_09 and pan_jaad_0117, 720p, 150
frames; output bit-identical to the old decoder and vpxdec), callgrind
instructions against the subset decoder it replaced (with 8aaaaa76's
shared references and token cache): crowd 4.56G -> 4.27G (-6.3%), pan
4.88G -> 4.62G (-5.3%). The new decoder reuses a released reference
picture for the next frame (no per-frame zeroed allocation) and records
loop-filter units as blocks decode. CPU time on the loaded machine (min of
5): native and WASM SIMD128 (Node) at parity with the old decoder.

Node 22 segfaults in GC during WASI `fd_read` on 4K streams (both old and
new modules); run with `--no-turbo-fast-api-calls`.

Remaining profile (crowd): loop-filter mask building and edge dispatch
~13%, coefficient reading ~10%, dequantize + inverse of every coefficient
of a block ~9%, the zeroed output copy per shown frame. Fuzzing: 10 min
seeded with the vectors (5006 runs, 4-packet inputs), no findings; inputs
with 4K frames make it slow (8 exec/s), so seed smaller vectors for
longer runs.

## Decoder speed against vpxdec (vp9-dec-parity, 2026-11-13)

**Yardstick.** Run `tools/dev/vp9_dec_yardstick.py --bin <profiling build> [--stages]`. It measures x86 callgrind
instructions on a single thread, checks our output against vpxdec's MD5 (piped), and caches vpxdec's profiles.
With `--stages` it prints the excess per decode stage.

**Streams** (150 frames unless noted), in `~/nanocodec-data/work/vp9-dec-parity/streams`:
- ours: crowd 720p 600k and 1080p 3M;
- our SVC L2T1 / L2T3 720p 1M (`--codec vp9 --preset medium --scalability ...`);
- vpxenc `--rt --cpu-used=8` 720p 1M;
- vpxenc good `--cpu-used=4` 1080p 3M (hidden alt-ref frames);
- the scaled-reference vector `vp90-2-21-resize_inter_1920x1080_7_1-2` (10 frames).

**Jetson.** `work/vp9-dec-parity/jetson/{build,measure}.sh`:
- `build.sh TAG COMMIT` builds a commit on the board from `git archive` (extracted with `tar -m`: with archive
  mtimes, cargo reused the previous build);
- `measure.sh TAG...` checks identity and runs `tools/dev/jperf.py` on core 3, with vpxdec behind a one-line `exec`
  wrapper.

**WASM.** `work/vp9-dec-parity/wasm/{build,wir}.sh` build the relaxed-SIMD module (one target directory per worktree:
a shared one gave a stale module) and count node instructions.

Ours ÷ vpxdec, all measured. Every row is MD5-identical to vpxdec on both machines, and 303/303 vectors pass.

| Stream | x86 Ir before | x86 Ir after | Jetson cycles before | Jetson cycles after |
|---|---:|---:|---:|---:|
| ours 720p | 1.245 | 1.163 | 1.224 | 1.218 |
| ours 1080p | 1.287 | 1.224 | 1.167 | 1.170 |
| ours SVC L2T1 720p | 1.977 | 1.117 | 1.477 | 1.192 |
| ours SVC L2T3 720p | 2.082 | 1.116 | 1.493 | 1.177 |
| vpxenc rt 720p | 1.311 | 1.248 | 1.273 | 1.277 |
| vpxenc good 1080p | 1.354 | 1.271 | 1.140 | 1.137 |
| resize_inter 1080p | 1.612 | 1.430 | 1.337 | 1.290 |

"Before" is adb57e6e. "After" is 80a0111a: x86 at that commit, Jetson at 159804aa, which is the same decoder code.
WASM: decoded output is identical. Node instructions (relaxed module, including compilation) fell 2.9 % on ours
720p and 30 % on SVC L2T1.

**What landed:**
1. **Loop-filter masks (74c06c6c).** libvpx's per-superblock bit masks (`vp9_build_mask`, `vp9_adjust_mask`) replace
   the per-unit records and keys.
2. **Edge-class runs (6a2d749c).** Within a line of edges, each width class and then the internal edges
   run as bit runs of one level.
3. **Scaled prediction (88d12899).** `Dsp::vp9_convolve_scaled_into` in nc-dsp `vp9_mc_scaled.rs`:
   - a half-size step becomes two interleaved unscaled passes on the SIMD rows;
   - any vertical step becomes one unscaled row per output row;
   - the caller keeps the scratch (the scalar oracle zeroed 8.6 KiB per call);
   - windows are read in place;
   - checkasm has a `check_vp9_scaled` case.
4. **Fused 4x4 inverse + add (6b740c88).** Scalar on every ISA, with libvpx's DC-only shortcut.
5. **Inter references resolved once per block (d7f0cb4c).**
6. **Block samples by one offset check (80a0111a).** `Plane::samples_at(_mut)` replaces a view per plane or
   transform block.

**Jetson caveat.** On the Jetson, items 4 and 5 cost about +0.3 to +0.8 % cycles on single-layer streams, although
they removed instructions. Item 6 won it back. Net single-layer cycles are within ±0.4 % of the start; the SVC gain
is the large one.

**Tried and not kept** (x86 callgrind, vpxenc rt 720p):
- `tree::read` on a local reader copy: +0.3 %.
- The per-plane prediction out of line: +0.9 %. The block decoder's spills stayed.
- `predict_unscaled` out of line: +0.1 to +0.2 % on x86. Jetson cycles were within the board's noise (±0.7 % across
  two sessions).

**Round 2 (Jetson first).** All decodes are like for like: ours `--discard 1` (new: decode and write nothing)
against `vpxdec --noblit`.

Landed:
- **68cf3efd** (with `--discard`): whole unscaled blocks take one prediction per plane and reference. Jetson cycles
  −0.9 to −1.7 %; x86 −1.7 to −2.2 %.
- **270b535e**: tree reads inlined at their call sites, and short context runs as fixed-size stores (no `memset`
  call). x86 −1.1 %; Jetson ±0.3 %.

Tried and dropped on Jetson cycles:
- **NEON 4-wide row pairs** (two 4-wide rows per vector): ±0.3 %. Instructions were unchanged too: 4x4 chroma
  predictions are rare.
- **Loop filter through `vp9_loop_filter_line`**, one call per edge line: +2 to +3 %.
- **Constant-size dispatch for 8x8 / 4x4 MC:** instructions −0.5 to −1.7 %, cycles ±0.5 % (+0.8 % on ours 1080p).

**Jetson profile.** Tool: `tools/dev/pcsample.py record OUT -- BIN ARGS` (an `--interval` before `--` broke the
command line). Read with a measurement build that has the stage functions out of line (worktree
`vp9-dec-parity-meas`, d46bd483).

vpxenc rt 720p, ours 1.198G cycles against libvpx 0.965G, excess per stage:

| Stage | Excess (cycles) |
|---|---:|
| loop-filter kernels | +57M |
| MC kernels | +45M |
| mode info (134M vs 110M) | +24M |
| partition and block entry | +20M |
| loop-filter driver | +25M |
| store_block (29M vs set_offsets + build_mask 30M) | about level |
| inter setup (41M vs 50M) | below libvpx |
| tokens | about level |

On vpxenc good 1080p, the loop-filter kernels are +111M and MC +73M (libvpx uses its sdot 2-D horizontal pass).

**Evidence that control code does not move the Jetson.** We run 1.30–1.34x libvpx's instructions on the Jetson but
only 1.12–1.24x its cycles. Three changes cut instructions by 0.5–2 % and moved cycles by less than ±0.5 %:
- tree inlining;
- constant-size MC dispatch;
- (earlier) the fused 4x4 inverse.

The Jetson gap is in the SIMD kernels: loop filter (routed to Astra) and the MC filter passes.

**Round 3 (x86 and WASM first, Jetson as a guard).** Two steps in a row gained under 1 %, so control-code work
stopped here. Both were dropped:
- **Candidate blocks worked out once per block** for the mode context and every reference's MV search: x86 +1.2 to
  +1.6 %. libvpx's lazy scan stops after one or two candidates, so the eager array costs more.
- **Intra prediction straight into the picture** (strided `vp9_intra_predict_into`, no packed copy):
  - x86 ±0.06 %;
  - WASM +0.3 %;
  - Jetson −0.3 to −0.7 %.

  Most of `predict_intra`'s 580 instructions per call are edge gathering and the kernel, not the copy.

x86 stage split (measurement build with stages out of line, vpxenc good 1080p), ours against libvpx inclusive:

| Stage | Ours | libvpx |
|---|---:|---:|
| `read_mode_info` | 767M | 581M |
| `find_mv_refs` | 123M | 70M |
| intra prediction | 164M | 62M |

Everything else in the block decode is within a few tens of M per stage.

### Close-out (2026-11-13): ours ÷ vpxdec, like for like

Neither decoder writes output (`--discard 1` / `--noblit`). Build 270b535e on x86 and the Jetson. Everything is
measured. All outputs are identical to vpxdec, and 303/303 vectors pass.

| Stream | x86 instructions, 270b535e | Jetson cycles, 270b535e | Jetson cycles, f15d9cd5 development rerun |
|---|---:|---:|---:|
| ours 720p 600k | 1.123 | 1.188 | 1.093 |
| ours 1080p 3M | 1.185 | 1.149 | 1.080 |
| ours SVC L2T1 / L2T3 720p | 1.079 / 1.081 | 1.157 / 1.146 | 1.073 / 1.065 |
| vpxenc rt 720p | 1.198 | 1.242 | 1.144 |
| vpxenc good 1080p | 1.229 | 1.129 | 1.077 |
| resize_inter 1080p | 1.405 | 1.259 | 1.153 |

**Jetson development rerun (2026-11-13).** The new column uses
`tools/dev/vp9_dec_yardstick.py --mode perf`, frozen CLI `h3` stamped
`f15d9cd5` (profiling profile per retained build.sh; no full source manifest),
and vpxdec 1.16.0. All seven I420 MD5 checks pass before timing. Five serial
alternating rounds run under the exclusive Jetson lock on core 3; ratios use
each decoder's minimum cycles, with per-binary spread at most 0.67%.
This is a **development measurement, not a verified whole-commit binary or
production/chart publication**. VP9 decoder and filter sources match verified
`bd8d2b18`; the full binary commit is not covered by that verified-head marker.
CLI/common changes were audited, with unchanged VP9 parsing and decode flags;
startup and whole-binary layout differences remain possible. X86 figures
remain historical. The old values in each table are preserved as recorded,
including their small SVC/good/resize discrepancies between documents.
See [the rerun report](astra-vp9-jetson-yardstick.md) for medians, counters and provenance.

At the start (adb57e6e, with output) x86 was 1.25–1.35 (SVC 1.98–2.08) and the Jetson 1.14–1.27 (SVC 1.48–1.49).

WASM decode, ms per frame: `bench-runner.mjs`, best of 3 interleaved rounds on timing core 14, node, start ->
now, for the relaxed / plain SIMD128 modules.

| Stream | Relaxed | Plain SIMD128 |
|---|---|---|
| ours 720p | 2.397 -> 2.275 (−5.1 %) | 2.420 -> 2.324 (−4.0 %) |
| vpxenc rt 720p | 3.402 -> 3.254 (−4.4 %) | 3.537 -> 3.351 (−5.3 %) |
| SVC L2T1 | 4.511 -> 3.399 (−24.7 %) | 4.487 -> 3.362 (−25.1 %) |
| vpxenc good 1080p | 14.07 -> 12.89 (−8.4 %) | 13.89 -> 13.37 (−3.7 %) |

The I420 output is identical to the start's.

**Kernel status after the rerun.** The paired loop filter landed through
`241ec1a1`; both four-row MC trials were rejected. The current unscaled
cycle gap is 1.065–1.144× vpxdec, and resize is 1.153×. This comparison
against historical measurements does not isolate the loop-filter's causal
effect. The remaining MC performance gap is unresolved; the measured trials
remain closed. This rerun closes the outstanding ARM measurement request.

On x86, what remains is per-call control code in mode info, MV search and intra edges, with no single hot spot.

**Loop-filter driver runs from masks (2026-11-14).** Gate A (Jetson cycles:u, head 5dd01a46) showed our filter
kernels cheaper than libvpx's but the driver (`FilterContext::plane`, 4.2–7.0 % of a decode) 1.0–1.95 % of the
decode dearer than libvpx's (`filter_selectively_vert_row2` / `_horiz`, `vp9_build_mask`, `_ss00` / `_ss11`). The
run walk compared levels unit by unit through a runtime-direction closure. Now each superblock gets "same level as
the previous unit" masks (bytewise zero test on the packed level rows, transposed for vertical lines) and a run is
`trailing_ones` of `edge bits & same level`; `plane` is monomorphised on direction and subsampling. libvpx's
two-row / pair walk itself was not copied: its 16-line dual calls would split our longer single-level runs (up to
64 lines per call) into more kernel calls. Decoded output unchanged (vpxdec MD5s, 303/303 vectors). Jetson cycles
(min of 5 interleaved rounds, `jperf.py`): ours 1080p −2.75 %, vpxenc good 1080p −2.05 %, ours 720p −3.40 %; x86
callgrind instructions −3.70 %, −2.89 %, −4.49 %.

**Remaining gap on x86** (instructions, vpxenc good 1080p, excess over libvpx in M):
- block decode control, including the inlined inter setup: +370;
- mode info and MV prediction: +390;
- MC kernels: +440 (per call on small blocks);
- tokens: +150;
- loop-filter driver: +120.

Our loop-filter and inverse kernels already use fewer instructions than libvpx's on x86.

## Measurements

Browser demo scene (web/scene.js rendered in Chromium, 640x360, 15 fps,
CBR 300 kb/s / 600 peak / 1 s buffer, 150 frames, 30 s key interval), mean
PSNR-Y over every 15th frame at equal bytes:

| Encoder | Bytes | PSNR-Y |
| --- | ---: | ---: |
| old picture-owning VP9 | 377,852 | 29.0 dB |
| engine VP9 | 373,345 | 36.9 dB |
| nanocodec HEVC | 371,150 | 39.2 dB |

The old encoder's gap was structural: no RD skip check (quantized-zero blocks
skipped regardless of distortion, so errors accumulated on moving thin
lines), nearest-integer quantization, 8x8/16x16 blocks only, no intra blocks
in inter frames, and no probability adaptation. Drift and rate control were
ruled out (vpxdec matched; the controller met its target at qindex 218-255).

Staged TRAIN screens (proxy-4, 60 frames; candidate vs previous step):

| Step | PSNR-YUV BD | VMAF v1 BD | instructions (8 frames 720p crowd) |
| --- | ---: | ---: | ---: |
| 8-tap regular vs bilinear | -8.30% | -13.87% | +16.6% (scalar kernel) |
| backward adaptation + previous-frame vectors | -14.91% | -15.52% | +2.4% |

Demo scene with both: 38.5 dB PSNR-Y (HEVC 39.2). Stress hooks
(`stress.rs`, `debug.random_decisions`): random filter level, inter-mode
representation, residual drop; `tools/ci/syntax_stress.py --codecs vp9`
(flat structure, including 1884-wide) passes.

Later steps, on crowd 360p (30 frames) unless noted:

| Step | Effect |
| --- | --- |
| TX_MODE_SELECT, inter down one size | -2.4% bytes, +0.47 dB |
| inter down two sizes | -0.8% bytes, +0.27 dB more |
| intra TX search (key every 10) | -3.4% bytes, +0.11 dB |
| residual RD | -5.3% bytes, -0.17 dB |
| inter chroma intra deadzone | +1.0% bytes, +0.65 dB chroma |
| chroma nearest rounding (chroma_rounding 2) | crowd q219: +0.5% bytes, VMAF 52.6 -> 56.0; airport q200: +2.1% bytes, VMAF 69.1 -> 71.5, chroma +0.5 dB |
| forward coefficient updates | -0.1% (-0.3% with a key every 5) |
| key-frame planning | -6% key bytes, +0.1-0.36 dB |
| chroma_delta_q -8 (proxy-6 TRAIN screen, BETTER) | -1.7% PSNR-YUV, -1.0% VMAF BD |
| chroma_delta_q -15 (proxy-4 TRAIN screen, BETTER vs 0) | -3.4% PSNR-YUV, -3.6% VMAF BD |
| chroma_sse_weight 4 (crowd x2 + bodycam_airport, 60 f) | -2.5% PSNR-YUV, -1.3% VMAF BD (airport -4.5% / -1.9%) |
| chroma_delta_q -15 on bodycam (3 clips, 150 f) | airport +14.8% bits at matched QP, +10.3% PSNR-YUV BD: reverted to -8 |

Demo scene at 300 kb/s, VP9 vs HEVC at equal bytes: PSNR-Y 38.25 vs
38.28 dB, U/V 46.4/45.8 vs 47.5/46.9. Spot checks at 720p (lowlight,
bodycam) put VP9 luma at or above HEVC and chroma 0.3-0.6 dB either side.
5-clip VAL vs HEVC (150 frames, 2d53651, chroma_delta_q 0): +9.7% PSNR-YUV,
+32.5% VMAF BD (bodycam +22/+35, crowd +23/+79, lowlight +15/+35, pan
+19/+26, static -31/-12); before TX select it was +42% / +45%.

CPU (callgrind, 8 frames 720p crowd at qindex 200): 6.13G -> 2.85G after
buffer reuse, in-place MC, exact quantizer shortcuts and the AV1 SIMD
forward DCT; 3.42G with the transform searches; 3.83G with ten intra modes
and the chroma work; 3.33G after exact search savings (best-trial reuse,
allocation-free tree paths, per-frame mode costs, SIMD SSE). Key frame
1.62G -> 1.32G (DC-only inverse, coefficient-domain planner error). The
deblocking, interpolation and inverse-transform kernels are now SIMD on
AVX2 / NEON / SIMD128 (Astra: about -25% more on x86).

Jetson (core 3, crowd_mot17_09 150 frames, rate-matched vp9 q230 / hevc
q47, native builds): VP9 was 1.86x HEVC at 644e8c1 and is 1.55x at 33fc7bc
(3.84 s vs 2.48 s). Exact cuts since then: inter scratch and per-frame
vector costs, batched loop-filter runs, dispatched quantizer and intra
kernels, edge-window row slices, luma reused from the filter choice, chroma
kept across transform-size trials, and residual-RD SSEs through
`Dsp::variance`. The quantizer's all-zero pre-scan stays: removing it saved
5.7% x86 callgrind instructions (mostly the zero fill's rep stores) but cost
+2.3% Jetson CPU (afaa553, reverted).

At 20d0133 (HEVC itself sped up meanwhile) VP9 is 3.78 s vs HEVC 2.47 s
(1.53x) before the inter dead-zone pair (rounding 1/4 + `shave_gap` 8,
adopted at Default's k 0.1 for J_real -0.5%) and 4.09 s (1.65x) with it.

Jetson CPU of existing speed params at the same QP (crowd, 150 frames):
`inter_tx_depth` 0 -14.8%, `tx_search_min_levels` 4 -11.6%,
`inter_tx_depth` 1 -5.3%, `intra_tx_depth` 1 -2.3%, `intra_mode_search` 1
-1.2%.

A greedy level RDO (cheap trellis: each level steps toward zero in its own
context, then trailing ±1 levels dropped on whole-block token bits, at 0.5x
the mode lambda) lost on J_real proxy-4: +1.8% (PSNR-YUV +8.5%, VMAF
+14.8%, NEG and MS-SSIM -2.1%; pan and static quality_low guards tripped),
although fixed-QP crowd showed -3.1% bytes for -0.003 dB. Not landed.

J_real screens of the speed params (Jetson dCPU): `tx_search_min_levels`
4 (-11.6%) and 2 (-7.8%) are AMBIGUOUS at proxy-6 (J -6.2% / -4.3%, BD
+1.0/+0.5% and +0.5/+0.2%) with the VMAF-NEG worst-clip guard tripped
(+3.85 / +2.75); `inter_tx_depth` 0 is WORSE (BD +6.7%). All stay off.

Pan at low rates (2026-11-09): VP9 and AV1 trailed HEVC by 0.6-0.8 dB in
P frames on `pan_bdd_00cef86b` at 250 kbps because the planner split where
one block pays (64x64: VP9 2%, AV1 3%, HEVC 28% of the area). Partition
probabilities next to split neighbours make 64x64 NONE cost about 6 bits,
and the planner charged no per-leaf mode signalling against the children.
`CodecBackend::planner_leaf_bits` (VP9: skip, intra/inter, LAST and the
cheapest inter mode averaged over contexts, plus a switchable filter
symbol) fixed it: J_real -4.4% (2ff8b8b). The same estimate for AV1 (from its
CDFs) lost at proxy-4: J +1.5%, worse on all four clips (crowd +3%, crowd
guard), so AV1 and AV2 keep 0. Pricing the planner from
default probabilities or capping symbol bits did not help. A VP9 first-key
guess of 0.04 bits/pixel (HEVC-like key sizes) was WORSE: pan -5%, crowd
+4% (guard).

Forward mode/vector probability updates: upper bound 0.01-0.64% of bytes
(the best possible update of every mode and vector model, header cost
ignored), so they were dropped.

## Fast preset and the CPU gap (2026-11-09)

Stage profile, VP9 Fast vs HEVC Fast at ce871c4 (x86 callgrind, crowd 720p,
30 frames, q230 / QP 47, M instructions per P frame / per key frame): P
69.5 vs 33.3 (2.09x), key 736 vs 255 (2.9x). Shared stages match (motion
analysis 7.9 / 7.9, inter planning 2.5 / 2.7, mode decision 6.5 / 6.1); the
gap is block coding (42.3 vs 11.2: residual coding and transform-size
trials 24.8 vs 6.7, inter prediction with the switchable filter's three luma
predictions 6.1 vs 1.7, rate estimation and copies), the loop filter (5.5 vs
deblock + SAO 2.6) and key frames (transform-domain planner 311 vs 0,
key residual coding 214 vs 43).

Searches HEVC Fast skips but whose removal costs VP9 too much quality
(J_real TRAIN proxy-4 vs VP9 Fast, k 0.6): inter_tx_depth 0 (crowd/pan
+10%), intra_tx_depth 0 (static +11.7%), key planner by variance only (pan
+4.3/+7.1%), spread gate 2+ and the cheaper sub-pel gates in Default.
Exact cuts landed since: dispatched largest-magnitude pre-scan, no zero
fill for empty blocks, plane-aware trial save/restore, inter prediction
written once, loop-filter unit lists on the stack, bounded 16/32 forward.

vp9.partial_forward (on in VP9 Fast only): Jetson -3.9%; x86 shows +1.5%
in callgrind, almost all of it the low kernel zero-filling the other ~768
coefficients of each 32x32 block (rep stores counted per byte; about +0.3%
real). Low-priority follow-up: a low-kernel contract that writes only the
kept 16x16 into a caller buffer whose high part stays zero; it matters for
WASM encode, where memset is not free.

Fast close-out (040bb80): ratios above (STATUS "VP9 presets"). Fast levers
screened alone at k 0.6 against VP9 Fast: adopted tx_search_min_levels 4
(full TRAIN BETTER, J -4.9%); rejected a fixed regular filter (crowd/pan
guards), inter_tx_depth 1 on top of min_levels 4 (overlaps: -1.6% Jetson,
-0.15% x86), intra_tx_depth 0 (static +11.7%), key planner by variance (pan
guard), and the filter choice on a centred 16x16 sample (x86 -2.5%, Jetson
-0.2%, quality +0.9%). No exact shared pass exists for the switchable filter
trials (each filter has its own taps in both passes).

## VP9 vs our HEVC (2026-11-09, 7f6308f, HEVC with its trellis)

J_real board: J -0.2% full / -1.3% low, so VP9 is about equal to our HEVC on
average (bodycam -6.3%, static -8.3%, pan -0.5%), but it fails the crowd
(+5.7 / +4.0%) and lowlight (+8.2 / +5.0%) class guards, with VMAF v1
+15-21% and MS-SSIM +8-16% there. Page:
reports/realboard-2026-11-09-1352.md.

Diagnosis at matched rate (300 kbps, 90 frames, one key): VP9 P frames trail
HEVC by about 0.27 dB on crowd_pp22_027 and lowlight_pp22_004 and are
visibly smoother (mean Laplacian of the reconstruction 3.05 vs 4.06 on
crowd, source 4.2). No VP9 decision knob moves P frames by more than about
0.08 dB or restores the detail: loop-filter level and sharpness, planner
leaf bits / lambda / parent bias (64x64 share 63% -> 39% changes nothing),
8x8 inter blocks, shaving, rounding, mode lambda, residual RD, and the
engine psy term (0.5, 1). The gap is the format: HEVC's within-frame CABAC
adaptation (VP9 probabilities are fixed per frame), SAO edge/band offsets
after deblocking, and RD inter transform trees, plus HEVC's trellis share
(the VP9 trellis, 69ef77a: TRAIN quality -1.3%, crowd -2.1%, lowlight -2.0%,
narrows but does not close the gap). VP9's first
key is about 30% larger than HEVC's at the same rate, but it lands on the
codec-independent key budget (as AV1's does); HEVC's first-frame guess
undershoots it (RC agent), and smaller VP9 crowd keys lost before. Not
decision tuning.

## VMAF gap to our HEVC (vp9-quality, 2026-11-12)

VAL board (realboard-2026-11-11-1156): VP9 Default vs our HEVC J_real
+3.1% (full +3.6%), PSNR-YUV -4.6%, VMAF v1 +14.1%, MS-SSIM +1.2%; crowd
+7.5%, lowlight +6.6%, bodycam +4.7%. Tools in
`~/nanocodec-data/work/vp9-quality/`: `l1.sh BIN TAG PARAM...` (pool
screen, `LEVEL=3` for all levels), `clips.py RESULT.json` (per-class
deltas), `longgop.py` (one key, per-third PSNR-Y / YUV / chroma), `feat.sh BIN
CODEC CLIP KBPS FRAMES TAG [args]` (quick-set clip, CBR, the reconstruction
streamed through a FIFO into libvmaf with the 3d0h model and its features;
JSON only) and `attr.py A.json B.json` (evaluates the 3d0h SVR per frame and
swaps one feature at a time from B into A).

Attribution of the VMAF v1 gap (CBR, 90 frames, VP9 vs HEVC Default at
equal rate; points of VMAF v1 recovered by swapping in HEVC's feature):

| clip | VMAF v1 VP9 / HEVC | speed_chroma_uv | cambi | adm3 |
|---|---|---|---|---|
| crowd_mot17_09 300k | 56.1 / 59.2 | +2.98 (10.0 vs 6.5) | +0.32 | -0.15 |
| pan_jaad_0117 300k | 39.4 / 44.1 | +3.46 (16.1 vs 11.5) | +0.78 | +0.49 |
| bodycam_airport 600k | 90.2 / 91.1 | -0.14 | +1.21 (9.6 vs 7.7) | -0.21 |
| lowlight_pp22_004 300k | 82.2 / 82.0 | -0.23 | +0.65 | -0.65 |

So the gap is VMAF v1's chroma feature (a spatial SpEED entropy of U/V)
and banding (CAMBI), not luma detail (adm3 equal). Causes found:

- Chroma step: HEVC codes chroma about 2.5x finer at QP 47 (Table 8-10
  plus offset -3); VP9's `delta_q_uv` stops at -15 qindex (about 1.25x).
  On crowd the VP9 chroma feature rises over the P frames (6 -> 14, HEVC
  5 -> 8). `vp9.chroma_delta_q` -15 everywhere: TRAIN J -0.5% (pan and
  static gain, MS-SSIM pays everywhere), pool L1 -0.1%.
- The loop filter: on pan, filter level 0 takes the chroma feature from
  16.1 to 12.4 and CAMBI from 3.1 to 1.8 (VMAF v1 +3); any level above 0
  (even 13) acts like 63, because the flat filters ignore the level
  (smooth-area steps become 1-code staircases that CAMBI counts as
  banding). VP9 has one level for all planes, and filter off is J +5.0% at
  L1 (every class worse), so it stays on. Key frames already carry the
  banding (pan CAMBI frame 0: 2.7 vs HEVC 1.6).
- Not the cause (crowd probes): the switchable filter (regular only, smooth
  only), residual RD off, chroma SSE weight 1 / 8, sharpness 4 / 7, filter
  scale 0.1-0.6 (L1 +0.3% at 0.6), luma DC delta -15 (no CAMBI change on
  bodycam, worse on pan; not kept).

Adopted: AV2's error-gap chroma offset (`vp9.chroma_delta_gap_slope` 3,
pivot 10 dB; shared code now in `nc_encoder::chroma_offset`), J_real L3
BETTER -0.84% [-1.13, -0.59] (n 127), every term better; long GOP (900 f,
one key, CBR 400) luma unchanged per third, chroma crowd -0.2 dB, pan
+0.1..+0.3 dB, no drift. Screened and not
adopted (pool L1, 2026-11-12 draw): coarse-quantizer ramp
(`vp9.chroma_delta_q_coarse` -7, 150..210) +0.05%, adaptive chroma weight
(`vp9.chroma_weight_adapt` 0.67) -0.29% alone and +0.13% on top of the gap
offset, gap slope 2 / 4 -0.80 / -1.12%, pivot 8 / 12 -1.03 / -0.83%;
transform-size searches weighing chroma as the residual drop does -0.30%
alone, +0.06% on top of the gap offset (code dropped). On top of the gap
offset (L1): chroma_delta_q -10 / -6 and the coarse ramp -5 add nothing;
`vp9.lambda_per_step_squared` 0.12 -0.37% and 0.14 -0.36%, but +3.4% (crowd)
/ +7.7% (pan) x86 instructions at CBR 400 (rate control lands at finer
quantizers), so not taken at Default's CPU; inter rounding 1/3 -0.18%, with
lambda 0.105 and sharpness 2 -0.59% at +4.9% instructions (not taken).

VAL board after (0c30e391, realboard-2026-11-12-2303) vs the same build
without the gap offset (realboard-2026-11-12-2302), both against today's
HEVC: J full +4.0% -> +3.3%, J low +4.2% -> +3.6%; PSNR-YUV -4.6% -> -5.9%,
VMAF v1 +15.1% -> +15.3%, MS-SSIM +1.5% -> +0.4%; crowd +8.5%, lowlight
+6.2%, pan +1.6%, bodycam +0.5%, static -0.4%. What remains is VMAF v1's
chroma feature and CAMBI, which the format bounds (chroma delta range, one
loop-filter level for all planes); next candidates: key-frame banding
(pan CAMBI already 2.7 vs 1.6 on frame 0: TM/smooth-gradient intra choice),
and a J-aware loop-filter decision per frame or segment.

Both tried (2026-11-13, code not kept): a smooth segment (blocks whose every
8x8 luma variance per sample is below a threshold) with `SEG_LVL_ALT_LF`
level 0 and/or a finer `SEG_LVL_ALT_Q`. Probes (90 f): filter off in smooth
blocks moves CAMBI a little (pan 3.12 -> 2.75, bodycam 9.59 -> 9.22) but not
VMAF v1 (pan -0.3..0, bodycam +0.2, crowd -0.1..-1.3); the +3 VMAF of
whole-frame filter-off on pan comes from chroma texture in busy areas, not
from smooth ones. Finer key-frame quantizer on smooth blocks does not lower
key CAMBI (pan frame 0 2.65 -> 2.63..2.94). Pool L1: filter off in smooth
blocks WORSE (+1.28% at variance 2, +1.71% at 8, full ladder; bodycam
guards); key-only delta -20 / -40 at variance 16 -0.28% / -0.16% on the
2026-11-12 draw and +0.36% (-20) on 2026-11-13; with key filter off +0.45%.
So neither banding nor the loop filter is reachable through segments at
this map cost; HEVC's advantage there is SAO band offsets and intra
smoothing, which VP9 does not have.

## Next steps

1. Cheaper 1/8-pel search (best quarter-sample candidate's nearest eighth
   positions, or a SAD gate) and a J_real screen of the qindex threshold.
2. Inter transform-size search cost (see the Jetson numbers above): screen
   `tx_search_min_levels` / `inter_tx_depth` on J_real with dCPU.
3. Per-block QP: the engine's block-QP map clustered onto up to eight
   segment `SEG_LVL_ALT_Q` deltas.
4. The bodycam P-frame efficiency gap to HEVC/AV1 (airport).
5. With AV2 ported, delete `OWN_PICTURE_PIPELINE` and add a tools/ci check
   that every backend uses the engine's block path.
6. Defaults that were adopted on VMAF v1 or on PSNR plus VMAF v1, and that
   still need a J_real screen. Re-check list from 2026-11-09; HEVC and AV1
   results are in their handoffs.
   - `vp9.chroma_rounding` 2 → 0: it was chosen for VMAF's chroma feature.
     The vmafneg-recheck screen was interrupted before a stage finished.
   - `vp9.chroma_sse_weight` 4 → 1: not run.
   - `vp9.chroma_delta_q` −8 → 0: the vp9-quality agent's J_real queue
     covers it.
   The HEVC and AV1 chroma screens point the same way. Finer chroma buys
   PSNR-YUV, and NEG / MS-SSIM / PSNR-Y pay for it. So expect neutral
   results, and judge them on J_real, not on VMAF v1.

## Gotchas

- Coefficient contexts reset per superblock row (left) and frame (above);
  inter blocks with all-zero coefficients count as skipped afterwards (libvpx
  `decode_block`), which both skip contexts and the loop filter read.
- The 32x32 dequantizer halves (`dq_shift`); levels are capped so that the
  16-bit dequantized value never overflows.
- Partition syntax at the frame edge: SPLIT versus HORZ/VERT is one bit with
  `probs[1]` / `probs[2]`; 8x8 nodes always code the full tree.

## Crowd VMAF diagnosis (2026-11-08)

crowd_pp22_051 at matched rate (VP9 q219 123 kb/s, HEVC q47 124 kb/s at
8ca06ee, chroma offset -3): equal luma PSNR (31.2), VMAF 50.5 vs 61.4.
VMAF v1 (3d0h) features: speed_chroma_uv 18.4 vs 10.3, adm3 0.875 vs
0.891, cambi 0.79 vs 0.63. Swapping planes between the decodes (against
HEVC at -6) put about two thirds of the gap in chroma. Per frame, the key
frame already trails (VMAF 80 vs 84, chroma 8.4 vs 5.3) and the gap grows
over the P frames. Probes: deblocking off cuts the chroma feature to 14.3
but costs luma (BD +18% PSNR, -2.7% VMAF); no deblocking on zero-motion
blocks changes little; residual_rd 0 and HEVC SAO off are neutral for
VMAF; lambda 0.07 helps crowd (-1.8% PSNR, -3.2% VMAF). Candidates left:
chroma-aware RD in the
transform searches, lambda.

## Inter block-plane token setup (Astra, 2026-11-13)

Prepared inter-plane scan/bands, dequantization, probability/count pointers and
geometry once outside the transform loop (`e839c5dd`, compiler boundaries in
`8abf0e15`). The existing `coeff::read` remains compatible for intra. Bool-reader
state still commits per transform; above/left context writes retain their order
and clipped-edge behavior. Reconstruction views are constructed only for nonzero
EOBs, through the existing shared reconstruction/DSP path.

Fresh matched x86 Callgrind on 150 crowd720 frames: 2,326,737,170 →
2,293,933,843 instructions (**−1.41%**). The first setup-only version regressed
1.18%; keeping `read_prepared` inline inside an outlined `reconstruct_inter_plane`
was necessary. Do not remove those boundaries without remeasurement. Function
self costs include inlined token arithmetic, so they are not setup-only costs.
No wall-clock, Jetson or WASM gain is claimed from this measurement.

Strict nc-vp9 all-target clippy passes; existing 34 unit + 10 roundtrip tests
passed before the boundary-only annotations. Final binary passed **303/303**
official conformance vectors and the crowd streamed MD5 oracle. Frozen binary
SHA256: `23471d33aa371f5b23222f3f02cef8c521e33f064dc97de736595491241ddd22`.
Evidence: `~/nanocodec-data/work/vp9-token-plane/REPORT.md`; baseline evidence in
`~/nanocodec-data/work/vp9-token-baseline/REPORT.md`.


## Astra decoder handoff to vp9-dec-parity — 2026-11-13

No VP9 decoder change remains in flight. Inter block-plane token setup landed
in `aaf6b6b0`, with 240/240 landing streams and 303/303 official VP9 vectors
passing. The final source trial was `8abf0e15`: prepared scan/dequant/context
setup per inter plane, while `read_prepared` stays inline and the enclosing
plane reconstruction stays out of line. This boundary matters: the initial
outlined token helper regressed by 1.18% instructions. Intra compatibility,
token order, per-transform reader state and shared inverse/add remain intact.

Final native crowd720 whole decode Ir falls 1.41%. Jetson four own streams
improve 0.88–1.41% Ir; external libvpx1080 regresses 0.55% Ir / 0.19% cycles,
a documented small tradeoff. Ordinary SIMD128 hashes match native/baseline;
timing was approximately neutral (crowd -0.67%, external +0.88%, crossed pairs),
not evidence of a WASM speedup. Reports: `work/vp9-token-plane/REPORT.md`,
`WASM-REPORT.md` in the same directory, `work/vp9-token-jetson/REPORT.md`.
Do not classify all residual-function self instructions as setup: token reads
were inlined there. `vp9-dec-parity` now owns decoder work; Astra has no pending
VP9 patches or new decoder experiments.
