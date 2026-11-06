# nanocodec — encoder design plan (v0.1, 2026-11-06)

Companion to `DESIGN_NOTES.md` (goals, decisions) and `CLAUDE.md` (code rules).

Inputs to this plan:
- a code study of openh264 and kvazaar;
- a code study of x265 (ideas only, GPL) and SVT-AV1;
- the libwebrtc / libaom / libvpx real-time configurations;
- Meta's AV1 RTC write-ups;
- a literature survey;
- the earlier HEVC attempt in `/mldata/benchmarks/preview-codecs-nov05`.

Numbers marked **[lit]** are published and not yet reproduced by us.
**[verify]** means unconfirmed.

---

## 0. The plan in one page

1. **Measure before building (Phase 0).** Build the evaluation harness and run
   every anchor encoder, in the same low-delay single-core setup, on our own clips.
   This sets the real bar: openh264's ms/frame on each machine, and how much
   HEVC/AV1 fast encoders gain over it on *our* content.
2. **Use the structure every production real-time encoder uses**
   (libaom/libvpx RT, SVT-AV1 low-delay, openh264). It is not the RD-search
   structure of the HEVC reference encoder, kvazaar or x265:
   - one cheap analysis pass on source frames;
   - motion estimation once;
   - block-size choice from statistics;
   - a single "non-RD" decision pass that also writes the bitstream.

   The earlier attempt trimmed kvazaar's RD search and stalled at about 3×
   openh264. x265's fast presets are 6–8× it for the same structural reason.
3. **Spend compression effort where camera content pays.** In rough order:
   - skip/merge on static areas;
   - cyclic-refresh AQ (lower QP on static blocks);
   - the hierarchical-P QP cascade;
   - a long-term reference as a background frame;
   - large blocks;
   - real CABAC / multi-symbol coding with proper rate tables;
   - in-loop filters (SAO / CDEF).
4. **One shared engine, three thin back ends.** They are brought up in lockstep:
   - H.264: true High profile, which alone should beat openh264's CAVLC default;
   - HEVC: kvazaar's modules, rewritten;
   - AV1: the libwebrtc/libaom-RT tool subset, with SVT-AV1 and libaom
     modules.
5. **Resilience and rate control are first-class from the start:**
   - temporal layers, LTR + ACK/invalidate feedback, GDR intra refresh, and a
     keyframe-on-request fallback chain;
   - one-pass CBR/VBV with a hard frame-size cap and per-frame metadata.

**Realism check.**
- Meta's in-house AV1 RTC encoder gets **≥20%** savings over H.264 at about H.264
  complexity, and more only at higher complexity **[lit]**. Stock libaom RT
  costs about 5× H.264 CPU.
- libaom RT speed 8 gives about 22% over x264 **[lit]**.
- openh264 is weaker than x264 (CAVLC, no 8×8 transform, no RD), which helps us.

Expectation:
- ≥30% at <2× is **plausible on static/surveillance content**;
- **20–30% is more likely on bodycam/drone content**.

The plan therefore reports results per content class from day one.

---

## 0a. SVT-AV1 real-time is the primary guide (decided 2026-11-06)

Measured on our clips (quick suite, 720p30, single pinned core on the PC):

| Encoder | BD-rate vs openh264-baseline (PSNR-YUV / VMAF-NEG) | CPU vs openh264-baseline |
|---|---|---|
| SVT-AV1 M12 `--rtc` | −48.6% / −51.9% (crowd only −17%) | 1.24× (bodycam), 1.48× (crowd) |
| SVT-AV1 M13 `--rtc` | −46.5% / −50.5% | 1.00×, 1.46× |
| x265 ultrafast / kvazaar ultrafast | about −45% / −50% | 6–7.5× |

Mark: "SVT-AV1 is truly excellent … use that as your primary guide. There is
no reason to be worse."

Consequences:
- **The bar for our AV1 back end is SVT-AV1 M12 rtc:** equal or better
  BD-rate at equal or lower CPU, on every content class, on both platforms.
  openh264 remains the H.264 bar.
- **SVT-AV1's real-time pipeline is the reference architecture** for the
  shared engine. Its ME/HME, statistics-driven partitioning (PD0/light PD),
  mode-decision stages, early exits, CDEF/loop-filter decisions and real-time
  rate control are adopted in design unless measurement shows a better
  choice. It is BSD-3, so we may reimplement its algorithms directly (with
  attribution).
- **HEVC from the same engine** should land close to SVT-M12-class efficiency
  minus the format gap (§5 of DESIGN_NOTES: about 5–10%), at similar speed.
  x265/kvazaar show HEVC's current gap is engineering, not format.
- **Every comparison report includes SVT-AV1 M12 (and M13) as a reference
  line**, next to openh264.
- **Milestone order (Mark, 2026-11-06): first reach ~parity with SVT M12**
  (BD-rate and speed) by reimplementing its pipeline closely. Only then look
  for ways to beat it (camera-specific tools, crowd content, LTR/background).

## 1. Lessons carried forward

