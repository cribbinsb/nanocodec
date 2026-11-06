# nanocodec — initial thoughts

Status: first-pass thinking, not a committed design. Items marked **[verify]** are
from memory and need checking before we rely on them.

## 1. What we're building

- An extremely fast, low-latency **encoder** that emits a constrained subset of
  H.264, H.265/HEVC and AV1. One shared front end, three bitstream back ends.
- A **matching decoder** that only has to decode what our encoder produces.
- Targets: x86-64 (SSE4.1/AVX2, AVX-512 optional), ARM64 + NEON, and WASM (SIMD128).
- Content: live camera video (static/surveillance, handheld/moving, drones). Not
  film, not screen content.
- Operating point: 360p–1080p, about 500 kbps or less at 720p, forward prediction
  only, hierarchical-P GOPs.

### Goals as stated

| Codec | Speed | Compression |
|---|---|---|
| H.264 | ≈ openh264 | ≈ openh264 |
| H.265 | < 2× openh264 encode time | ≥ 30% BD-rate saving vs openh264 is "ok"; < 20% is a failure |
| AV1   | < 2× openh264 encode time | same as H.265 |

## 2. Language: C, yes

C (C11) is the right choice:

- All the code we want to borrow from (openh264 is C++ but written mostly C-style;
  kvazaar, SVT-AV1, dav1d and libaom are C) is C. We can lift kernels almost
  unchanged.
- Emscripten → WASM SIMD128 is mature. The intrinsics map well, and
  `wasm_simd128.h` is close to NEON.
- Hot code is SIMD anyway, so the language mostly only matters for glue code.
- Rust (as rav1e does) would be the main alternative. It adds safety for the
  decoder, which parses untrusted input. But it makes code reuse harder and adds
  friction to SIMD and WASM builds. Not worth it here, especially since the
  decoder only parses our own streams.

