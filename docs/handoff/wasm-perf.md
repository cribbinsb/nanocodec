# WASM decode/encode performance (wasm-perf, 2026-11-09)

Worktree `~/nanocodec-data/worktrees/wasm-perf`, targets `~/nanocodec-data/targets/wasm-perf*`,
evidence `~/nanocodec-data/work/wasm-perf/` (bench JSON/markdown, node CPU profiles under
`prof/`, `identity.py` decoded-output check, `ab.py` interleaved A/B of two modules).

## Benchmark tool

```sh
tools/web/build.sh                       # web/pkg (SIMD128) + web/pkg/relaxed (SIMD128 + relaxed SIMD)
PKG_DIR=/some/dir tools/web/build.sh     # same, elsewhere (A/B without touching web/pkg)
python3 tools/web/bench.py --bin <native release dir> --stream-bin <frozen encoder dir> \
    --pkg <pkg dir> [--codecs h264,...] [--res 720p,360p] [--skip-encode] [--repeat 5] [--json out]
node tools/web/bench-runner.mjs decode --pkg DIR --codec C --stream FILE [--repeat N] [--hash]
```

- Streams: our CBR encodes (peak 2x, 1 s buffer, default key interval) of crowd_mot17_09,
  pan_jaad_0117, static_chirla_s000c3; 720p at 300/1200 kbps, 360p at 150/300 kbps (360p
  stays within 50 % of its sources' bitrate), 150 frames. Cached under
  `work/wasm-bench/<encoder sha>` (or `--work`). Use a frozen `--stream-bin`
  (`work/wasm-perf/bin-base` = dd790b17) so A/B runs decode the same bytes.
- WASM decode = the demo worker's cost per frame: `BrowserDecoder.decode` plus the display
  hand-off (`rgba_frame` + copy into a reused buffer), split into decode and display columns.
  Every stream's WASM I420 output is hashed against the native decoder (`bit_exact`).
- Native = `nanocodec decode` wall time to /dev/null (includes process start; at 360p this
  matters). WASM/native compares WASM decode-only time with native.
- Encode: WASM `BrowserEncoder.encode` (RGBA to I420 + encode) at the demo's settings
  (640x360, 15 fps, 300 kbps CBR, 600 peak, 1 s buffer, 30 s keys, Default) vs the CLI.
- Timing is single-threaded wall time, best of `--repeat`. The host ran at load 20-40
  throughout, so absolute fps are pessimistic and noisy; compare ratios and interleaved A/Bs.
- Headless Chromium 148 (Playwright, as `web/tests/browser-product-smoke.py`) confirms the
  node numbers: the page's own decode metric for the default sample clip at 360p (H.264 /
  AV1 views, decode plus display) went from 6.3 / 8.8 ms per frame (dd790b17) to
  3.1 / 5.8 ms (relaxed build). No separate browser timing harness was built.

## Results

Baseline (dd790b17) vs landed (04ac9c3e), WASM demo-path decode fps (decode + RGBA hand-off),
best of 5, same streams, load ~40:

| Codec | Res | kbps | before | after | speed-up | after, decode only | native before | native after |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| H.264 | 720p | 300 | 62 | 173 | 2.80x | 289 | 308 | 603 |
| H.264 | 720p | 1200 | 54 | 132 | 2.43x | 192 | 187 | 291 |
| H.264 | 360p | 150 | 325 | 869 | 2.67x | 1246 | 1503 | 1941 |
| H.264 | 360p | 300 | 282 | 573 | 2.03x | 799 | 1265 | 1382 |
| HEVC | 720p | 300 | 60 | 107 | 1.78x | 149 | 217 | 254 |
| HEVC | 720p | 1200 | 48 | 81 | 1.70x | 99 | 133 | 157 |
| HEVC | 360p | 150 | 214 | 519 | 2.43x | 646 | 935 | 1082 |
| HEVC | 360p | 300 | 181 | 422 | 2.33x | 491 | 736 | 876 |
| AV1 | 720p | 300 | 46 | 91 | 1.96x | 117 | 184 | 197 |
| AV1 | 720p | 1200 | 36 | 66 | 1.84x | 78 | 111 | 141 |
| AV1 | 360p | 150 | 183 | 413 | 2.26x | 496 | 795 | 921 |
| AV1 | 360p | 300 | 158 | 328 | 2.07x | 390 | 639 | 889 |
| VP9 | 720p | 300 | 46 | 105 | 2.28x | 135 | 210 | 232 |
| VP9 | 720p | 1200 | 41 | 80 | 1.94x | 99 | 141 | 161 |
| VP9 | 360p | 150 | 229 | 521 | 2.28x | 639 | 1106 | 1279 |
| VP9 | 360p | 300 | 219 | 444 | 2.03x | 529 | 1073 | 1046 |
| AV2 | 720p | 300 | 47 | 65 | 1.38x | 86 | 165 | 166 |
| AV2 | 720p | 1200 | 38 | 50 | 1.29x | 63 | 110 | 99 |
| AV2 | 360p | 150 | 182 | 304 | 1.67x | 373 | 645 | 633 |
| AV2 | 360p | 300 | 157 | 230 | 1.47x | 274 | 550 | 515 |