| From | Lesson | Consequence here |
|---|---|---|
| Earlier attempt (patched kvazaar) | RD search trimmed bit by bit stalls at about 3×; per-CU real RD cost is the killer | Non-RD decisions by design; real distortion/rate only on the final 1–2 candidates |
| Earlier attempt | Cheap split threshold was the biggest single lever; deferred sub-pel was worth 10–25%; reduced intra set was worth 10–15% | Built in from the start (§3.4–3.5) |
| Earlier attempt | Intra frames were 16–35% of CPU at GOP 6 | Intra frames get their own fast path; long GOP + GDR instead of periodic IDR |
| Earlier attempt | Naive background skip cost +60% bitrate on a static clip; offline decision trees didn't help; results overfit to some clips (bodycam2, night) | Every heuristic needs a train/validate split; held-out test set is sealed; the static path must be quality-guarded |
| Earlier attempt | No real BD-rate, no VMAF, 5 fps / 288p clips, RC noise in the comparisons | §6: fixed-QP sweeps, proper BD-rate, multiple metrics, 720p/1080p at native fps |
| Earlier attempt | kvazaar marked disposable frames TRAIL_R / TID 0 | Our reference manager owns temporal-ID / nal_ref signalling; layer-drop decode is a test |
| kvazaar | Fast coefficient-cost table only below QP 28; our QP range (about 30–38) hits full CABAC counting | Table-driven rate estimates valid for all QPs |
| kvazaar | `bipred=1` turns low-delay P frames into B | We emit real P slices only |
| openh264 | CAVLC default, no 8×8 transform, rate model ignores CABAC, skip only tried next to skipped neighbours, crude RC, no intra refresh | These are our H.264 margins |
| openh264 | Pre-analysis (background map, AQ, scene cut, quadrant-SAD partition hint) + LTR feedback API | Adopt both |
| SVT-AV1 RTC / libaom RT | ME stats → block-size choice → single light pass; variance-based partitioning; source-SAD skips; DC-only intra in P at top speed; CDEF/LF strength from Q | This is the core decision architecture |
| libwebrtc / Meta | 1-pass CBR, small VBV, keyframe cap, cyclic refresh, LTR + ACK, adaptive temporal layers, speed per temporal layer | Rate control + reference manager design |
| Hardware encoders / x264 / Sunshine | GDR combined with reference invalidation is a known source of bugs | Reference manager is designed for it explicitly and tested |

---

## 2. Frame pipeline

```
 input frame
   │
   ├─ 1. Pre-analysis  (shared, src/analysis)
   │     ¼/½-res pyramid · per-8×8 SAD vs previous source, variance, flatness
   │     noise level · global change score · static/background map · global motion fit
   │
   ├─ 2. Frame planning (shared, src/encoder)
   │     reference manager: temporal layer, refs, LTR marking, GDR column
   │     rate control: frame QP / λ, per-block QP map (AQ + cyclic refresh)
   │
   ├─ 3. Motion estimation (shared, src/analysis)
   │     hierarchical, on source frames, 8×8 grid → aggregated 16/32/64 costs
   │
   ├─ 4. Block decisions + coding (shared driver, codec ops)
   │     per CTU/SB/MB: size choice from stats → candidate eval → transform/quant/recon
   │     → entropy write immediately (single pass)
   │
   ├─ 5. In-loop filters (codec ops): deblock · SAO / CDEF
   │
   └─ 6. Output: bitstream units + per-frame metadata; RC update; reference update
```

### 2.1 Pre-analysis (shared)

openh264's VAA pass extended with SVT/libaom-style source statistics.

**Pyramid and per-block statistics**
- ½ and ¼ resolution pyramid; the ¼ level is reused by ME and intra
  shortlisting.
- Per 8×8 block, against the previous **source** frame:
  - SAD, variance, mean;
  - "static" flag (SAD and sub-block SAD spread under thresholds; openh264's
    `BackgroundDetection` logic plus a chroma guard).

**Frame-level estimates**
- Noise level: from the variance of the flattest blocks. It drives deadzone
  and AQ, and the optional denoiser (DESIGN_NOTES §6.4a).
- **No scene cuts:** input is live camera video (Mark, 2026-11-06). Instead, a
  cheap *global change* score (frame mean-luma jump + fraction of high-SAD
  blocks) catches the abrupt changes that do happen: IR day/night switches,
  auto-exposure jumps, PTZ moves. It triggers the wide seed search and resets
  temporal predictors; it never forces a keyframe.
- Global motion: least-squares fit of the coarse pyramid MVs (translation +
  zoom). It is a predictor everywhere, and in AV1 it can later become a global
  motion model.

**Speed hint**
- Partition hint per 16×16: the quadrant-SAD pattern (openh264).

### 2.2 Reference manager + GOP (shared, codec-specific signalling)

**Model.** A small set of abstract **reference buffers**: N short-term + up to 2
LTR. Each frame states which buffers it reads and which it updates. This
mirrors the WebCodecs "manual scalability" proposal and maps to:
- H.264 sliding window + MMCO/LTR;
- HEVC RPS + TemporalId;
- AV1 `ref_frame_idx` / `refresh_frame_flags`.

**Patterns.**
- L1T1, L1T2 and L1T3 hierarchical-P, plus "manual".
- The layer count can change mid-stream without a keyframe.

**LTR.**
- Periodic high-quality anchor frame marked LTR. It doubles as the background
  reference for static scenes.
- LTRs are referenced for recovery only after the receiver ACKs them.

**Recovery chain** on `invalidate(first,last)` or a loss report:
1. predict from an ACKed LTR or another still-valid reference;
2. otherwise start a GDR sweep;
3. otherwise IDR.

The GDR + invalidation interaction is designed and tested explicitly; it is a
known source of bugs in x264 and NVENC.

**GDR intra refresh.**
- Column sweep over K frames.
- MVs in the refreshed region are clamped so they don't reference
  un-refreshed area.