Proposed conventions:
- C11, no C++ in the core. Plain CMake build, no autotools.
- SIMD: write kernels with intrinsics, not hand assembly, so one codebase targets
  SSE/AVX2/NEON/WASM. Use a thin `simd_*` abstraction only where it is truly
  1:1. Otherwise write a separate kernel per ISA, with a C reference version
  checked in a `checkasm`-style harness (dav1d's design).
- Pick SIMD functions at runtime through function-pointer tables, as
  openh264/dav1d/kvazaar do.
- Threads: **none initially** (decided). The target is one core encoding 1080p.
  Keep data structures thread-friendly (no hidden globals, per-row state) so we
  can add HEVC WPP / AV1 tile/row threading later. Emscripten pthreads would
  need SharedArrayBuffer + COOP/COEP headers anyway, so single-threaded is the
  right WASM default too.

## 2a. Code structure and quality (hard requirement)

The project **must** be cleanly structured, with well-written, understandable
code. Speed is not an excuse for unreadable code. Speed lives in small,
isolated kernels; everything else reads like a textbook.

### Layout (proposed)

```
include/nanocodec/      public API only: nc_encoder.h, nc_decoder.h, nc_types.h
src/common/             frame/plane buffers, bit writer/reader, math utils, logging
src/dsp/                pixel kernels: *.c = portable C reference
  x86/ arm/ wasm/       SIMD versions of the same functions, nothing else
src/analysis/           pyramid, motion estimation, pre-analysis, AQ
src/encoder/            shared engine: mode decision, rate control,
                        reference/GOP manager, encoder top level
src/codecs/h264/        everything H.264: codec ops table, syntax writer,
src/codecs/hevc/          entropy coder, transform/quant, loop filters,
src/codecs/av1/           and that codec's decoder
tools/                  CLI encoder/decoder, test harness drivers
tests/                  unit tests, checkasm (SIMD vs C), conformance tests
docs/                   design notes, per-module docs
```

### Rules

- **Dependency direction is one-way:** codecs → encoder/analysis → dsp →
  common. The shared engine never includes a codec header; it only sees the
  codec ops table. Enforce this mechanically (include-path check in CI).
- **No global mutable state.** All state goes in explicit context structs passed
  as arguments. This keeps it testable and thread-ready later.
- **Small modules, small functions**, each with one job. A file's header comment
  says what it does and where it fits.
- **Comments explain *why*.** Codec syntax code cites the spec section (e.g.
  "H.264 §7.3.4", "AV1 §5.11.5") so a reader can check it against the standard.
- **Every SIMD kernel has a plain-C reference** and a bit-exactness test.
  SIMD files contain only kernels, never logic.
- **Named constants and enums**, no magic numbers. Consistent naming: `nc_`
  prefix for public API; `module_verb_noun` internally.
- **Every speed hack or heuristic** carries a comment with what it skips, why
  that is safe, and its measured speed/BD-rate effect.
- **Borrowed code** (openh264, kvazaar, SVT-AV1, dav1d…) is rewritten to the
  project's style and structure, not pasted wholesale. Keep the licence
  attribution in the file header and in `THIRD_PARTY.md`.
- Tooling: `clang-format` (one checked-in style), `-Wall -Wextra -Werror`,
  ASan/UBSan test builds, no `#if 0` / dead code in tree.

## 3. Licensing / what we can borrow

| Project | Licence | Useful for |
|---|---|---|
| openh264 | BSD-2 | H.264 back end, baseline numbers, ME/rate-control ideas |
| kvazaar | BSD-3 (relicensed from LGPL) **[verify version]** | HEVC CABAC, transforms, intra, SAO, fast CU decisions |
| uvg266 | BSD-3 | newer fast-decision ideas from the same group |
| SVT-AV1 | BSD-3 + AOM patent licence | AV1 tools, fast preset (M10–M13) decision heuristics |
| libaom | BSD-2 + AOM patent licence | AV1 entropy coder and reference behaviour |
| dav1d | BSD-2 | AV1 decode SIMD, `checkasm` harness, the decoder generally |
| rav1e | BSD-2 | AV1 ideas (Rust, so ideas only) |
| x264 / x265 | **GPL — avoid code**, ideas from papers only | — |
| libde265 / ffmpeg | LGPL — avoid | — |

Patents: H.264/HEVC are patent-encumbered (pools, royalties). AV1 is royalty-free
(AOM licence). This is not a code issue, but worth flagging to whoever owns the
product decision.

## 4. Browser decode and conformance

- **Our WASM decoder is the primary browser decode path.** That is the point
  of the project. WebCodecs (browser/hardware decoders) is at most an optional
  fast path where available, and a useful cross-check in testing.
- **Bitstreams stay strictly standard-conformant** (decided 2026-11-06). We do
  not invent "H.265-like" custom syntax for speed. That would explode scope,
  lose reference decoders and analysers for testing, lose hardware decode on
  native receivers, and we are unlikely to out-design the standards bodies.
  Speed comes from the encoder's choices within the standard, and from a
  decoder that implements only our subset.
- Our decoder only has to handle our own subset: no B-frames, no interlace,
  a fixed small set of block sizes and modes, no handling of features we never
  emit. That makes it smaller (WASM download size) and faster.
- WASM decode speed is a first-class target: proposal 1080p30 realtime on one
  thread of a mid-range laptop for AV1/HEVC at our bitrates (to confirm).
- **Other codecs considered and rejected:** EVC (MPEG-5 Part 1). Its gains over
  HEVC come from tools we'd disable for speed. Baseline is weaker than our AV1
  subset, the licensing story is unclear, and tooling/hardware are thin.
  Revisit only if a concrete target requires it; the codec-ops design allows
  a fourth back end later.

## 5. Is the H.265/AV1 target achievable?

Mostly yes. **openh264 is a fairly weak baseline**: it is tuned for speed and
real-time comms. We should measure it ourselves first. A fast HEVC/AV1 encoder
gets most of its gain on this content from a handful of cheap tools:

1. **Big blocks + good skip/merge on static backgrounds.** 64×64 CTUs or
   superblocks with merge/skip are the single biggest win at 500 kbps on camera
   content. Most of a surveillance frame is static.
2. **Hierarchical-P with a QP cascade.** A 3–4 layer temporal structure with
   per-layer QP offsets typically gives about 10%+ for free, and it applies to all
   three codecs (so it also helps us beat openh264 at H.264).
3. **In-loop filters**: HEVC SAO; AV1 CDEF (cheap and effective). Loop restoration
   possibly Wiener-only, if the cost is OK.
4. **Better MV prediction / merge** (AMVP, TMVP in HEVC; AV1's ref-MV stack).
5. **Larger transforms** (32×32, 64×64 in AV1) for smooth, low-detail regions.
6. **Better entropy coding**: CABAC / multi-symbol AV1 arithmetic coding vs
   openh264's default. **[verify which entropy modes openh264's encoder uses by
   default and whether it does CABAC]**

What does not pay off at our speed budget: exhaustive RDO, many intra angles,
lots of partition shapes, OBMC, warped motion, compound prediction searches,
palette/IntraBC, and screen-content tools.

The honest risk: "< 2× openh264 time **and** ≥ 30%" is ambitious at the
fastest-preset end. Published fast-preset comparisons (x265 ultrafast/superfast,
SVT-AV1 M12/M13) show the gap over a *good* H.264 encoder shrinking to the
teens. Our margin comes from openh264 being weaker than x264 and from tuning
hard for this specific content. We should set up the measurement harness
first and find out early where we stand.

## 6. Architecture

```
          ┌─────────────────────── shared front end ───────────────────────┐
 input →  │ pre-analysis (½/¼-res pyramid) → scene/motion classification   │
          │ hierarchical ME (shared MVs) → AQ / QP map → GOP & rate control│
          └───────────────┬───────────────┬───────────────┬────────────────┘
                          │               │               │
                   H.264 back end   HEVC back end    AV1 back end
                   (MB decisions,   (CTU quad-tree,  (SB partition,
                    CABAC/CAVLC)     CABAC, SAO)      CDEF, MSAC)
                          │               │               │
                          └──── shared: recon buffers, DSP kernels, ────┘
                                 deblocking framework, threading
```

The point of the shared front end: motion estimation and analysis are most of
the encode time in a fast encoder. If ME runs once on a common block grid (e.g.
8×8/16×16 MVs with costs, from which larger-block MVs are merged), each back end
only pays for mode decision, transform and entropy coding. The ME also never
has to be re-tuned three times.

### 6.1 Frame structure (all codecs)

- Hierarchical P: e.g. a 4-frame mini-GOP with layers T0 ← T1 ← T2. Each frame
  references only earlier frames, so encode order equals display order and
  there's zero reorder latency.
- Signalling:
  - H.264: `nal_ref_idc` / sliding window plus MMCO or long-term refs for the
    T0 anchors. Temporal layers via SVC-style prefix NALs are optional.
  - HEVC: TemporalId + RPS.
  - AV1: `ref_frame_idx` / refresh flags, temporal-layer OBU extension.
- Gives temporal scalability for free (drop T2 frames under congestion).
- **Intra refresh** (column/GDR-style), not periodic IDRs, so bitrate stays
  smooth for low-latency streaming. Keyframes only on request (new viewer or
  packet loss), plus LTR-based recovery.

### 6.2 Motion estimation

- Pre-analysis on a ¼ and ½ resolution pyramid: global/camera motion estimate,
  per-block zero-motion/static detection, and variance/activity for AQ.
- Fine search: predictive zonal search (EPZS-style candidates: spatial
  neighbours, co-located, global MV, zero, previous-layer MV) + small diamond
  + sub-pel refinement on SATD. Hexagon/diamond only; no full search.
- **Static-camera fast path**: blocks with a near-zero SAD vs the reference are
  classified as skip before anything else runs. This is a big speed lever on
  surveillance-type content.
- **Drone/moving content**: the global-motion estimate seeds every block's
  candidate list. AV1 can signal it as a global motion model (a later win; the
  decode cost is warp filtering). HEVC/H.264 just use it as a predictor.

### 6.3 Mode decision (speed-critical)

Overall strategy: SATD/Hadamard-based cost for almost everything, plus a real
(cheap) RD check only on the final 1–2 candidates.

Ideas from the literature worth using:
- **CU/partition early termination** from cheap features: block variance, ME
  residual SATD, neighbour/co-located depth, and the cost of the merge/skip
  candidate (kvazaar, many TCSVT papers on "fast CU size decision"). Tiny
  learned decision trees/forests on those features work well and cost almost
  nothing at runtime. Avoid CNNs; they eat the whole budget.
- **Top-down plus bottom-up limits**: restrict the depth range per CTU from the
  co-located CTU in the previous frame at the same temporal layer
  (camera content is highly temporally stable).
- **SVT-AV1-style multi-pass partitioning (PD0/PD1)**: a very cheap pass that
  picks candidate depths, then refines only those.
- **Intra in P frames**: test only DC/planar/H/V + the best of a ¼-res
  pre-analysis. Full intra search only in refresh regions.
- **Rate estimation**: table-driven bit estimates per syntax element, not real
  entropy-coder trial encodes.
- **RDOQ-lite**: deadzone quantisation tuned per codec, plus a cheap last-coeff
  trim. Not full trellis.

### 6.3a Shared mode-decision engine (decided: build all 3 codecs together)

The mode decision is written once, against an abstract codec description.
Each back end supplies a small "codec ops" table:

| Shared (engine) | Per codec (ops table) |
|---|---|
| Partition search driver (top-down split/no-split, early termination, depth limits from co-located block) | Legal partition shapes and sizes (H.264 fixed 16×16 MB + sub-partitions; HEVC quad-tree 64→8; AV1 NONE/SPLIT/HORZ/VERT) |
| ME on **source** frames (codec-independent MVs, shared pyramid) | MV predictor/merge candidate list (H.264 median pred; HEVC merge+AMVP+TMVP; AV1 ref-MV stack). MV *cost* depends on these, so the final refinement is per-codec |
| Candidate evaluation loop: SATD + λ·rate | Rate estimate tables per syntax element |
| Skip/static detection, AQ, QP cascade, rate control | Transform/quant/recon (integer transforms differ, so recon is **not** shared) |
| Intra candidate shortlist from pre-analysis | Intra mode set and its mapping (9 / 35 / 13+angle-delta modes) |
| Learned early-termination features | Entropy writer, in-loop filters (deblock / SAO / CDEF) |

Consequences:
- Each back end keeps its own reconstructed reference frames, since recon
  differs per codec. ME runs on source frames, so it can still be shared. Only
  sub-pel refinement and final MV choice run against each codec's own recon.
- Building all three together forces the abstraction to be right from day one,
  rather than H.264-shaped and later bent to fit. That outweighs the cost of
  debugging three bitstream writers at once.
- To keep that debugging manageable, bring up each back end in the same small
  steps: intra-only with DC/one block size → conformance-check with ffmpeg /
  reference decoders → add inter skip → full P → hierarchical P. Each step is
  checked on all three before moving on.
- An optional "encode all 3 at once" mode falls out of this for free:
  pre-analysis and ME run once, and only the back ends multiply.

### 6.4 Per-codec subsets (first cut)

**H.264**: profile Constrained Baseline is the most compatible, but **High
profile** (CABAC + 8×8 transform) is supported by every browser decoder and is
the easy way to match or beat openh264. Leaning: High profile, progressive only,
no B-frames, 16×16/16×8/8×16/8×8 inter partitions (no sub-8×8), I4×4/I16×16
(+ I8×8).

**HEVC**: Main profile, 8-bit 4:2:0. CTU 64 (try 32 at low res). CU 64→8,
TU = CU or one split, no AMP, no tiles, **WPP** for parallelism, merge + AMVP +
TMVP, SAO on, deblock on, no scaling lists, a reduced intra-mode set.

**AV1**: Main profile, 8-bit 4:2:0, 64×64 SB. Partitions: NONE/SPLIT/HORZ/VERT
only. Transforms: DCT_DCT (+ IDTX maybe), restricted tx-size search.
Single-reference inter at first, forward-only compound later if it pays.
CDEF on; loop restoration later; no OBMC/warp/palette/IntraBC/superres initially.
Tiles + row MT for threading.
- **No film-grain synthesis** (decided 2026-11-06). Sensor noise is unwanted.
  A smoothed, clean output is the *better* result, not a loss. See §6.4a.

### 6.4a Noise: remove it, don't reproduce it (all codecs)

Low-light camera noise is unwanted, and spending bits on it at 500 kbps is pure
waste. The goal is a clean, smooth picture.

- **First line of defence is free, inside the encoder** (next bullet). A
  separate denoiser is an **experiment**: Mark doubts it fits the time budget.
  It only ships if it pays for itself (e.g. the bits/time saved by more skips
  and fewer coefficients cover its cost). Budget for a try: ≲10% of encode
  time; reuse ME vectors, no extra search.
- **Pre-encode temporal denoiser** (experimental) in the shared front end. It is
  motion-compensated using the pre-analysis/ME vectors we already compute, so
  it costs little. Strength is adaptive, driven by a per-frame noise-level
  estimate (e.g. from flat-block variance), so clean daylight content passes
  through almost untouched. Spatial-only fallback for the first frame / scene
  cuts.
- **Encoder side helps too:** deadzone/coefficient elimination tuned so isolated
  small coefficients (noise) are dropped; skip and merge biased towards static
  blocks; AQ must not read noise as texture and lower QP for it.
- **Evaluation catch:** full-reference metrics against the *noisy* source
  penalise denoising (removing noise looks like distortion). So:
  - Primary: clean clips + **synthetic, realistic sensor noise** added (signal-
    dependent shot + read noise, low-light gain). Encode the noisy version and
    score against the *clean* original. This directly measures "did we recover
    a clean picture".
  - Real low-light clips: score against a strong offline denoised reference as
    a secondary check, plus subjective side-by-side viewing.
  - Report denoised and non-denoised runs separately, so the denoiser's gain
    isn't confused with codec gains vs openh264. Running openh264 on our
    pre-denoised input as well isolates the codec part.

### 6.5 Rate control

- Low-latency CBR/capped-VBR with a VBV model. No lookahead (latency), but the
  hierarchical-P structure is a fixed lookahead-free QP cascade.
- Frame-level QP from a complexity model (pre-analysis SATD), plus row-level
  correction.
- Spatial AQ from variance; temporal AQ (a cheap MB-tree substitute): lower QP
  for static blocks that will be referenced many times. This is a big win on
  static backgrounds and is lookahead-free because "static" is inferred from the
  past.
- Hooks for the app layer: target-bitrate changes per frame, forced keyframe,
  dropping temporal layers.

### 6.5a Transport and loss resilience (decided: no slices)

The transport may eventually be unreliable RTP. **We do not support
packet-sized slices** (decided 2026-11-06). At our bitrates most frames would
only be 1–2 slices anyway, AV1 has no slices, and slices add a lot of complexity
(size-driven rollback in the entropy coder, slice-aware neighbour availability).

- **One slice (H.264/HEVC) or one tile (AV1) per frame.** The RTP packetizer
  fragments NAL units (FU-A / FU) or OBUs. One lost packet means one lost frame.
- **Loss model: each frame arrives complete or not at all.** No partial frames.
- Frame-level resilience tools are **required** (first-class, not later
  add-ons), the same for all three codecs:
  - hierarchical-P temporal layers (a lost top-layer frame doesn't propagate;
    the receiver/SFU can also drop layers)
  - intra refresh (GDR-style), so recovery needs no full keyframe
  - LTR + feedback-driven reference selection (encoder API: "receiver has frame
    N; predict only from acked refs"), so recovery after a lost anchor is a cheap
    P frame
  - keyframe on request (PLI), as the last resort
  - per-frame metadata out of the encoder (temporal layer, refs used, "safe
    to drop"), so the transport/app can make decisions
  - NACK/FEC left to the transport
- The reference-structure manager is therefore shared core code, driven by both
  the GOP pattern and receiver feedback, with per-codec signalling (H.264
  MMCO/LTR, HEVC RPS, AV1 refresh flags).
- **Decoder:** must detect a missing frame, freeze or skip it, and resume from
  the next decodable frame (higher-layer frames that don't depend on it, an
  acked-LTR frame, or a refresh). No block-level concealment.
- Revisit only if real loss testing shows frame-level recovery isn't enough.

### 6.6 Decoder

- Shares DSP kernels with the encoder's recon path (MC, inverse transform,
  deblock/SAO/CDEF). The encoder already has to produce bit-exact recon, so the
  decoder is "entropy decode + the recon path we already have".
- Only implements our subset. On unexpected syntax it rejects; it does not try
  to handle it.
- For AV1 we could reuse dav1d as the WASM fallback instead of writing our own.
  Decide once we see dav1d's WASM size and speed vs a subset decoder.

## 7. Evaluation: build this first

Nothing else matters until we can measure. The harness should:
- Run openh264 (and ideally x264 veryfast/ultrafast, x265, SVT-AV1 fast presets,
  as reference points only) over the test set.
- Report BD-rate on **VMAF (+ VMAF-NEG), XPSNR, MS-SSIM, PSNR-YUV(6:1:1)**,
  plus encode fps / single-thread µs per frame, per platform including WASM.
- Test set: real camera content only. Candidates: JVET/HEVC CTC conferencing
  clips (FourPeople, Johnny, KristenAndSara), surveillance/static, handheld,
  drone footage (VisDrone/UAVDT-type material, or our own captures), and
  low-light noisy clips. **Mark — do you have an in-house clip set from real
  deployments? That would be much better than public sets.**
- Fixed-bitrate RD points around 150/300/500/800 kbps at 720p (scaled for
  360p/1080p), in low-delay configuration.

## 8. Suggested milestones

1. **Harness + baselines**: build openh264 and the reference encoders, a metrics
   pipeline, the test set, and baseline BD-rate/speed tables.
2. **Skeleton + shared front end**: YUV I/O, frame/GOP manager, pyramid,
   hierarchical ME, the SIMD dispatch framework, checkasm.
3. **Shared mode-decision engine + all three back ends in lockstep** (§6.3a):
   intra-only → skip → P → hierarchical P, checking conformance on each codec
   (ffmpeg / JM / HM / dav1d / browser WebCodecs) at every step. H.264 is the
   direct comparison against openh264; HEVC leans on kvazaar code; AV1 on
   SVT-AV1/libaom.
4. *(merged into 3)*
5. *(merged into 3)*
6. **Decoders + WASM builds** (encoder and decoder; WASM encode is secondary
   but must work) and browser demo page (WebCodecs vs WASM path).
7. **Tuning loop**: fast-decision models trained on our test set, then
   per-platform SIMD.

## 9. Answers so far (2026-11-06)

- Encoder in WASM: yes, required, but not the core use case. Native x86/ARM is
  the priority for encode tuning.
- HEVC vs AV1 order: neither. Build all three together on a shared engine (§6.3a).
- Threading: none initially. One core should encode 1080p.
- In-house camera/drone clip set: yes, available.
- Transport: possibly unreliable RTP eventually, but **no packet-sized slices**:
  one slice/tile per frame, frame-level resilience (§6.5a).

- Test platforms: this PC (AMD Ryzen 9 5950X, x86-64 AVX2, no AVX-512) and the
  Jetson Orin Nano (6× Cortex-A78AE, NEON) at mark@192.168.1.35. WASM is tested
  in a browser / node on the PC.
- Test clips: `/mldata/video` (~74 GB, ~1600 mp4 + raw .264/.265/.hevc) and
  `/mldata/tracking_original` (~56 GB, ~950 mp4 + json annotations). They are
  disorganised and many are already compressed, so tests are often transcodes.
  **Rule: a clip may only be used for test points at ≤ 50% of its source
  bitrate.** The harness enforces this from a clip inventory (path, resolution,
  fps, source bitrate, content class). It is a curated subset, not the whole
  pile.

Still open: target fps for single-core 1080p (30?), on which reference CPU;
where the clip set lives; questions 4, 6 and 7 below.

## 10. Original open questions

1. Is the encoder also expected to run in WASM (e.g. browser-side camera
   capture), or only native? This changes how much we care about WASM encode
   speed.
2. Priority order between HEVC and AV1? (Browser support favours AV1; hardware
   decoders on some targets favour HEVC.)
3. Threading budget: are encode speed comparisons single-threaded, or "N cores
   vs openh264 with N cores"?
4. Are 10-bit, 4:4:4, or alpha ever needed? (Assuming no.)
5. Is a real in-house camera/drone clip set available for evaluation?
6. Does "decoder only decodes our streams" also apply to the native side, or will
   native receivers use hardware decoders?
7. What error-resilience/packet-loss model is the transport (WebRTC? custom WS/
   WebTransport?), since that drives intra-refresh/LTR design?