WASM decode alone now runs at 1.5-2.3x native time (was 3-5x for the demo path).
The display hand-off still costs ~2.2-2.6 ms per 720p frame (0.35-0.5 ms at 360p);
see "Next".

WASM encode at the demo settings (640x360, 15 fps, 300 kbps CBR; best of 3, three clips,
load 27-31; native fps of one binary varied by up to 35 % between runs, so treat as
indicative). "After" is the relaxed module at c0e6b84a, which also includes upstream
encoder changes (notably HEVC):

| Codec | WASM fps before | WASM fps after | WASM/native time after |
|---|---:|---:|---:|
| H.264 | 119 | 135 | 2.4x |
| HEVC | 75 | 98 | 1.7x |
| AV1 | 53 | 65 | 1.8x |
| VP9 | 64 | 73 | 2.2x |
| AV2 | 47 | 51 | 2.1x |

Encode-side changes of this work: SIMD128 RGBA->I420 input conversion (was ~14 % of WASM
H.264 encode in a node profile) and the relaxed module; the encoders themselves are
untouched.

## What the profiles showed (node --cpu-prof, 720p, before)

1. Frame hand-off: 40-58 % of demo decode time. Scalar I420->RGBA with bounds checks in
   `BrowserDecoder::decode` (25-32 %) and wasm-bindgen's `.slice()` of the returned RGBA
   `Vec` into a fresh ArrayBuffer (20-26 %: allocation + zeroing + GC of 3.7 MB/frame; a
   `.set` into a reused buffer is ~50x cheaper).
2. Per-block zeroing in the decoders (visible natively too, callgrind): AV1 zeroed two
   4 KiB arrays per transform block (memset 45 % of native instructions), H.264 built a
   zeroed 2.6 KB `Residual` per macroblock and returned it by value (memset+memcpy 53 %),
   HEVC allocated four `Vec`s per transform block, VP9 zeroed a 1 KiB token cache per block
   and cloned the reconstruction into every refreshed slot (8 on a key frame).
3. Per-frame picture allocation (`Picture::new` zeroed, output clones): ~6-8 % in WASM.
   Not fixed yet.
4. Kernels: every NEON/AVX2 kernel table on the decode paths has a SIMD128 entry; no
   decode kernel falls back to scalar on wasm32. The heaviest remaining WASM kernels are AV1
   deblock (`av1_edge` 13 % after the fixes), VP9 loop filter, MC, CDEF, which run the
   same generic lane code as AVX2/NEON.

## Landed (variance-integration)

| Commit | Change | Effect |
|---|---|---|
| 6eb13276 | nc-dsp `i420_to_rgba` (scalar + SIMD128, checkasm `check_display`) | display conversion ~10x faster |
| 4799e707 | nc-web `rgba_frame` + recycled ArrayBuffers in worker/page | no per-frame frame-sized allocations |
| 106c3869 | nc-av1 decoder coefficient scratch | native 10.78G -> 6.39G Ir (-41 %) |
| 1fcde77f | nc-h264 decoder reuses one `Residual` | native 5.63G -> 3.08G Ir (-45 %) |
| efc4a26d | nc-hevc decoder block scratch, uncoded inter early exit | native 6.38G -> 5.03G Ir (-21 %) |
| 8aaaaa76 | nc-vp9 Rc reference slots, reused token cache | native 5.65G -> 5.02G Ir (-11 %) |
| 04ac9c3e | tools/web bench.py + bench-runner.mjs, build.sh `PKG_DIR` | |
| 23d0ae63 | relaxed-SIMD second module (web/pkg/relaxed), worker feature detection | decode -3 to -14 % |
| c0e6b84a | nc-dsp `rgba_to_i420` (scalar + SIMD128), browser encoder input | exact; encode input ~10x faster |