- The frame where the sweep completes is marked as a recovery point.

**MoQ-compatible policy.** "Recovery only by IDR/GDR starting a new group", so
recovery never references a frame from an earlier group.

**Per-layer effort.** TL0/LTR frames get more search effort, top-layer frames
less (libvpx does speed 7/8 per layer).

### 2.3 Rate control (shared)

**Base model.**
- One-pass, no lookahead.
- R-λ model (bits = α·bpp^β, kvazaar / Li et al.). An alternative to try is
  SVT-RTC's ME-distortion model (bits ≈ k·dist·√q_ref/q²), which uses our ME
  output directly.
- Correction factors per temporal layer.
- QP cascade per layer: start from offsets of +1/+2/+3 for TL0/TL1/TL2 and tune.

**Buffer and frame-size limits.**
- VBV with a configurable size (default about 500 ms).
- Keyframe/recovery-frame cap, default 3× the average frame
  (libwebrtc `MAX_INTRA_BITRATE_PCT=300`).
- Hard `max_frame_bytes`.
- Per-row QP correction (openh264 GOM / x265 row VBV).
- At most one re-encode of a frame at higher QP if it would overflow; otherwise
  drop the frame, with a cap on consecutive drops.
- Avoid undershoot: it misleads the transport's bandwidth estimation.

**AQ.**
- Variance AQ with a noise floor, so noise isn't treated as texture.
- **Cyclic refresh** (libaom aq-mode 3): about 10–15% of static / low-SAD blocks
  per frame get a QP boost, chosen round-robin. Off on global changes (above)
  and on TL>0.
- This is the lookahead-free substitute for mbtree/cutree, and probably the
  largest single quality lever for surveillance content.

### 2.4 Motion estimation (shared)

Runs **once per frame on source frames**, on a fixed 8×8 grid.

**Coarse search.**
- At ¼ resolution, small range, seeded by the global motion and the co-located
  MVs.

**Full-resolution integer search (EPZS-style).**
- Candidates:
  - zero MV;
  - left / top / top-right MVs;
  - co-located MV and its right/below neighbours from the previous frame;
  - global MV;
  - coarse MV.
- Early exit when cost < 0.9 × the median of the neighbours' costs (openh264).
- Otherwise a small diamond or hexagon search with a 5% improvement early stop
  (kvazaar).
- Uses a 4-way SAD kernel.

**Outputs per 8×8.**
- best MV, its SAD, second-best cost, and the variance of the residual.

**Aggregation to larger blocks.**
- 16/32/64 costs are aggregated from the 8×8 results (SVT-AV1); each larger
  block has a best MV and a cost-uniformity measure.

**Per-codec refinement in step 4.**
- Codecs refine with their own MV predictors and reconstructed references.
- Sub-pel only on the final 1–2 candidates: half-pel incl. diagonals, then
  quarter-pel H/V, 4 positions per SATD kernel call (kvazaar). Use a bilinear
  shortlist then the exact filter (the earlier attempt gained 5–6%).
- Literature cost of sharing MVs across codecs is about 2.6–3.8% **[lit]**. Our
  per-codec refinement claws most of this back.

**References.** One reference by default. LTR and a second reference are only
tried when cheap statistics say so (static block → LTR).

### 2.5 Block decisions (shared driver + codec ops)

The decision runs top-down and is non-RD.

**1. Static fast path, before anything else.** It applies when the block is
static in pre-analysis, the chroma guard passes, and the predicted skip cost is
low. The codec then builds its skip/merge-0 candidate and checks that it
quantises to zero residual. If so, code SKIP and stop.

The quality guard is mandatory. The earlier attempt's unguarded background skip
cost +60% bitrate.

**2. Choose a size from statistics** (SVT-AV1 "light PD0" / libaom variance
partitioning).
- Inputs:
  - the aggregated ME cost per candidate size;
  - variance / uniformity;
  - the co-located block's size in the previous frame of the same layer;
  - the QP-dependent bias towards larger blocks.
- Output: one size. A ±1 depth check runs only when uncertainty is high
  (costs close together).
- Free early exits:
  - no residual → don't split;
  - children's accumulated cost > parent → stop.
- Fast path for highly static frames: a fixed partition (libaom speed 11 uses a
  fixed 32×32).

**3. Candidate set at the chosen size.**
- skip/merge candidates (best 2, SATD-ranked);
- ME-refined inter;
- intra only if the inter cost is above a threshold (kvazaar: cost/pixel < 8
  skips intra). Intra modes come from a shortlist: DC/planar/H/V +
  most-probable modes + the pre-analysis best; DC only at the top speed tier.

**4. Rank by SATD + λ·rate_estimate** using table-driven rates. Then transform,
quantise and reconstruct only the top 1–2, compare with SSD + table rate, and
keep the winner.

**5. Quantisation.**
- Deadzone quantisation with a noise-aware deadzone.
- Coefficient elimination: the openh264 / JVT-O079 rules, i.e. drop isolated
  ±1 coefficients.
- RDOQ only as an optional higher-effort tier, not the default.

**6. Entropy-code immediately**, and update the context state.

All codec-specific knowledge goes through the `CodecBackend` trait (§2.6). The driver
never sees syntax.

### 2.6 Codec backend interface (sketch)

