# Coding-tool coverage, per codec: what we do not use and what it is worth (2026-12-01)

**Question (owner, 2026-12-01).** Which significant coding tools does each of our six encoders
not use, what is each worth at our operating point, and which gaps pay best per unit of effort?
This replaces the inventory in `unused-tools-2026-11-21.md` (10 days old; 30+ of its rows have
moved since, listed under "Corrections" at the end).

**Already known, not redone here.** VVC intra MTT, dual tree, working DQ, LFNST, MIP, CCLM, MRL
(two agents building them; VVenC key ablation in `docs/handoff/key-frame-size.md`, "AV2 and VVC
keys"). AV2's disabled CfL, intra edge filter, MRL, IBP, DIP, secondary transforms and the key
DCT/ADST_ADST type set (the AV2/VVC key agent). H.264 key intra (the cheaper-keys agent).

**Statuses.** USED (rungs that search it), OFF (implemented, no rung enables it: param named),
NI (not implemented in the encoder), EX (out of scope for low-delay, forward-only real time, with
the reason). **Decoder:** every one of our six decoders already decodes every tool in these
tables (H.264 High incl. B/WP; HEVC 147/147 v1 + RExt; VVC 224/226 Main 10, `validate_tools`
refuses only CTU > 128 and > 12 bit; AV1 all Main-profile tools, `decoder/subset.rs`; VP9
303/303 profile 0; AV2 general block layer 30/30 AVM streams). So **no gap below needs decoder
work**; every gap is encoder-only. (Decode *speed* of a newly used tool is a separate cost.)

**Evidence at head** (ea178a448 / 43f8a9cc4; the four commits after e9ddda286 touch no tool):
header writers, `DEFAULT_PARAMS` (= medium), `crates/nc-encoder/presets/<codec>/*.toml`,
`presets/slowest.toml`. Rungs: vf veryfast, fr faster, f fast, m medium, s slow, sr slower,
vs veryslow.

## Method: what a tool is worth

1. **Reference-encoder ablations, low delay (new, free, this audit).** One tool switched off
   in a reference encoder, everything else at its defaults, on the first 150 frames of 20
   non-sealed dev clips (the 2026-11-23b history pool used by the key work, stratified: 4
   bodycam, 3 videocall, 3 static, 3 drone, 3 crowd, 2 lowlight, 2 texture; 320x240 to 960x540),
   **one key then all P / low-delay, no B-frames, no lookahead**, 4 fixed quantizers each.
   Value = bits at equal J (thirds of PSNR-YUV 6:1:1, VMAF v1, MS-SSIM dB; libvmaf), BD over the
   overlapping quality range per clip; median [mean, 90 % bootstrap CI of the mean] over clips.
   **Positive = turning the tool off costs that many % bits, i.e. the tool is worth it.**
   - x264 0.165 medium `--bframes 0 --rc-lookahead 0 --no-scenecut --tune psnr`, 1 thread;
   - x265 4.2 medium the same plus `--rect --amp` in the base (to measure them), `--no-wpp`;
   - libaom `--good --cpu-used=5 --lag-in-frames=0 --enable-tpl-model=0`, CQ (libaom's
     `--rt` mode switches most of these tools off internally, so an ablation there reads 0 by
     construction; good-quality speed 5 with no lag is the most tool-rich low-delay setting
     that is still affordable: 11 s per 150 frames of 540p, ~1.4x our AV1 slower).
   - Single-frame keys (30 clips x 8 quantizers, `kloop6.py`): libaom `--allintra` speed 6,
     x265 medium, for the key-only tools.
   - Fixed QP, not CBR: a tool ablation under CBR mixes in the rate controller's reaction; at
     fixed QP the bits-at-equal-J figure is the tool's own.
   - Scripts: `~/nanocodec-data/scratch/toolcov/` (`wloop.py`, `an.py`, `spec_*.json`,
     results `out_*.jsonl`). Cost: ~6 core-hours on the shared build box, about $0.30.
2. **Existing low-delay ablations** where we have them: VVenC flat-P "vr"/"vf" tool table
   (`docs/handoff/vvc.md` l. 1117-1145), VVenC key table (`key-frame-size.md`), HM LD-B vs LD-P
   (`low-delay-bi-prediction-ceiling-hm-vtm-ld-b-vs-ld-p`), our own A/Bs (ledger slugs given).
3. **What a reference encoder's ablation means for us.** It is the tool's value *given a full
   RD search*. Our engine converts less of it: the VVC record shows the same tool can be worth
   -4..-6 % in VVenC and +6 % in ours when our decision is proxy-based (MTT, 11-20). Each row
   below therefore states whether we already have the search the tool needs.

## Ranked: missing in-scope tools by expected gain per effort

Value = reference ablation at low delay (sign as above: + = worth that many % bits). Our
expected J = what our engine plausibly converts at the rung named (stated with its reason).
Effort: S (days of one agent: an encoder search over existing syntax and kernels), M (a week:
new search plus new prediction/transform paths), L (partition/engine work across codecs).
**Cheap win** = the decoder already has it (true for all) *and* the encoder has the syntax or
the kernel, so only a search (or a switch) is missing.

| # | gap (codecs) | value: reference LD ablation (+ = tool worth) | our status / what is missing | expected J at our speed | effort | cheap win? |
|---|---|---|---|---|---|---|
| 1 | **AV1 switchable interpolation filter** (also VP9's search for AV2 later) | libaom has no off switch (dual filter not searched at lag 0). Our own VP9: forcing the regular filter lost **+3.5 % J** at faster. AV2 switchable: -0.3 (PSNR -1.4, VMAF +1.0), so the gain is metric-split | NI in AV1 (`is_filter_switchable` 0, obu.rs:980). VP9's search and the engine's `luma_filter` hook exist; the AV1 decoder and DSP have all three filters | -1..-3 % at +2..5 % CPU (the VP9 figure, discounted for AV2's VMAF split) | S | **yes**: search only, kernels and decoder exist |
| 2 | **AV1 local warped motion** (then AV2 causal warp; VVC affine) | libaom **+3.45 median [+5.93 mean]**, CI +3.94..+8.18; drone +14.8, crowd +7.1, texture +5.6, bodycam +4.5; libaom CPU 1.10x | Implemented 2026-12-01, OFF (`av1.local_warp`; [av1-local-warp-2026-12-01.md](av1-local-warp-2026-12-01.md)): encoder and decoder share one model derivation; medium -0.76 % PSNR-YUV BD at +20 % instructions, gated -0.36 % at +3.6 %: no rung improves the front; vector refinement tried 2026-12-24 and not landed (dev-B score -0.21 ±0.70 at slow, -0.36 ±0.74 at the old slower, about 7 % more to decode). VVC affine is OFF and refused beside the second reference, so it is off on every rung (fixed QP -0.69 at +15-17 %) | -1.5..-3 % at +5..10 % CPU (largest on drone/pan, our weakest classes) | M | partly (kernel and decoder exist) |
| 3 | **VVC AMVR search** (AV2 adaptive MVD / flexible MV resolution next) | VVenC vf **+3.0**, vr **+4.8** | AMVR flag on, but used only as signalling when the MV already lies on the integer/4-pel grid; no coarse-precision search, no half-pel (syntax.rs:518, motion.rs:311) | -1..-2 % at +3..6 % | S | **yes**: syntax written and decoded; search only |
| 4 | **Rectangular inter partitions**: HEVC 2NxN/Nx2N then AMP; AV1/VP9/AV2 HORZ/VERT | x265 rect **+6.77 [+6.50]** at 1.96x x265 CPU, AMP +1.20 at 1.32x; libaom rect +1.11 [+1.47] at 1.18x (4-way/A/B +0.00); libaom keys rect +3.7 | NI on inter frames in every codec; the engine's shape hooks are wired (AV1 `partition_shapes` key-only). Our proxy-chosen shapes lost (VVC MTT +4.6 %); they pay only under a coded-cost (RD) split | -1..-3 % on slow rungs, likely ~0 on fast rungs (x265 itself only searches rect at slow) | L (RD split cost first) | no |
| 5 | **AV1 key HORZ/VERT below slower** | libaom key rect +3.7; ours key -1.1..-2.6 % at 1.27-1.84x key CPU (`av1-key-partition-horz-vert`, held) | implemented, on only at slower (`av1.key_rect_partitions`, `planner.key_rd_shapes`) | key-only: -0.2..-0.5 % J in windows (keys are 15-40 % of a 150-frame window's bits) | S (screen) | **yes**: a switch |
| 6 | **Temporal MV projection**: AV1 order hint + MFMV (+ skip mode), AV2 temporal MV fields, VVC SbTMVP | libaom MFMV +0.74 [+1.04] (drone +3.3, crowd +1.5); VVenC SbTMVP +0.9; VVC TMVP +4.3 (we have it) | NI in AV1/AV2 (no order hint written); the AV1 decoder has the projection | -0.5..-1 % at +2..4 % encode; decode cost (+17 % in FB's RA numbers) | S-M | partly (decoder code exists) |
| 7 | **AV2 CCSO with a cheap search** | AVM oracle -2.84 J; ours -0.8 at +539 % (slower) | OFF (`av2.ccso`) | -1..-2 % if the search drops to a few % CPU | M | partly (implemented, search too slow) |
| 8 | **More references** (H.264 second ref on any rung; a third ref elsewhere) | x264 ref 3->1 +1.12 [+2.72] (texture +10, static +5); x265 +1.26 [+3.31] (static/lowlight +8.5) | H.264 uses one ref on every rung (`refs.second` implemented, pinned 0); others use 2 refs on HQ frames only | 0..-1 %: our H.264 slower A/B was +1.0 % worse at +31 %; the reference figures are consecutive-frame refs, ours is the HQ frame | S (switch) / M (third ref) | switch exists; prior evidence negative |
| 9 | **AV1 inter transform types** | libaom inter DCT-only +0.61 [+1.05] (PSNR +2.3, VMAF -0.9); reduced set +2.00 (also trims intra) | NI (DCT_DCT on inter, coeff.rs:1005); AV2's inter types +0.22..+0.34 worse for us | ~0 | M | no |
| 10 | **Compound from two past refs** for AV2 (port AV1's average), VP9 (sign bias), HEVC/VVC (low-delay B) | HM LD-B over LD-P -6.2 % J (4 refs per list, 1.28x time); VTM LD-B -1.8 % (2 seqs); libaom codes no compound at lag 0; our AV1 average compound -0.72 pp | AV1 USED; HEVC GPB implemented, OFF: -0.71 % quality for +11.5..18.6 % CPU (killed); others NI | -0.5 % at a few % CPU only with a much cheaper pair search | S (AV2 port), M (cheap pair search) | AV2: AV1's code to port |

**Small, not ranked:** AV1 global motion +0.43, SB 128 +0.57, OBMC +0.50 (libaom speed 3 only;
our search-free OBMC lost +2.8 %), AV1 TX64 already used (+0.20), VVC CTU 128 0.0, VVC MTS /
SBT / JCCR / CCALF (VVenC noise .. +1.7), LMCS (no LD figure).

**Not worth it (measured ~0 or negative):** weighted prediction (x264 -0.44, x265 -0.57;
only fades and exposure drift gain), H.264 sub-8x8 (-0.17), HEVC strong intra smoothing (key
-0.1, window -0.32), transform skip (key +0.1, window +0.14), AV1 intra edge filter (key -0.2,
window -0.10), palette (0.0), AV1 4-way/A/B partitions (0.00), VP9 loop-filter deltas
(ours -0.1/+0.1), 1/8-pel MVs (ours +1.7 worse), AV2 switchable interp (-0.3, VMAF split),
AV2 inter transform types (worse).

**Out of scope (EX):** B-frames, BDOF, DMVR, SMVD, AV2 OPFL / refine-MV / TIP (need a future
reference); lookahead tools; slices, tiles, WPP; RPR (owner); screen-content and 4:4:4 tools
(IBC, palette, ACT, BDPCM, CCP).

**Reading.** The biggest single reference value is HEVC's rectangular PUs (+6.8 %), but it
needs the RD split that our engine cannot yet afford; x265 pays 2x CPU for it. Best value per
effort are the two AV1 motion tools that our dsp and decoders already contain (switchable
filter, local warp: drone/pan are where our AV1 is weakest) and VVC's AMVR search, whose
syntax we already write. The key-rect switch (#5) is the only gap that is a pure preset change.

## Per-codec tables

"Ref. value" is the reference ablation at low delay (+ = worth that many % bits) unless the cell
names another source. Evidence paths are under `crates/`.

### H.264 (High; IDR + P)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| CABAC | USED all (`h264.cavlc` 0) | nc-h264/src/params.rs:392 | CAVLC +10..19 % bytes (ours) | - |
| 8x8 transform, intra 8x8 | USED all; intra 8x8 keys-only on vf; RD 4x4/8x8 choice on sr | params.rs:405; presets/h264/slower.toml:45 | | - |
| Intra 4x4 / 16x16 | USED all | backend.rs:2766 | | - |
| P 16x8 / 8x16 / 8x8 | USED fr..sr, SATD-gated; OFF vf | backend.rs:128 | | - |
| Sub-8x8 (8x4 / 4x8 / 4x4) | NI (only P_L0_8x8 written) | nc-h264/src/syntax.rs:477 | x264 `--partitions all` -0.17 [-0.23]: worth nothing | SKIP |
| Second reference (`ref_idx_l0` 1 = long-term HQ frame) | OFF on every rung, incl. sr (pins 0 over slowest.toml); H.264 never sets `structure.unified` | presets/h264/slower.toml:20-21 | x264 ref 3 -> 1 +1.12 [+2.72], CI +0.80..+4.80, x264 CPU 1.41x (texture +10, static +5, lowlight +4); mixed refs +0.55 [+0.51]; ours CBR -1.2 % at +23 %; slower A/B +1.0 % worse at +31 % (11-21) | ranked #8 |
| Weighted prediction (explicit) | NI (PPS flag 0) | params.rs:397 | x264 weightp 2 -> 0 -0.44 [-0.13], CI -1.07..+0.99: nothing on average; ours upper bound -1.4 % on 6 hard clips, one dark clip -7.4 % | SKIP (0 on average; only fades / exposure drift) |
| Scaling matrices | USED all (own 8x8 lists) | params.rs:272 | | - |
| Deblock offsets | OFF (`h264.deblock_alpha/beta_offset` 0) | backend.rs:293 | +1/+1 +0.1, +2/+2 +0.2 (ours) | SKIP |
| mb_qp_delta / AQ | USED (reuse term); variance AQ OFF | backend.rs:2635 | AQ rejected 6x | - |
| Trellis | USED f, m, s, sr; OFF vf, fr | params.rs:2086 | | - |
| B slices, direct, bi-pred | NI | params.rs:39 | (two-past-ref B: see HEVC GPB) | EX for H.264: B slices with both lists in the past are legal, but HEVC's attempt (below) did not pay; not worth a second codec first |

### HEVC (Main; CTU 64)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| CU 8-64, 8x8 inter CUs | USED; 8x8 inter gated m/s/sr, free vs, off f/fr | backend.rs:1678; presets/hevc/veryslow.toml:53 | | - |
| TU tree, 32x32 TU, RQT inter split | USED (split off fr) | headers.rs:394 | | - |
| Intra NxN (4x4, DST) | USED m..vs; OFF f, fr | syntax.rs:543 | | - |
| 2NxN / Nx2N | NI (PART_2Nx2N only for inter) | nc-hevc/src/syntax.rs:559 | x265 `--no-rect` (and no AMP) **+6.77 [+6.50]**, CI +5.40..+7.66, x265 CPU 1.96x (every class +2..+9) | ranked #4 |
| AMP | NI (`amp_enabled_flag` 0) | headers.rs:402 | x265 `--no-amp` with rect on +1.20 [+1.48], CPU 1.32x | ranked #4 (after 2NxN/Nx2N) |
| TMVP | USED all | headers.rs:415 | | - |
| Merge candidates | 4 (f..vs), 2 (fr); 5 unused | backend.rs:1558 | L3 -1.01 % for 4 (ours) | - |
| SAO edge / band | edge USED all (chroma off f, fr); band sr, vs | backend.rs:1083 | | - |
| SDH, RDOQ | SDH all; RDOQ m..vs | headers.rs:184 | | - |
| Transform skip | NI | headers.rs:476 | x265 `--tskip` key +0.1; window +0.14 [+0.32] | SKIP (camera content) |
| Scaling lists | USED all (default lists) | backend.rs:1070 | | - |
| Strong intra smoothing | NI (SPS flag 0) | headers.rs:416 | x265 key -0.1; window -0.32 [-0.22] | SKIP |
| Weighted prediction | NI | headers.rs:484 | x265 `--no-weightp` -0.57 [-0.50] (WP off is slightly better); ours worst-six +0.4 %, drifting bodycam -4.2 % | SKIP (as H.264) |
| Second reference | USED: HQ frames fr..sr (`structure.unified` 1), every frame vs | second_reference.rs:304 | x265 ref 3 -> 1 +1.26 [+3.31], CI +1.16..+5.89, CPU 1.14x (static +8.5, lowlight +8.8) | - |
| GPB / low-delay B (two past refs, bi-pred) | OFF (`decision.bi_pair`, implemented) | backend.rs:462, 1885 | HM LD-B vs LD-P J -6.2 % (4 refs per list, x1.28 time); ours medium L1 -0.71 % quality-only, +11.5..18.6 % CPU: KILLED (`hevc-generalised-b-slices-gpb-low-delay-bi-prediction`) | #10 (needs a far cheaper pair search) |
| cu_qp_delta / AQ | USED all (base/key MC AQ m..vs) | headers.rs:477 | | - |
| PCM, constrained intra, CCP (RExt) | NI | headers.rs:404, 475 | | SKIP / EX (CCP not in Main) |
| Deblock offsets | OFF | backend.rs:1091 | 2/2 +0.31 % (ours) | SKIP |
| WPP, tiles, slices | NI | | | EX (one slice/tile by design) |

### VVC (Main 10, coded 8-bit; intra tools being built by others)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| Intra MTT, dual tree, DQ, LFNST, MIP, CCLM, MRL | NI / DQ OFF (+6.6 %) | headers.rs:362, 363, 419, 501-503 | VVenC key: MTT +7.2, dual +2.4, DQ +1.7, LFNST +1.5, MIP +1.0, CCLM +1.0, MRL +0.5 | in hand (other agents) |
| QT, CTU 64, TX64 | USED | backend.rs:244, 925 | CTU 128 +0.0 (VVenC key) | - |
| Inter MTT (BT/TT) | OFF (`vvc.mtt` 0) | backend.rs:179 | VVenC vf depth 1/2 +4.1/+6.3; ours +4.6 % (proxy shapes), -10.7 % at +283 % under the RD split | #4 (needs the cheap RD split) |
| ISP | USED keys m, s, sr, vs; off f, fr; P-frame ISP no gain | backend.rs:831, 84 | VVenC key +0.4 | - |
| MTS (explicit / implicit) | OFF (`vvc.mts`) | backend.rs:204 | VVenC vr +1.7 (MIP/MTS/LFNST row); ours 0.0 at +79 %; VVenC key loser +1.4 | SKIP until RD is cheaper |
| SBT | NI | headers.rs:485 | VVenC vr within noise; oracle +1.7 | low |
| JCCR | NI | headers.rs:420 | VVenC key +0.3, vr noise | SKIP |
| LMCS | NI | headers.rs:466 | none at LD; VVenC's own default for SDR camera content is on, but tuned for HDR/PQ | unknown, low |
| ALF luma | USED f..vs; off fr | backend.rs:845 | VVenC +2.9..3.5 | - |
| ALF chroma, CCALF | NI | headers.rs:891, 464 | VVenC CCALF 0.0; ALF+CCALF row -3.5 incl. luma | chroma ALF: low |
| SAO edge / band | edge USED; band OFF | headers.rs:461 | band -0.0 (ours) | - |
| Affine (+ merge) | OFF (`vvc.affine`), and refused whenever a second reference is on, i.e. on every rung | backend.rs:91, 1984 | ours fixed QP -0.69 at +15-17 %; VVenC vr +0.7 (noise) / oracle -3.9 | #2 (carry of AV1 warp; unblock beside the second reference) |
| PROF, affine AMVR | NI | headers.rs:491-492 | | with affine |
| AMVR | USED as signalling only (integer / 4-pel when the MV already lies there); no coarse-precision search, no half-pel | syntax.rs:518; motion.rs:311 | VVenC vf +3.0, vr +4.8 | **#3, cheap win** (search only) |
| MMVD | NI (branch rejected J +0.3) | headers.rs:482 | VVenC vr +1.7 worse (noise) | SKIP |
| CIIP | NI (works in P slices) | headers.rs:495 | VVenC noise | SKIP |
| SbTMVP | NI | headers.rs:476 | VVenC vr +0.9 | low |
| TMVP, HMVP, merge 6 (2 on f, fr) | USED | backend.rs:896, 926 | TMVP +4.3 (VVenC) | - |
| Weighted prediction | NI | headers.rs:467 | as HEVC (x265 -0.57) | SKIP |
| Second reference (RPL0 entry 1) | USED HQ frames (fr..s), every frame vs | backend.rs:772 | VVenC 4 refs flat QP: noise | - |
| Low-delay B: GPM, BCW, bi-pred averaging | NI (slice type hard-coded P) | headers.rs:812 | VTM LD-B over LD-P (GPM/BCW/MMVD) J -1.8 % (2 seqs) | after HEVC's pair search pays |
| BDOF, DMVR, SMVD | NI | headers.rs:479-481 | | EX: need a future reference |
| IBC, palette, ACT, TS, BDPCM | NI | headers.rs:381, 506 | VVenC codes no IBC on camera content | EX/SKIP (screen content, 4:4:4) |
| RPR | NI | | | EX (owner: scaled refs are a bodge) |

### AV1 (Main, 8-bit 4:2:0)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| Square partitions, SB 64 | USED | backend.rs:7110 | SB 128 vs 64: +0.57 [+0.73] | - |
| HORZ / VERT | USED on keys at sr only (`av1.key_rect_partitions`, `planner.key_rd_shapes`); **NI on inter frames** (engine shape hooks wired, `partition_shapes` key-only) | backend.rs:841, 1292-1307 | libaom key +3.7 [+3.9]; window (all rect incl. A/B, 4-way) +1.11 [+1.47], CI +1.11..+1.87, CPU 1.18x; ours key +rect -1.1..-2.6 % at 1.27-1.84x key CPU (`av1-key-partition-horz-vert`) | #5 (keys, a switch), #4 (inter) |
| 4-way, HORZ_A/B, VERT_A/B | NI | backend.rs:1303 | +0.00 (worth nothing at speed 5) | SKIP |
| Intra modes, angle deltas, smooth, Paeth, CfL, filter intra (keys) | USED m, s, sr; off on fast rungs | backend.rs:1592, 801, 827 | key: smooth+Paeth +0.7; ours: deltas +1.6, CfL +0.8, filter intra 0.0 | - |
| P-frame intra beyond DC | USED m, s (sr more) | backend.rs:886 | | - |
| Intra edge filter | NI | obu.rs:610 | libaom key -0.2; window -0.10 | SKIP |
| Palette, IntraBC | NI | obu.rs:616 | key +0.0 | SKIP (screen content) |
| TX64, tx split (one level inter), rect TX (sr keys) | USED | backend.rs:131, 1008 | +0.20 [+0.52] | - |
| Intra TX types (5 types to 16x16, keys) | USED m, f, s, sr | tx_type.rs; backend.rs:843 | ours +0.9 (key) | - |
| Inter TX types | NI (DCT_DCT only) | coeff.rs:1005 | DCT-only inter +0.61 [+1.05] (PSNR +2.3, VMAF -0.9); reduced set +2.00 [+2.20] (this also trims the intra set); AV2 inter types ours +0.22..+0.34 (worse) | #9 (~0 for us) |
| Quantizer matrices | OFF (`av1.qm_*`) | backend.rs:995 | ours quick L1 -0.17..-0.44 (`av1-av2-quantization-matrices`, rejected) | - |
| Delta lf, segmentation | NI / OFF (`av1.segment_qp` +0.8 %) | obu.rs:1008 | | SKIP |
| References | LAST + LAST2 (HQ): m HQ frames, s/sr every frame, fast rungs none | obu.rs:956 | 7 -> 3 refs confounded: +22.5 because libaom's golden-frame structure changes with the cap; not a reference-count figure (use x264/x265 ref 1 instead) | - |
| Order hint, skip mode, MFMV | NI | obu.rs:615, 983, 1014 | `--enable-ref-frame-mvs=0` +0.74 [+1.04], CI +0.48..+1.72 (drone +3.3, crowd +1.5) | #6 |
| Compound average (two past refs) | USED where a second ref exists | backend.rs:1104 | all LD compound off (`--enable-onesided-comp=0`) not measurable: libaom codes no compound at lag 0 (speeds 3 and 5, streams identical) | - |
| Distance-weighted, wedge, diff-weighted compound | NI | obu.rs:612 | not searched by libaom at lag 0; masked (wedge+diff) not searched by libaom at lag 0 | SKIP (libaom does not use them at low delay) |
| Inter-intra (+wedge) | NI | obu.rs:611 | not searched by libaom at lag 0 (identical streams) | SKIP (as above) |
| OBMC | NI (search-free version rejected, J +2.8 %) | obu.rs:613 | speed 5: not searched; speed 3 (12 clips): +0.50 [+0.74], CI +0.33..+1.22 | small (+0.5); not ranked |
| Local warp, global motion | local warp implemented, OFF (`av1.local_warp`, [av1-local-warp-2026-12-01.md](av1-local-warp-2026-12-01.md)); global NI | backend/local_warp.rs; obu.rs | **+3.45 [+5.93]**, CI +3.94..+8.18, CPU 1.10x (drone +14.8, crowd +7.1, texture +5.6, bodycam +4.5); +0.43 [+0.56] | **#2** warp; global motion small |
| Switchable interp, dual filter | NI (EIGHTTAP regular) | obu.rs:980 | dual not searched by libaom at lag 0 (identical); switchable: no libaom switch; VP9 fixed-regular lost +3.5 % J (ours, faster) | **#1, cheap win** (VP9's search exists) |
| 1/8-pel MVs | NI | obu.rs:979 | VP9 ours +1.7 % worse | SKIP |
| Deblocking, CDEF, Wiener LR (keys) | USED (LR keys only, m..sr) | backend.rs:1026, 1087 | ours LR +2.2 (key) | - |
| SGR, superres, film grain, disable_cdf_update | NI / OFF | restoration.rs:104; backend.rs:1078 | SVT rtc and libaom RT off | SKIP |

### VP9 (profile 0)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| Rectangular partitions (HORZ/VERT) | NI (only at frame edges) | nc-vp9/src/backend.rs:1908 | AV1 analogue +1.11 [+1.47], CI +1.11..+1.87, CPU 1.18x (libaom rect incl. A/B, 4-way) | #4 |
| Switchable interp | USED all (vf, fr regular+smooth only) | backend.rs:212 | fixed regular lost +3.5 % J (ours) | - |
| TX sizes / tx_mode select | USED (depth 2; 1 fr, 0 vf) | header.rs:282 | depth 0 +6.7 % (ours) | - |
| Compound (needs a ref of the other sign bias) | NI (sign bias 0 everywhere) | header.rs:192 | AV1 analogue: all LD compound off not measurable: libaom codes no compound at lag 0 (speeds 3 and 5, streams identical); our AV1 average compound -0.72 pp | #10 (low) |
| LAST + GOLDEN | USED (HQ frames f, m; every frame s, sr); ALTREF NI | contexts.rs:213 | | - |
| Segmentation | ALT_Q USED; ALT_LF OFF; REF/SKIP NI | segmentation.rs:133 | | - |
| LF level, sharpness, ref/mode deltas | level USED; sharpness OFF; deltas NI (tried on a branch, -0.1 / +0.1, rejected) | header.rs:224 | | SKIP |
| 1/8-pel MVs | OFF (`vp9.high_precision_qindex` 0) | backend.rs:214 | +1.7 % (ours) | SKIP |
| Intra modes (10) on keys; P DC only | USED | backend.rs:961, 1083 | | - |
| Probability adaptation, coef updates | USED; mode/MV forward updates only in spatial streams | backend.rs:2131 | <= 0.64 % (ours) | - |

### AV2 (AVM; intra subset being costed by the key agent)

| tool | ours (encoder) | evidence | ref. value (LD) | verdict |
|---|---|---|---|---|
| CfL, MHCCP, MRL, IBP, DIP, edge filter, IST, key type set | NI | nc-av2/src/sequence.rs:590-712 | key agent: AV1's CfL + types + LR = 3.7 % of AV2's key gap | in hand (other agent) |
| Square partitions to 64 | USED | partition.rs | | - |
| Rect / extended / uneven partitions, SDP, SB 128/256 | NI | sequence.rs:582-587; backend.rs:1778 | AV1 analogue +1.11 [+1.47], CI +1.11..+1.87, CPU 1.18x, +0.00 (worth nothing at speed 5) | #4 |
| TX split, intra DCT/ADST | USED | backend.rs:37, 81 | | - |
| Inter TX types | OFF (`av2.inter_tx_types`) | backend.rs:91 | ours +0.22..+0.34 (worse) | SKIP |
| TCQ | USED sr only | backend.rs:108 | ours -2.27 at +40.9 % (medium) | - |
| Parity hiding | USED (fr base only) | backend.rs:1134 | | - |
| Skip mode | USED sr only | backend.rs:110 | ours -0.3 at +12-17 % | - |
| Refs: rank 0 + rank 1 | USED HQ frames f, m, s; every frame sr | frame_header.rs:382 | | - |
| Compound (`reference_select`), masked / wedge / CWP, inter-intra | NI | frame_header.rs:417; sequence.rs:618-659 | AV1 analogues not measurable: libaom codes no compound at lag 0 (speeds 3 and 5, streams identical), not searched by libaom at lag 0, not searched by libaom at lag 0 (identical streams) | #10 (average: port AV1's code) |
| Warp (causal / delta / extend), global motion | NI | sequence.rs:619 | AV1 analogue **+3.45 [+5.93]**, CI +3.94..+8.18, CPU 1.10x (drone +14.8, crowd +7.1, texture +5.6, bodycam +4.5), +0.43 [+0.56] | see AV1 |
| OBMC | no flag in our writer's inter group (AVM v1 status not confirmed) | sequence.rs:607-673 | AV1 analogue speed 5: not searched; speed 3 (12 clips): +0.50 [+0.74], CI +0.33..+1.22 | see AV1 |
| OPFL, refine-MV, TIP | NI | sequence.rs:649-663 | | EX (bi-directional) |
| BAWP | NI | sequence.rs:652 | (WP analogue) | low |
| Adaptive MVD, flexible MV resolution | NI (quarter-pel) | sequence.rs:665-667 | VVC AMVR analogue +3.0..4.8 (VVenC) | #3 (after VVC AMVR) |
| Ref MV bank, DRL | USED (bank off fr; DRL 1-5 by rung) | backend.rs:1142 | -1.7 together (ours) | - |
| Temporal MV fields | NI | sequence.rs:623 | AV1 analogue +0.74 [+1.04], CI +0.48..+1.72 (drone +3.3, crowd +1.5); VVC TMVP +4.3 (VVenC) | #6 |
| Switchable interp | OFF (`av2.interp_switchable`) | backend.rs:60 | ours -0.3 at +1.9 % (VMAF +1.0) | SKIP |
| Deblocking, CDEF | USED | backend.rs:44, 48 | | - |
| CCSO | OFF (`av2.ccso`) | backend.rs:47 | AVM oracle -2.84 J; ours -0.8 at +539 % (sr) | #7 |
| GDF, Wiener-NS, PC-Wiener | NI | sequence.rs:761 | oracle -1.73 (GDF, ~10 % encoder instr) | SKIP (decided 11-11) |
| Cross-frame CDFs | USED | backend.rs:105 | -3.4 (ours) | - |

## Corrections to earlier records

Found while checking `unused-tools-2026-11-21.md` and `second-reference-consistency-2026-11-24.md`
against head (rung names there are the pre-11-21 ones: their "Slow" is today's slower):

- **H.264:** scaling matrices are USED (own 8x8 lists), not NI; intra 8x8 runs on every frame
  from faster up (veryfast keys only); trellis is on from fast up; no rung writes a long-term
  reference (`ltr.interval` 0); the second reference is used on **no** rung (slower pins
  `refs.second` 0 over slowest.toml; second-reference doc flag 3 should say "never"); the
  comment at `nc-h264/src/params.rs:272` says slower/veryfast pin the scaling list off (none do).
- **HEVC:** 8x8 inter CUs are on (gated m/s/sr, free vs); faster is back to 32x32 TUs;
  scaling lists USED; SAO band on sr/vs; final RD stage on sr/vs; MC/key AQ on m..vs;
  `decision.bi_pair` (GPB) is implemented and off, not EX; HEVC slower's `refs.second` 2 is
  still masked by `structure.unified` 1 (dead setting, flag 1 of the 11-24 doc).
- **VVC:** ALF luma is off only on faster; ISP on m..vs; trellis off on faster; merge 6 only
  from medium up; AMVR is signalling-only (no coarse-precision search, no half-pel), so
  `docs/handoff/vvc.md` l. 76 "lack" is half right; the second reference is on every rung
  (HQ frames), so affine is refused on **every** rung; PROF and affine AMVR are NI not OFF;
  GPM/BCW are possible with two past refs (low-delay B), only BDOF/DMVR/SMVD are EX;
  `vvc.md` "Implemented subset" (l. 3313-3363) and `vvc.tx64_min_qp` (l. 267) are stale;
  the comment at `nc-vvc/src/backend.rs:1105` says the general decoder lacks `cu_qp_delta`
  (`quant_groups.rs` has it), which may be the only reason it is single-layer only.
- **AV1:** intra key transform types (5 types to 16x16) are USED, not "DCT only"; HORZ/VERT
  are USED on slower's keys; Wiener LR is USED on keys (m..sr); the decoder supports delta lf
  and QMs (the old doc said it refused them), and QMs are implemented in the encoder (OFF);
  header line numbers moved (`obu.rs:608-615`, `is_filter_switchable` l. 980). Stale code
  comments: `nc-av1/src/backend.rs:803` (chroma modes "off by default": medium 2), :1024
  ("Fast pins 0": it does not), :1080-1086 (restoration "off": medium 2); `handoff/av1.md`
  l. 14, 21, 137 likewise.
- **AV2:** MV bank / DRL 3 adopted (bank off only on faster); TCQ and skip mode are slower
  only; the second reference is on HQ frames at f/m/s; `docs/analysis/av2-subset.md` is stale
  throughout (DRL, bank, parity hiding, CDEF sets, delta q, intra types, refs, decoder).
- **VP9:** fast now carries the HQ-frame second reference; mode/MV forward updates exist
  (spatial streams only); the ALT_LF segment feature is implemented (OFF);
  `vp9.lf_ref_deltas` never reached main.

## Records

Ledger: one idea row per ranked candidate (`tool-coverage-2026-12-01-*`), each with its value
source and effort; held. Ablation outputs stay in `~/nanocodec-data/scratch/toolcov/` until the
candidates are screened (scratch; disposable after).