Native instruction counts: callgrind, crowd 720p 1200 kbps, 150 frames. All decoder
changes are exact: identical decoded output on all 60 bench streams vs the baseline, crate
tests, and `syntax_stress.py --quick` (256/256 streams match every decoder).

## Relaxed SIMD (second module)

`tools/web/build.sh` builds `web/pkg/` (SIMD128) and `web/pkg/relaxed/`
(`+simd128,+relaxed-simd`); `web/worker.js` loads the relaxed one when
`WebAssembly.validate` accepts a one-instruction relaxed-swizzle probe (Chromium
148 and node 22 do). Only `crates/nc-dsp/src/simd/simd128.rs` differs between the
builds (module `relaxed`): lane selects use `relaxed_laneselect` (exact: every mask is
a whole-lane compare result of the same width, so top-bit and full-bit selection
agree) and `mul_q15_round` uses `relaxed_q15mulr` (exact: the lane contract already
excludes `i16::MIN * i16::MIN`). These reach the generic H.264/HEVC/AV2 deblocking,
CDEF and transform lane code. checkasm runs for both builds under node (`check.sh`).

Interleaved A/B at 720p (30 streams, best of 3 rounds, decode-only ms/frame, relaxed vs
plain): H.264 -13.7 %, AV2 -5.5 %, AV1 -3.7 %, VP9 -2.5 %, HEVC +2.0 % (noise; load ~35).
Relaxed decode equals native on all 60 streams.

Candidates considered and not used: `relaxed_swizzle` (our swizzles rely on
out-of-range indices giving zero), `relaxed_dot_i8x16_i7x16` (MC taps exceed the i7
range and pixels are unsigned), `relaxed_madd` (floating point only).

## Kernel round 2 (2026-11-09 afternoon)

| Commit | Change | Effect |
|---|---|---|
| 51afb6e3 | SIMD128 HEVC 8/16/32 inverses on 16-bit coefficient pairs (`codec_txfm/simd128_inverse.rs`, `i32x4.dot_i16x8_s`; range proof in the module docs). The generic zero-skipping inverses stay in `generic.rs`, compiled for AVX2/NEON only. | 32x32 4.5-6.8 -> 2.4 us, 16x16 0.75 -> 0.41 us (node) |
| 9307dcc3 | nc-web hands every replaced frame back (`recycle`) to H.264, HEVC, AV1 and VP9 | with 51afb6e3: HEVC WASM -4 % (720p A/B) |
| d7459df8 | I420 to RGBA channels from `dot_i16x8_s` pairs | 720p frame 0.67 -> 0.57-0.62 ms |
| b0044dfd | SIMD128 8x8 byte transpose from standard unpacks (VP9/AV1 vertical loop-filter edges) | av1_deblock*_v 91-97 -> 38-43 ns; WASM decode AV1 -11.5 %, VP9 -16 % |
| a79a299d | nc-av1 loop filter lists transforms once per subsampling | `loopfilter::apply` 376M -> 269M Ir (native AV1 decode -1.6 %) |

Tried and dropped (slower under V8, kept out): fully unrolled bucketed HEVC inverse
(0.7x scalar at 32x32: 256 live terms spill), and CDEF `find_dir` lane shifts as constant
`i16x8.shuffle` against zero (74 -> 127-223 ns: V8 lowers them to pshufb pairs; the
run-time swizzle from a pattern table is cheaper). The SIMD128 CDEF filter is the same
packed-byte design as AVX2 at half the width (116 vs 45 ns per 8x8), with no obvious gap.

Profiles at 720p after these (decode-only ms/frame): H.264 4.2, HEVC 4.4, AV1 6.0.
Largest remaining: display (RGBA conversion plus the JS copy, ~2 ms per frame, the
WebGL question), HEVC `SegmentDecoder::block` (CABAC residual parsing, decoder code)
and HEVC luma deblocking (native 10 % of HEVC decode in the kernel: one 8-line edge per
call on 16-bit lanes; a packed-byte 16-line version like `lpf_bytes` is the candidate).