```rust
//! crates/nc-encoder/src/backend.rs — the only interface the shared engine
//! sees. Each codec crate implements it.

pub trait CodecBackend {
    // geometry
    fn max_block_log2(&self) -> u8;                         // 4 (MB), 6 (CTU64/SB64)
    fn size_allowed(&self, log2_size: u8, shape: BlockShape) -> bool;

    // prediction
    fn merge_candidates(&self, blk: &Block, out: &mut ArrayVec<MvCand, MAX_MERGE>);
    fn mv_predictors(&self, blk: &Block, out: &mut ArrayVec<Mv, MAX_MVP>);
    fn intra_shortlist(&self, blk: &Block, analysis: &BlockAnalysis,
                       out: &mut ArrayVec<IntraMode, MAX_INTRA>);
    fn predict_inter(&self, blk: &Block, mode: &InterMode, dst: &mut PlaneViewMut);
    fn predict_intra(&self, blk: &Block, mode: IntraMode, dst: &mut PlaneViewMut);

    // rate estimation (table driven, no trial entropy coding)
    fn rate_mode(&self, blk: &Block, mode: &Mode) -> Bits;
    fn rate_mv(&self, blk: &Block, mv: Mv, pred: Mv) -> Bits;
    fn rate_coeffs_estimate(&self, tx: &TxBlock) -> Bits;

    // residual path
    fn transform_quant_recon(&mut self, blk: &mut Block, residual: &[i16]) -> TxResult;

    // commit + bitstream
    fn begin_frame(&mut self, plan: &FramePlan);
    fn write_block(&mut self, blk: &Block);
    fn end_frame(&mut self, out: &mut Vec<u8>) -> FrameInfo;
    fn loop_filter_frame(&mut self, recon: &mut Picture);
}
```

This is a sketch; the real interface will be shaped by the lockstep bring-up.
It is a trait with static dispatch per codec (generic engine instantiated per
backend), so the hot paths inline. The H.264 macroblock is handled by
`max_block_log2 = 4` plus allowed sub-partitions.

### 2.7 Back-end subsets and sources

**H.264, true High profile.**
- Encoding:
  - CABAC with a CABAC-aware rate model;
  - 8×8 transform and I8×8;
  - partitions 16×16/16×8/8×16/8×8, no sub-8×8;
  - P only, 1 reference (+LTR).
- Prediction:
  - diagonal half-pel;
  - skip not gated on skipped neighbours.
- Optional CAVLC Constrained Baseline mode for maximum decoder compatibility.
- Sources: openh264 MB loop ideas, MV/skip prediction, Combined3 intra kernels,
  deblocking, CAVLC; CABAC per spec.

**HEVC Main.**
- Block structure:
  - CTU 64 (32 at ≤480p — to evaluate);
  - CU 64→8, 2N×2N only, TU = CU (+ one split for intra);
  - no AMP/SMP.
- Prediction and coding:
  - merge (2–3 candidates) + AMVP + TMVP;
  - 1 reference (+LTR);
  - sign hiding on.
- Filters: deblock + SAO (edge offset + merge first; strength chosen cheaply).
- No RDOQ in the default tier. P slices only.
- Sources: kvazaar CABAC, bit-cost tables, coding-tree writer, merge/AMVP/TMVP,
  intra, transforms, SAO, deblock, headers/RPS, low-delay GOP generator. All are
  rewritten to house style with BSD-3 attribution.

**AV1 Main 8-bit 4:2:0.** The libwebrtc/libaom-RT subset.
- Block structure:
  - SB64;
  - square partitions (NONE/SPLIT; HORZ/VERT later if they pay);
  - no 4×4.
- Prediction:
  - intra DC/V/H/directional without angle delta; no CfL, filter-intra or
    palette;
  - single reference (+LTR via a ref slot); no compound, OBMC or warped motion
    (global motion later);
  - EIGHTTAP_REGULAR only.
- Transforms: DCT_DCT, largest TX on P frames, TX ≤ 32.
- Filters:
  - loop filter and CDEF strength from Q, with a 2–3 strength CDEF search;
  - no loop restoration.
- Entropy: no CDF update inside P frames (decoder speed + simplicity).
- Sources:
  - SVT-AV1: range coder, CDF tables, CDEF, MC/convolve, SAD/SATD;
  - libaom: cyclic refresh, RT speed features as reference;
  - dav1d: inverse transforms and the decoder side;
  - SVT `RTC_BUILD`/`MINIMAL_BUILD` as the reference for what can be compiled
    out.

### 2.8 Speed tiers

There is one ladder, not 40 knobs. The earlier attempt's knob sprawl was a
lesson.

| Tier | Changes vs the tier above |
|---|---|
| `fast` (default) | everything above |
| `faster` | DC-only intra in P frames, no ±1 depth refinement, half-pel only on the top layer |
| `fastest` | fixed partition on static frames, no SAO/CDEF search (strength from Q only) |
| `better` | ±1 depth always, 2 references, RDOQ-lite, wider sub-pel |

Speed is also set per temporal layer automatically. An adaptive controller can
step the tier down when the latency budget is missed (Meta, libwebrtc).

### 2.9 SIMD

- 128-bit-first intrinsics. NEON and WASM SIMD128 are both 128-bit; AVX2 widens
  the hot kernels.
- Kernel list in priority order:
  1. SAD (incl. 4-way);
  2. SATD/Hadamard;
  3. sub-pel interpolation (H.264 6-tap, HEVC 8-tap, AV1 8-tap);
  4. forward/inverse transforms;
  5. quant/dequant;
  6. intra predictors;
  7. deblock / SAO / CDEF;
  8. pyramid downscale;
  9. variance.