## HEVC residual parsing (2026-11-09 evening)

| Commit | Change | Effect |
|---|---|---|
| 65026668 | `sig_coeff_flag` contexts from a compile-time table (`SIG_TABLE`, built from the now-const `sig_ctx_inc`); last position via the inverse scan (`Scan::index_of`) instead of a linear search | native 4.410G -> 4.337G Ir (-1.6 %); WASM within noise |
| 9662b153 | branchless CABAC `DecodeDecision` (outcome selects by mask, renorm shift from leading zeros, one two-row state table) | WASM decode-only -1.5 % (720p), -3.5 % (360p); native +1.7 % Ir, wall neutral within noise; Jetson not measured |

Both exact: HEVC conformance 136/136 against HM, identical output on the bench streams,
identical HEVC encoder output. A split WASM profile of the old `SegmentDecoder::block`
(14 %): `residual::read` 3.5 %, intra prediction 2.7 %, CABAC `bin` 2.1 %,
`sub_block_levels` 1.9 %, the residual add loop 1.5 %, last position 1.3 %. HEVC output
also copies every frame into a recycled buffer (`Frame::output` + `copy_from` ~6 %): a
`decode_ref`-style borrowed output (as AV2) would remove it.

HEVC luma deblocking: replacing the scalar per-segment decisions with lane masks
(segment-broadcast shuffles) was slower on both ISAs (checkasm bench: AVX2 44-49 -> 66-75 ns,
SIMD128 55-60 -> 65-77 ns per 8-line edge), so the decisions are not the cost; the
16-line packed-byte rewrite (byte loads and transposes of 16 lines, i16 filter arithmetic
in two halves, decoder handing over 16-line runs) remains to be done.

## Borrowed output frames and Jetson CABAC timing (2026-11-09, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| a5248940 | `decode_shown()` / `shown()` in the HEVC, H.264 and VP9 decoders (`nc_common::ShownPicture`: cropped plane views of the decoder's own picture, valid until the next decode); nc-web shows, converts, dumps and scores from the views | WASM decode-only, interleaved A/B best of 5 (load ~15): 720p H.264 -13.4 %, HEVC -9.2 %, VP9 -6.5 %; 360p -1.1 to -1.5 % |