- Dispatch: a per-instance table of function pointers in nc-dsp, filled at init
  from runtime CPU detection (`is_x86_feature_detected!`; NEON is baseline on
  aarch64; SIMD128 chosen at build time for wasm32). No globals.
- Every kernel has a scalar Rust reference and a checkasm-style bit-exactness
  test (nc-checkasm). `unsafe` lives only in these kernels.

---

## 3. Public API (sketch)

The Rust API (`nc-encoder`) is the primary interface. `nc-capi` exposes the
same thing as a C ABI for embedding (C/C++/cgo); shown here in its C form:

```c
nc_encoder *nc_encoder_create(const nc_encoder_config *cfg);
/* cfg: codec, width/height/fps, bitrate, vbv_ms, max_frame_bytes, keyframe_cap_pct,
        temporal_pattern (L1T1/L1T2/L1T3/manual), speed_tier, gdr_period,
        recovery_policy (LTR_FIRST | GDR_ONLY | IDR_ONLY), denoise (off/auto) */

int nc_encode(nc_encoder *, const nc_picture *in, const nc_frame_options *opt,
              nc_packet *out);
/* opt:  force_key, force_gdr, qp_override, ref_buffers/update_buffer (manual),
         mark_ltr */
/* out:  bitstream bytes + metadata: frame_id, temporal_id, refs used, is_ltr,
         is_recovery_point, discardable, qp, dropped */

void nc_ack_frame(nc_encoder *, uint32_t frame_id);
void nc_invalidate_frames(nc_encoder *, uint32_t first, uint32_t last);
void nc_request_recovery(nc_encoder *, nc_recovery_kind);
int  nc_set_rate(nc_encoder *, uint32_t bitrate, float fps);
```

The per-frame metadata is enough for a wrapper to build:
- the AV1 dependency descriptor;
- H.264/HEVC frame marking;
- MoQ group/subgroup mapping;

without parsing the bitstream.

---

## 4. Evaluation suite and methodology

### 4.1 Clip corpus

**Inventory** (`eval/inventory.json`, built by a script):
- ffprobe every file in `/mldata/video` and `/mldata/tracking_original`;
- record path, codec, resolution, fps, duration, **source bitrate**, hash;
- auto-classify content: static / pan / handheld-bodycam / drone / crowd /
  low-light (from pre-analysis stats: global motion, SAD distribution, mean
  luma, noise estimate);
- Mark reviews the classification.

**Curated set** of about 40 clips. Each is 10 s at native fps (25/30) and
converted once to raw YUV 4:2:0 with a recorded hash.
- Resolution mix: 360p / 720p / 1080p, mainly 720p.
- **Balanced by class:** static, bodycam, drone, crowd/busy, low-light, pan.
- The earlier attempt's clips (busy, night, road, crowd/MOT20, bodycam, office,
  static) are included, re-extracted at 720p from their sources
  (`iteration/inputs.json`).

**Splits.**
- `train` (about 50%): tuning heuristics and thresholds.
- `val` (about 25%): checked on every heuristic change.
- `test` (about 25%): **sealed**, used only at milestones. The earlier attempt
  showed overfitting to individual clips.

**Synthetic-noise set.**
- Clean daylight clips + calibrated sensor noise (signal-dependent shot noise +
  read noise, at several gains).
- Scored against the clean original (DESIGN_NOTES §6.4a).

**Bitrate rule.** No test point above **50% of the clip's source bitrate**. The
harness enforces this from the inventory and drops or clamps RD points.

### 4.2 Anchors

All anchors use the same settings: low-delay P, no B-frames, no lookahead, a
single thread pinned to one core, the same frame count.

| Anchor | Config | Role |
|---|---|---|
| **openh264-baseline** | Constrained Baseline, CAVLC, `MEDIUM_COMPLEXITY`, minimal extras (§4.2.1) | **The bar for headline targets** |
| **openh264-high** | CABAC (labelled High), `HIGH_COMPLEXITY`, all analysis on (§4.2.1). Note: openh264 has **no 8×8 transform / I8×8**, so this is the best openh264 can do | Stricter bar; reported alongside every headline number |
| x264 | ultrafast / superfast / veryfast, `--tune zerolatency` | Reference point (not a target) |
| kvazaar | ultrafast / superfast, low-delay P GOP, `bipred 0` | HEVC reference |
| x265 | ultrafast, zerolatency | HEVC reference |
| SVT-AV1 | fastest low-delay presets (M10–M13) | AV1 reference |
| libaom | realtime, cpu-used 8 / 10 / 11, aq-mode 3 | AV1 RTC reference (closest to our design) |

The temporal structure is matched where an anchor supports it (hierarchical-P
in openh264 and libaom). It is reported separately where it can't be matched
(x265 has no hierarchical-P).

#### 4.2.1 openh264 baseline configs

**Two openh264 anchors** (Mark, 2026-11-06): a minimal Baseline config and a
best-effort "High" config. Every result is reported against both.

**openh264-high:** the openh264-baseline settings below, except
`iEntropyCodingModeFlag = 1` (CABAC, labelled High profile),
`HIGH_COMPLEXITY`, and AQ / scene-change / background detection on.
openh264 cannot do the 8×8 transform or I8×8 (confirmed in its source), so for
a "true High profile" H.264 reference we use x264 (superfast/veryfast,
zerolatency) as an external reference point.

**openh264-baseline** (the bar for the headline targets; settings left to our
judgement):