- HEVC shows the DPB picture by id (every picture stays in the DPB at least until the
  next picture's RPS); H.264 now shares every decoded picture through its pool
  (non-reference ones too), so the shown `Arc` keeps it alive and the pool reuses it once
  released; VP9 holds the shown `Arc<StoredFrame>` and releases it at the next decode.
  The owned `decode()` is built on the same path (one copy), so the CLI and conformance
  runners are unchanged in behaviour. AV1 and AV2 still go through nc-web's own `last`
  (AV1 owned + recycle, AV2 `decode_ref` + copy): both could get `shown()` the same way.
- Exact: all 60 bench streams identical (WASM vs native both ways), shown-vs-decoded tests
  with cropping in each codec, conformance HEVC 136/136, H.264 65/65, VP9 303/303,
  Chromium product smoke passes.
- **9662b153 (branchless CABAC bin) on the Jetson:** HEVC decode CPU of the 12 bench
  streams, core 3 under `jetson-timed.sh`, 25 interleaved rounds: -1.5 % (best) / -1.6 %
  (median), every stream faster (-0.7 to -2.8 %). Kept: faster on the Jetson and in WASM,
  neutral on x86 wall time. Evidence `work/wasm-perf2/jetson-cabac-ab.txt`.

## 16-line HEVC luma deblocking: tried, not landed (2026-11-09, wasm-perf2)

Built as planned except the byte-transpose loads: `Dsp::hevc_deblock_luma_edge16` (one
`hevc_luma` kernel per ISA taking 8 or 16 lines, `HevcEdge::lines`; the 16-line call runs
two 8-line passes with full vectors; scalar reference = two 8-line calls in checkasm), the
kernel's loads/stores through pointers instead of per-sample slice checks, and the decoder
pairing adjacent 8-line pieces of an edge with equal `β` and no exempt side
(`LumaPiece` / `filter_pieces`, empty positions skipped inline in the loops). Exact:
conformance 136/136, checkasm AVX2/NEON/SIMD128/relaxed, the 12 bench streams identical.
Kept on the local branch `wasm-perf2` (commit "wip deblock16 v2") for reference.

| Platform | Result |
|---|---|
| x86 (callgrind) | crowd 720p 1200k 4.410G -> 4.271G Ir (-3.1 %), static 360p 150k -2.0 %; the AVX2 kernel was 555 Ir per 8-line call, ~160 of them slice checks |
| Jetson (time, 12 streams, core 3, interleaved) | +1.35 % (first version), +1.4 % with the kernel change alone (no pairing), +1.5 % with 64-byte function/loop alignment on both (so not layout); v2 (constant-line passes) +0.9 % |
| WASM (ab.py, 720p / 360p) | +0.2 % / -0.3 %: neutral |
| NEON checkasm (Jetson) | 8-line luma h 111 -> 116 ns, v 135 -> 152 ns (v2: 114 / 136); chroma 79 -> 70, 91 -> 80 ns; 16-line 189 / 238 ns (v2: 199 / 224) vs 2 x 111 / 2 x 135, yet whole decode is slower |
| SIMD128 checkasm (node) | 8-line h 56 -> 50, v 91 -> 76 ns; 16-line no better than two 8-line calls (noise ~15 %) |

Why it does not win:
- On A78 the pointer form is slower: without the bounds checks LLVM keeps every row
  address of the load live until the store (CSE), and the NEON kernel spills them
  (85 `ldur` + 69 `ldr` vs 33 `ldr` before). The x86 instruction win does not carry over.
- In WASM the engine's own bounds handling makes the slice checks nearly free, and the
  kernel is decision/shuffle bound: H.264's fully vectorised 16-line luma runs 36 / 65 ns
  (h / v) against HEVC's 56 / 91 ns for 8 lines. The scalar per-segment decisions with
  their array round trips (`Decisions`: five 8-lane arrays filled by slices, reloaded as
  vectors) are the likely cost; pairing only halves call overhead, which is small there.

What would: per-lane decisions without memory round trips (segment sums by two
`shuffle_bytes` broadcasts of lanes 0 and 3, compares as masks, as H.264's `generic`),
re-measured with pointer loads that keep addresses short-lived (e.g. a running row
pointer recomputed after the filter); then the 16-line pairing on top. Measure on the
Jetson first: x86 instruction counts misled here.

## AV1 / AV2 at head (2026-11-09 evening, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| 532d6e21 | `decode_shown()` / `shown()` for AV1 (holds the shown `Rc<SavedFrame>`, upscaled size) and AV2 (current picture through the conformance window); nc-web shows every codec in place and keeps no picture | WASM decode-only A/B: AV1 720p -3.4 %, 360p -0.8 %; AV2 720p -2.9 %, 360p -1.0 %; exact (24 streams both ways) |

Node profiles at head (crowd 720p 1200k, relaxed module, demo path incl. display):

- AV1 (5.0 ms/frame decode): RGBA display 10 %, `av1_edge` deblock 7.6 %, CDEF 8x8 6.8 %
  (+4x4 3.1 %, `find_dir` 4.4 %), `txfm::simd128::inverse_16` 5.5 % (+`inverse_8` 1.4 %),
  coefficient `Levels::read` 5.2 %, MC w16/w8 8.9 %, symbol decoding 6.8 %.
- AV2 (6.7 ms/frame): deblocking ~20 % (`av2_chunk_ramps` 6.1 %, `av2_decide` 5.7 %,
  `Dsp::av2_deblock_line` 3.5 %, `filter_picture` 4.9 %), CDEF ~12 %, AV2 inverses 6.5 %.
  `tile_decoder::decode` builds a zeroed `Picture`, `BlockState`, a `Dsp` and five scratch
  vectors per frame (AV2 agent's code; small in the profile, worth a decoder-owned scratch).
- SIMD128 vs AVX2 kernel gaps (checkasm, loaded host, indicative): AV1 inverses 2.6-4x
  (16x16 397 vs 150 ns, 8x8 129 vs 32), CDEF primary-only 8x8 4.6x, `find_dir` 3.6x,
  AV2 inverse DCT 32x32 5.5x / 16x16 4.8x.

| e9992b20 | Guarded 16-bit AV1 inverse DCTs written once (`txfm/narrow_inverse.rs`, trait `NarrowLanes`) with NEON and SIMD128 lanes; SIMD128 rotations by `i32x4.dot_i16x8_s` on interleaved pairs, single/equal weights by the rounding Q15 multiply; SIMD128 table uses it for 16x16..64x64 and the sparse forms | WASM AV1 decode-only 720p -3.9 %, 360p -2.8 %; kernels 16x16 397 -> 263 ns, 32x32 3306 -> 1626, 64 low8 14831 -> 2201; Jetson AV1 decode unchanged (-0.04 %); exact (checkasm all ISAs, 60 streams) |

Next:
- AV1 4x4/8x8 and the non-DCT 1-D types still run the 4-lane i32 generic (8x8 DCT 94 ns vs
  AVX2 32); the narrow guard would need its own `range_probe` bound for idct8/adst.
- AV2: deblocking ~20 % of WASM decode (`av2_decide`, `av2_chunk_ramps`, the
  `av2_deblock_line` glue, `filter_picture`), then its inverses (32x32 5.5x / 16x16 4.8x
  slower than AVX2; the same narrow treatment if AV2's ranges allow) and the per-frame
  allocations in `tile_decoder::decode` (AV2 agent's code).
- CDEF on SIMD128 (both codecs ~10-15 %): primary-only 8x8 is 4.6x AVX2.

## WebGL display (2026-11-09, webgl)

`web/renderer.js`: with a hardware GPU each view uploads the decoder's packed I420
(`BrowserDecoder.i420_frame`, rows without padding, 1.4 MB per 720p frame instead of 3.7 MB
RGBA) as three one-channel textures (R8 on WebGL2, LUMINANCE on WebGL1) and converts in a
fragment shader with nc-dsp's BT.601 integer arithmetic in highp floats: **bit-identical**
to the CPU path (every frame of 24 streams read back, WebGL2 and WebGL1: max difference 0).
Fallbacks: WebGL2 -> WebGL1 -> CPU (`rgba_frame` + `putImageData`). The automatic choice
uses `failIfMajorPerformanceCaveat`, so software GL (SwiftShader, llvmpipe) takes the CPU
path: SwiftShader GL was ~1.4x slower than the CPU path per 720p frame. A context lost for
more than 3 s (a restore normally follows within ~1 s) or a failed GL set-up moves that view
to the CPU path on a fresh canvas; the worker follows because each frame request names the
format. `?display=webgl2|webgl|cpu` overrides. The magnifier reads the canvas
(`preserveDrawingBuffer`) and now listens on the viewport, which outlives a replaced canvas;
"hold original" uploads the original as an RGBA texture.

Benchmark: `tools/web/display-bench.py` (headless Chromium 148, page + worker as the demo,
renderers interleaved per stream and round, best of 3, ANGLE/Vulkan on the RTX 5090 via
`--gpu vulkan`; load 12-16, so absolute numbers are noisy). Median over 3 clips of
end-to-end ms per frame (decode + hand-off + transfer + draw):

| Codec | Res | CPU path | WebGL2 (async) | change | WebGL2 (synced) | WebGL1 (synced) |
|---|---|---:|---:|---:|---:|---:|
| H.264 | 720p | 5.16 | 3.47 | -33 % | 4.06 (cpu 5.51) | 3.41 |
| HEVC | 720p | 6.74 | 4.55 | -32 % | 6.25 (cpu 6.91) | 5.50 |
| AV1 | 720p | 7.89 | 5.89 | -25 % | 7.06 (cpu 8.41) | 7.48 |
| VP9 | 720p | 6.17 | 4.54 | -26 % | 6.44 (cpu 7.24) | 6.24 |
| H.264 | 360p | 1.01 | 0.71 | -30 % | 0.98 (cpu 0.98) | 1.14 |
| HEVC | 360p | 1.40 | 1.07 | -24 % | 1.32 (cpu 1.25) | 1.33 |
| AV1 | 360p | 1.85 | 1.63 | -12 % | 1.82 (cpu 1.81) | 1.78 |
| VP9 | 360p | 1.51 | 1.16 | -23 % | 1.50 (cpu 1.42) | 1.54 |

"Async" is what the page pays (the GPU's work overlaps the next decode); "synced" adds a
one-pixel read-back per frame that waits for the draw, a ~0.3 ms round trip that hides the
gain at 360p. The hand-off in the worker drops from 1.1-1.5 to 0.15-0.3 ms at 720p and from
0.25-0.3 to 0.03 ms at 360p; the page's draw call from 0.3-0.7 to 0.15-0.25 ms at 720p.
Evidence: `work/webgl/vulkan-{synced,async}.{txt,json}`.

## AV2 decoder (2026-11-09 night, wasm-perf2)

| Commit | Change | Effect |
|---|---|---|
| 69a84cb8 | AV2 decoder `Workspace` (tile_decoder): recycled reconstructions, one `Dsp` and `CdefSource` across pictures; coefficient-free transforms store the prediction (no zero residual add) | Jetson AV2 decode -4.1 %; WASM 720p -2.6 %, 360p -1.6 %; x86 -2.5 % Ir; exact (poisoned-picture check, encoder streams unchanged) |
| c97fb683 | `deblock::edges`: runs without a q-side transform edge skip the p-side lookup; lines without a filtered segment skip `Dsp::av2_deblock_line` (shared with the encoder) | Jetson -0.65 %; WASM 720p -1.9 %; x86 -2.2 % Ir |

Deblocking after these (x86 callgrind, crowd 720p 1200k, 8.73G Ir): `av2_chunk_ramps` ~660M,
`av2_decide` ~590M, the `av2_deblock_line` glue ~400M, `filter_picture`'s run walk ~450M.

| 694fabad | Chunk ramps on 16-bit lanes: `Av2ChunkRamps` carries clamped i16 steps; each offset is one `mul_q15_round(step, 16 · weight · max(w − i, 0))` (exact: |step| <= 4080, weight · w <= 120); I16x8 on NEON/SIMD128, I16x16 for AVX2 horizontal edges | Jetson AV2 decode -2.94 %; x86 -0.6 % Ir; WASM neutral (720p +0.5 %, 360p -0.9 %, load ~10); exact, encoder streams unchanged |

Open:
- WASM did not gain from the 16-bit ramps; check the SIMD128 `I16x8::load_u8` /
  `store_u8_sat` lowering under V8 (node `--cpu-prof` of AV2 720p) before more 16-bit work
  aimed at WASM.
- Decision kernel (`av2_decide`, ~590M Ir of 8.7G on x86, i32 lanes, 4 per vector on
  NEON/SIMD128): every value fits 16 bits (side threshold <= 52, q threshold <= ~42 from
  `thresholds.rs`, curvatures <= 1020 per line pair, the wide-test transition `<< 4` <=
  32640, `q · 45` < 2000, `side · distance >> 4` small), so the cascade can run 8 segments
  per I16x8. Needs `or`/`and_not`/`select`/count on 16-bit lanes (`I16FilterLanes` has
  `and`, `blend`, `gt_mask`, `eq_mask`) and new sample gathering (8 segments' first/last
  lines per row instead of 4-byte quads). Measure on the Jetson first.
- AV1 SIMD128 CDEF (~14 % of AV1 WASM decode; primary-only 8x8 4.6x AVX2): not started.

## Next (by value)

- Decoder picture recycling: reuse evicted reference pictures as the next reconstruction and
  let the caller return the previous output (`Decoder::recycle`), avoiding ~2-3 zeroed
  frame allocations per frame in every decoder (~6-8 % of WASM decode).
- AV2 decode is the slowest (1.3-1.7x gain only): `residual_planes`, deblock
  (`filter_picture`, `av2_chunk_ramps`, `av2_decide`) dominate; hand to the AV2 agent.
- Encode: native callgrind at the demo settings shows memset <= 2.3 % and memcpy <= 3 % in
  every encoder, so per-block zeroing is mostly gone (VP9 `emit_tokens` cache sized to the
  transform: -1.3 %, identical streams). In WASM, `Plane::extend_borders` is 3-4 % of encode
  samples (memory.fill/copy inlined; native ~0.1-0.3 % plus memset/memcpy): analyzer ingest
  43 %, reference pool 21 %, pyramid 21 %, nc-web's source 11 %; the low-level agent is
  shrinking the borders it fills. The RGBA copy into WASM memory (wasm-bindgen
  `passArray8ToWasm0`, 2-3 %) is an unavoidable copy plus a malloc; an input buffer exposed
  by `BrowserEncoder` would save only the malloc. The rest is codec RD code (AV1/VP9
  coefficient cost walks 10-12 % of WASM encode).
- Benchmark noise: the PC never got below load ~25 during this work. Re-run
  `bench.py` (and `ab.py`) on a quiet machine for publishable absolute numbers.