| Setting | Value |
|---|---|
| Usage / complexity | `CAMERA_VIDEO_REAL_TIME`, **`MEDIUM_COMPLEXITY`** |
| Profile / entropy | Constrained Baseline, CAVLC |
| AQ, scene-change, background detection | openh264 defaults (on) |
| Denoise, LTR | off |
| Frame skip | off (so frame counts match for metrics) |
| Threads | 1 |
| Temporal structure | matched to ours per test (L1T1 / L1T2 / L1T3 hierarchical-P) |
| RC | fixed QP for BD-rate sweeps; `RC_BITRATE_MODE` for RC runs |

**Secondary: the product "preview" configuration** (one use case, from Mark):

| Setting | Value |
|---|---|
| Profile | `PRO_BASELINE`; level chosen by openh264 |
| Entropy coding | CAVLC (`iEntropyCodingModeFlag = 0`) |
| Usage | `CAMERA_VIDEO_REAL_TIME` |
| Complexity | `LOW_COMPLEXITY` |
| Rate control | `RC_BITRATE_MODE` (variable bitrate around a target) |
| Threads | 1 per encode (streams are spread across a pool) |
| Denoise, AQ, scene-change detection, LTR | all **off** |
| Background detection | **on** |
| SPS/PPS ids | `CONSTANT_ID` (otherwise a new SPS id at every IDR makes the CMAF writer cut a segment every GOP) |
| Layers | 1 spatial layer; I420 input |
| Size | aspect-fit within 512×512 |
| Frame rate | about 6 fps (min interval 0.17 s); the real sampling rate is passed to openh264, since its per-frame budget is target ÷ fps |
| GOP | 5 frames. On a still scene, after 2 s the GOP doubles and fps halves; the first motion snaps both back |
| Temporal layers | 2: alternate frames are non-reference, so they can be dropped |
| Bitrate | 256 kbps target, 512 kbps ceiling |
| QP | 18–38 |
| Frame skip | off, so every preview frame stays matched to its analytics frame |

**This "preview" operating point differs a lot from the 360p–1080p / 25–30
fps assumptions elsewhere in the plan:**
- **Intra dominates on this path only.** An IDR roughly every 0.8 s means
  I-frames are a large share of bits and CPU (the earlier attempt measured
  16–35% CPU at GOP 6). GOP 5 is unusually short. **The normal case is one
  I-frame every 2–15 s** (Mark, 2026-11-06), so the primary test config uses
  long intra periods (e.g. 2 s, 10 s), and the intra fast path matters less
  there.
- **At 6 fps, motion between frames is large**, so temporal prediction is
  weaker. ME range and the global-motion seed matter more; static scenes still
  benefit hugely.
- **Frame dropping must be disableable.** Every input frame produces an output
  frame (analytics matching), so rate control must hit targets by QP alone.
- **GOP/fps adapt on still scenes.** The encoder API must allow changing fps
  and GOP mid-stream without disruption.
- **CMAF segmenting** (if each segment must start with an IDR) conflicts with
  GDR/LTR-based recovery on this path: see open questions.
- The evaluation suite covers **both operating points**, weighted
  (Mark, 2026-11-06):
  - **720p "live" is the normal / primary case**: **720p30**, about 500 kbps. Headline numbers come from here, with 360p and
    1080p as secondary.
  - **≤512 px, ~6 fps "preview"** (GOP 5, 2 TL, about 256 kbps) is the
    **low-end** operating point. It is reported separately and must not regress,
    but the encoder isn't tuned around it.

Implications:
- The headline targets are measured against **openh264-baseline**:
  "level with openh264" for H.264, and <2× time with ≥30% BD-rate for
  HEVC/AV1. Every number is also reported vs **openh264-high**. Our H.264
  back end should aim to beat openh264-high too, since it has CABAC *and* 8×8.
  The preview config is reported as a separate use case.
- For fixed-QP BD-rate sweeps, the same config with RC off and a fixed QP. The
  `RC_BITRATE_MODE` config is used for the rate-control comparison runs.
- Production delivery currently goes through a **CMAF writer**. Our encoder
  must keep parameter-set ids constant across IDRs (same VPS/SPS/PPS, AV1
  sequence header unchanged), so segmenting behaves the same.

### 4.3 Rate–distortion measurement

**Primary BD-rate runs.**
- **Fixed-QP sweeps, 6 points per clip per encoder.**
- QPs chosen per encoder so that the curves overlap in quality and the range
  covers about 150–800 kbps at 720p (scaled by pixel count). Each point must be
  ≤ 50% of the source bitrate.
- Fixed QP isolates coding efficiency from rate control.

**Rate-control runs (separate).**
- CBR at 3 target bitrates.
- Report:
  - bitrate accuracy;
  - VBV violations;
  - max/mean frame size;
  - keyframe/recovery frame size;
  - dropped frames;
  - quality variance over time.

**BD-rate method.**
- Piecewise-cubic / Akima interpolation over the overlapping range (the JVET /
  AOM CTC practice; the "Bjøntegaard Bible" pitfalls paper **[lit]**).
- Log-domain transforms for saturating metrics.
- Results are reported **per clip, per content class, and overall**. An overall
  number alone hides class-dependent results.

**Metrics.**
- Primary:
  - PSNR-YUV with 6:1:1 weighting;
  - **VMAF-NEG** (immune to enhancement gaming);
  - **XPSNR** (ffmpeg filter).
- Secondary:
  - VMAF;
  - MS-SSIM;
  - ColorVideoVDP **[verify tooling]**.
- **Tooling:** libvmaf (CUDA build on the PC if available) and ffmpeg filters.
  The harness verifies that every decoded output matches the encoder's
  reconstruction before scoring.
- **Subjective:** a side-by-side viewer page (WebCodecs + our WASM decoder) for
  milestone reviews, especially low-light and the static-skip quality guard.

### 4.4 Speed measurement

- **Platforms:** Ryzen 9 5950X (AVX2) and the Jetson Orin Nano (NEON). WASM runs
  under node on the PC (Emscripten, SIMD128, single thread).
- **Method:**
  - pin to one core (`taskset`);
  - fixed frequency where possible (PC: performance governor and turbo off if
    allowed; Jetson: `jetson_clocks` / fixed nvpmodel);
  - warm-up run, then the median of ≥5 runs;
  - interleave A/B order to cancel drift (ABBA);
  - report `perf stat` instructions + cycles alongside time.
- **Metric:** encode ms/frame and **ratio to openh264 on the same machine and
  clip**. The target "< 2×" is evaluated as that ratio, per platform.
- **Profile** at every milestone with `perf record`, not gprof.

### 4.5 Correctness and conformance

- **Conformance with standard decoders is a hard gate, not a periodic check.**
  - **Every** bitstream the harness produces (quick suite, full suite, unit
    and resilience tests) is decoded by independent standard decoders:

    | Codec | Decoders |
    |---|---|
    | H.264 | ffmpeg/libavcodec + JM reference decoder |
    | HEVC | ffmpeg/libavcodec + HM reference decoder |
    | AV1 | ffmpeg with libdav1d + libaom `aomdec` (reference) |

  - Their output must be **bit-exact** (MD5 per frame) against our encoder's
    reconstruction **and** our own decoder's output. A three-way match, or the
    run fails.
  - Any decode error, warning, or mismatch fails CI. No metric is computed
    on a stream that hasn't passed.
  - Reference-decoder strictness matters: JM/HM/aomdec catch syntax errors
    that the more forgiving ffmpeg conceals. Both kinds of decoder run.
  - Loss/resilience tests: the streams *after* simulated frame drops (layer
    drop, LTR recovery, GDR) must also decode cleanly from each recovery point.
  - Stream analysers for debugging: ffprobe `-show_frames`, the HM/JM trace
    output, aomanalyzer **[verify availability]**.
- **Browser:** periodic decode through WebCodecs in Chrome (and Firefox/Safari
  where supported), compared against our reconstruction.
- **Temporal layers:** after dropping TL>0 frames, the base layer still
  decodes bit-exactly.
- **Resilience simulation:**
  - drop frames per a loss model (random + bursty), feed back ACK/invalidate
    with a delay;
  - measure frames until recovery, bits spent on recovery, and quality during
    recovery;
  - compare LTR-first vs GDR vs IDR policies.
- **Kernels:** nc-checkasm (every SIMD kernel vs its scalar Rust reference).
- **Sanitizers and fuzzing:** ASan/UBSan builds in CI; fuzz the decoder.
- **Feature-off identity:** disabling an optional tool reproduces the previous
  bitstream exactly (catches accidental coupling).

### 4.5a Diagnostics: explaining *why* we lose

Every result must be explainable. Where nanocodec does worse than an anchor
(a clip, a class, a frame range), we can drill down to the cause without
re-running anything heavy.

**Kept per encode (results DB + work dir):**
- The bitstream itself (small), so any point can be re-decoded and inspected.
- **Per-frame data:** bytes, frame type, temporal layer, QP (base and average),
  per-frame PSNR-Y/U/V, VMAF-NEG and XPSNR. Sources: our encoder's stats
  output; `ffprobe -show_frames` / packet sizes for anchors; per-frame metric
  output from libvmaf and our own PSNR code.
- **From our encoder only:** an optional per-block stats dump. It records
  block size and partition, mode (skip/merge/inter/intra + intra mode), MV and
  reference, QP, bits spent (estimate + actual), distortion, and which
  heuristic or early exit made the decision (each heuristic carries an ID). This
  is how a loss gets traced to a specific shortcut.

**Drill-down tool:** `python3 -m nceval explain --clip X --encoder ours --vs ANCHOR`.
- **RD curves** for each metric, with the BD-rate per segment of the curve
  (low/high rate).
- **Matched-rate timeline:** per-frame bits and quality for both encoders at
  equal bitrate. It shows *where* the loss is (keyframes? after motion? lighting
  changes? higher temporal layers? recovery?).
- **Rankings:** worst frames, and worst spatial regions (per-block quality
  difference heatmap).
- **Our encoder's choices** on those frames: overlays of partition, mode, MV,
  skip and QP, plus a heuristic-hit histogram ("early-exit E3 fired on 40% of
  blocks in the bad region").
- **Visual check:** a side-by-side frame viewer (HTML, or ffmpeg-rendered
  stacks) for the worst frames, so a metric loss can be confirmed by eye.
- **Anchor internals where available:** anchor partitions and MVs via ffmpeg
  `codecview` / HM/JM trace output, to see what the anchor did differently in
  the same region.

**Standard stats map for every encoder, anchors included** (Mark's idea).
It is extracted *decoder-side* from the bitstream, so it works the same for
any encoder. One common schema:
- per block: position/size, mode class (skip/merge/inter/intra), intra mode,
  MV + ref, QP, transform size, bits (where available);
- per frame aggregates: % area by mode class and block size, bits split by
  category (headers / modes / MVs / coefficients), MV statistics.

Sources by codec, easiest first:

| Codec | Source | Effort |
|---|---|---|
| AV1 | libaom built with `CONFIG_INSPECTION` + `CONFIG_ACCOUNTING`: its `inspect` tool gives per-block modes/MVs/tx/qindex as JSON, and *bits per syntax element per block* | small |
| H.264 | ffmpeg `export_mvs` + `-debug mb_type+qp` for modes/MVs/QP; JM trace build for per-MB bits | medium |
| HEVC | HM decoder bit statistics (`DECODER_DEBUG_BIT_STATISTICS`: bits by syntax element / CU size / type, aggregated); per-CU modes/MVs need an HM trace patch or a small extraction tool | larger |

Our own decoders will emit the same schema natively for streams within our
subset. This lets a loss be compared like-for-like: e.g. "the anchor puts 70%
of the static area in 64×64 skip, we only manage 40%", or "we spend 2× the
MV bits".

**Feature attribution:** "feature-off" runs (§4.5) on the losing clips
measure what each tool or heuristic is worth there. Combined with the
heuristic-hit histogram, that usually identifies the culprit.

### 4.6 Process and tracking

- Results database (SQLite) keyed by commit, config, clip, platform.
- A script produces BD-rate/speed tables and a dashboard.
- **Quick suite** (8 clips, 3 QPs, short) under 5 minutes on the PC, for every
  change. **Full suite** nightly or per milestone, incl. the Jetson.
- **Rule for heuristics:** each speed heuristic lands with its measured
  speed-vs-BD-rate trade-off on `train`, confirmed on `val`, recorded in the
  code comment (CLAUDE.md rule).

---

## 5. Phases and exit criteria

| Phase | Deliverable | Exit criterion |
|---|---|---|
| **0. Harness + anchors** | Inventory, curated clips, harness, metrics, speed method, all anchors run | Baseline tables per class and platform; openh264 ms/frame known; the realistic HEVC/AV1 gain at fast presets on *our* clips is known. **Go/no-go check on the targets.** |
| **1. Skeleton** | Cargo workspace, crate layout, nc-common/nc-dsp with scalar + AVX2/NEON/SIMD128 SAD/SATD, nc-checkasm, YUV I/O, pre-analysis, pyramid, shared ME, reference manager (abstract), rate control in fixed-QP mode | ME + pre-analysis ms/frame within budget (target: well under 50% of openh264's total frame time) |
| **2. Lockstep intra** | The three back ends: intra-only, DC + one block size → full intra subset; entropy coders, transforms, headers | All three conformant (bit-exact recon = reference decoder) on the corpus |
| **3. Lockstep inter** | Skip/static path, merge/MVP, inter at one size → size decision from statistics, sub-pel, filters | Conformant; first BD-rate/speed vs openh264 |
| **4. Low-delay structure** | Hierarchical-P, QP cascade, LTR, GDR, feedback API, CBR/VBV, cyclic refresh, per-frame metadata | RC suite passing; resilience simulation passing; layer-drop decode passing |
| **5. Decoders + WASM** | Subset decoders, Emscripten builds of encoder and decoder, browser demo page | WASM decode of 1080p in real time (target to set); browser WebCodecs decode verified |
| **6. Tuning** | Heuristic tuning on train/val, SIMD coverage, Jetson optimisation, optional denoiser experiment | Targets evaluated on the sealed test set |

Phase 0 is the critical first step. If anchors show the HEVC/AV1 gain at fast
settings on our content is well under 30%, we reset expectations before writing
the codec, not after.

---

## 6. Risks

| Risk | Mitigation |
|---|---|
| ≥30% at <2× not reachable on moving content (Meta: ≥20% at about 1×) | Measure in Phase 0; report per class; the large wins (cyclic refresh, background LTR, static skip) are strongest on surveillance |
| The shared ME isn't good enough for each codec (2.6–3.8% literature penalty) | Per-codec refinement of the final candidates; measure shared vs per-codec ME in Phase 3 |
| The static fast path damages quality (earlier attempt: +60%) | Quality-guarded skip (zero quantised residual + chroma guard), and cyclic refresh repairs drift |
| Overfitting heuristics to a few clips | Train/val/sealed-test split; class-balanced corpus |
| CABAC/MSAC serial cost at 1080p | Low bitrate keeps the bin count small; measure in Phase 2 |
| WASM speed | 128-bit-first SIMD design; measured from Phase 1 |
| GDR × LTR × invalidation bugs | Reference manager designed as an explicit state machine with a dedicated test suite |
| Scope creep in tools | The tool list in §2.7 is fixed; additions need measured BD-rate/speed on train+val |

---

## 7. Open questions for Mark

1. ~~openh264 baseline config~~: answered (§4.2.1).
1a. ~~Primary target~~: a "mid" real-time openh264 config (§4.2.1, proposed
   settings to confirm); preview is one use case among several.
1b. ~~GOP~~: normal is an I-frame every 2–15 s; GOP 5 is preview-only. Whether
   CMAF segments force IDRs is treated as a per-use-case option.
2. **Speed target:** 1080p at what fps on one core, on which machine (PC,
   Jetson, or both)?
3. **Quality guard:** which metric matters most to you when they disagree —
   VMAF-NEG, XPSNR, or eyes?
4. **WASM targets:** decode-only priority, or is WASM encode speed also gated?
5. **Corpus:** are there specific clips from real deployments you consider most
   representative (especially drone)?
