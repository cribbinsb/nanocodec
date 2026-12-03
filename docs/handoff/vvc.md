# H.266 / VVC handoff

## AMVR search (toolsearch, 2026-12-01): `vvc.amvr_search`, landed off

Until 2026-12-01 AMVR was signalling only (a vector already on the whole- or four-sample grid
coded `amvr_flag`). `vvc.amvr_search` 1 (whole samples) or 2 (whole and four) adds a
coarse-precision candidate to the motion choice (`crates/nc-vvc/src/backend/motion_choice.rs`):
per precision, the engine's vector rounded to the grid (§8.5.2.14), then a cross search on that
grid (one step each way, up to two moves), ranked by luma SATD plus sqrt(lambda) x bits and
confirmed by luma RD against the vector. `vvc.amvr_search_min_mvd` (whole samples, |x| + |y|
of the quarter-sample AMVP difference from the nearer predictor; 0 = every AMVP CU) gates it.
Off by default; streams unchanged; conformance arm `amvr` in landing_conformance.

**Free window measurement** (30 history clips, 150-frame CBR windows, benchmark ladder and
conditions; J median [mean], negative better; instructions = callgrind, two 960x540 clips, 30
frames incl. the key):

| rung | arm | J | PSNR / VMAF / MS-SSIM | instructions |
|---|---|---|---|---|
| faster | 2 | -1.80 [-2.47] | -2.28 / -2.54 / -2.58 | x1.441 |
| faster | 2, min_mvd 1 | -1.19 [-1.77] | -1.56 / -2.11 / -1.64 | x1.123 |
| medium | 1 | -0.74 [-0.87] | -0.82 / -0.73 / -1.07 | x1.103 |
| medium | 2 | -0.94 [-1.12] | -1.04 / -1.13 / -1.19 | x1.182 |
| medium | 2, min_mvd 1 | -0.64 [-0.57] | -0.63 / -0.62 / -0.47 | x1.031 |
| medium | 2, min_mvd 2 | -0.27 [-0.39] | -0.47 / -0.35 / -0.35 | (time x1.00) |
| slower | 2 | -1.15 [-1.34] | -1.11 / -1.56 / -1.36 | x1.190 |
| slower | 2, min_mvd 1 | -0.90 [-0.95] | -0.84 / -1.23 / -0.78 | x1.026 |

The first version (rounding only, a bits-share gate) gave medium -0.26 [-0.19]: the cross search
is what finds the grid points that predict well. Every metric agrees. Proposed: setting 2 with
`vvc.amvr_search_min_mvd` 1 from medium to veryslow (a CPU-costing feature on from medium to the
slow end); faster and veryfast pay +12 % or more on their cheap base, so they wait for the sized
screen at a higher gate. Further cuts: the cross search repeats SATDs of the same points across
precisions (whole-sample points are also four-sample-grid neighbours).

## Intra tools (vvc-intra-tools, 2026-12-01): dependent quantisation, LFNST, CCLM, MIP; all off

**Why.** VVenC medium, one tool off, single-frame keys (J % lost): DepQuant +1.7, LFNST +1.5,
MIP +1.0, CCLM +1.0, MRL +0.5 (docs/handoff/key-frame-size.md "AV2 and VVC keys"). Our decoder
already decoded all of them; the encoder had none but a losing DQ.

**Measured** (key loop: frame 0 of the 30 history clips at 8 QPs, J bits at equal quality
inside 0.15-0.5 of the 1 s buffer, median [mean]; key CPU ratio; harness in
`~/nanocodec-data/scratch/vvc-intra-tools`, `rrun.sh`, `an_k6.py`):

| arm | medium | faster |
|---|---|---|
| DQ, key scale 1 (was +5.9 with the old model) | -0.4 [-0.9] at 1.23x | -4.6 at 1.70x |
| DQ + decisions at DQ, 1 survivor | -2.1 at 2.56x | -5.2 at 3.13x |
| DQ + decisions at DQ, 4 survivors | -4.4 at 3.96x | -6.7 at 4.99x |
| LFNST | -0.2 at 1.07x | -0.8 at 1.18x |
| CCLM | +0.3 at 1.11x | 0.0 |
| MIP (`vvc.mip_rd_candidates` 2) | -1.0 [-0.6] at 1.21x | -1.7 [-2.1] at 1.61x |
| MIP, 1 RD candidate | -0.3 at 1.17x | -1.5 at 1.45x |
| LFNST + MIP | -0.5 at 1.30x | -2.1 [-2.4] at 1.77x |

Windows (150 frames, benchmark CBR argv, 30 clips x 4 rates, first-key prior recalibrated by the
key bytes at equal QP): DQ key scale 1: faster **-4.11 [-3.83] J at x2.63 encode time**;
medium +0.27 [+0.43] at x1.96. DQ is not landable on the front until its search is cheap.

**Dependent quantisation** (`dep_quant.rs`, kernel `nc_dsp::vvc_dep_quant`): the first search
priced every position's contexts from the nearest Q0 levels and left out the group flags and
the bin budget; it lost +5.9 %. A per-survivor rewrite (f701f9402) fixed the rate model;
the search is now rebuilt on `VVenC`'s `DepQuant` design (read in v1.14.0, reimplemented, see
"How VVenC keeps DepQuant cheap" below) as an nc-dsp kernel:
- integer costs (1/2^15 bits; distortion change against zero, divided by λ, from
  r (r − 2m) so the large squares do not cancel);
- per path its group's levels and packed templates; a decided level adds itself to its
  dependents' templates (`VvcDqPosition::dependents`); the next position's context indices
  are set at each update;
- one pre-quantisation per position (two candidates per quantiser; near zero only level 1);
- group ends: per-path buffers of earlier groups in two generations, copying only the span
  later templates read (`reach`); skip states for `sb_coded_flag` 0; a start pseudo-path.
- nc-vvc gives it the scan description per shape and channel (built once) and the block's
  bin tables (`rates`; kept per picture for the decisions' fixed contexts).
- Tests: `chosen_levels_cost_what_the_coder_prices` (the kernel's rate of its chosen path =
  `coeff::emit_rect`'s bits at frozen contexts) and the standard-decoder conformance test.
- `vvc.dep_quant_key_scale` 1 (0.75-1.25 and chroma 0.5-1 are flat); the 0.5 made up for the
  first model. `vvc.dep_quant_decide` 1: the decisions' trial blocks quantise by the search
  too (as `VVenC` prices every RD check), with the picture-start contexts.
- Tried and removed: a beam (1-2 survivors) for the coded blocks (+2.6 %) or the decisions;
  offering only level zero to small coefficients (+2.3 %, the parity a level hands on matters).

| measure | medium | faster |
|---|---|---|
| keys, DQ (J, key CPU) | +0.6 [-0.1] at 1.09x | -3.5 [-4.2] at 1.34x |
| keys, DQ in every decision | -5.3 [-5.0] at 2.35x | -6.4 [-6.6] at 2.94x |
| windows, DQ (J, encode time) | -0.09 [-0.19] at 1.24x | **-4.26 [-4.34] at 1.60x** |
| windows, DQ in every decision | -0.64 [-1.03] at 1.35x | -4.47 [-4.36] at 1.72x |
| instructions, 10 frames CBR 296 | +30 % | +80 % |

With the front slopes (`eval/configs/front_k.json`), faster DQ estimates at about -1.4
(J + k dCPU): the adoption candidate. Medium does not pay.

**SIMD over the four DQ paths.** The first shuffle-only implementation increased
VVC Faster's instruction count by 6%. AVX2, NEON and SIMD128 now shuffle the group
state and specialize pricing of interior coefficients below 0.75 steps when all four
paths have regular bins. Each destination compares its two possible predecessors
directly, preserving scalar tie order. Other coefficients use the scalar pricing rules.

On a Ryzen 5950X, three alternating pairs of 30-frame 720p VVC Faster encodes at
600 kbps against scalar DQ (base `f2b68e12f`, `vvc.dep_quant=1`,
`vvc.dep_quant_key_scale=1`) gave median process CPU reductions of 6% on
`crowd_mot17_09`, 17% on `pan_jaad_0117` and 13% on `lowlight_pp22_004`.
Each stream matched byte for byte. Compared separately with ordinary Faster on the
same clips, SIMD DQ still cost 20%, 35% and 27% more CPU. These short windows
measure kernel integration. Preset adoption still needs its quality and CPU screen.

**LFNST** (`lfnst.rs`, `Dsp::vvc_forward_lfnst`: the transpose of the shared inverse, which
shares its kernel and set derivation): after the luma direction (and MTS) choice, the CU's
luma tries `lfnst_idx` 1 and 2 by exact RD (plain quantiser), gated by
`vvc.lfnst_min_levels`; chroma levels past the coded positions are dropped so the index
stays codable; ISP CUs code `lfnst_idx` 0 where the syntax is present. Not searched: ISP and
64-point CUs. VVenC searches LFNST inside the mode decision; ours after it is worth less.

**CCLM** (`cclm.rs`, shared with our decoder, which used to hold it): after the CU's luma is
reconstructed, LM / LM_L / LM_T compete with the chosen chroma direction by full chroma RD.
It improves chroma PSNR but saves no bits; λ x2 / x4 on the choice is worse. Parked.
AV1 CfL is the same family but not the same arithmetic (signalled scale on the AC vs a
min/max-derived model), so only the family is shared in name.

**MIP** (`mip.rs`): the CU's MIP predictions (shared kernel `Dsp::vvc_mip_predict`) ranked by
the direction search's SATD proxy, the best `vvc.mip_rd_candidates` priced in full RD beside
the directions. Luma modes 128+ stand for MIP predictions through the search, syntax and grid
(`Mip::direction`); they count as planar for MPMs, the derived chroma and LFNST's set; MIP
CUs code no ISP, take the DCT-II under implicit MTS, and code `lfnst_idx` only from 16x16.

**Windows for LFNST and MIP** (150 frames, as for DQ; landed off at f701f9402):

| arm | J median [mean] | time |
|---|---|---|
| medium LFNST | +0.22 [+0.28] | x1.00 |
| medium MIP | -0.04 [-0.02] | x1.08 |
| faster LFNST | -0.26 [-0.09] | x1.06 |
| faster MIP | -0.32 [-0.32] | x1.05 |
| faster LFNST + MIP | -0.40 [-0.53] | x1.05 |

The key gains thin out over a window; neither is on the front at medium. Faster LFNST + MIP is a
candidate for the adoption screen (not run: the owner holds paid screens).

**How VVenC keeps DepQuant cheap** (read 2026-12-01 in v1.14.0 `CommonLib/DepQuant.cpp`,
`x86/DepQuantX86.h`; the design for our next step):
- It runs DepQuant for every RD quantisation, decisions included; there is no separate decision
  quantiser. What keeps it cheap is the search itself, plus the selective-RDOQ gate
  (`xNeedRDOQ`: a block the plain quantiser zeroes is not searched, as our gate) and its SATD
  pre-selection of the few modes priced in full.
- Integer costs (fractional bits, 15-bit scale, int64 RD costs). Per block, the context states
  become tables: significance bits per state set and context, and per greater-than context the
  first-pass bits of levels 1..5 combined (`CoeffFracBits`), plus Golomb-Rice tables.
- Each state carries 48 bytes: the current group's 16 levels and, per position, a packed
  template (`tplAcc`: first-pass sum in 5 bits, count in 3; `sumAbs`). A transition copies the
  48 bytes; a decided level adds itself to the templates of the (at most five) positions that read
  it (`invInPos`), so a template is one load. After each step a state stores pointers to its next
  position's significance and level-bit tables: the candidates' costs are table reads.
- One `preQuantCoeff` per position gives the two candidates of each quantiser and their integer
  distortion change; near zero (`qIdx < 0`) only level 1 is tried beside zero. That is not a
  zero-only cut, which cost us +2.3 %.
- Group boundaries: a common context keeps each state's whole-block levels and group flags in
  eight buffers (current, previous), copying only the span later templates read (`maxDist`), and
  builds the next group's templates only when a neighbouring group is coded. Skip states hold the
  group-skip alternative; a start pseudo-state the new last position.
- The first position searched is the last coefficient above a threshold (`getLastThreshold`), as
  our reach.
- DQ raises the chroma distortion weight by 2^(0.1/3) to 2^(0.2/3) "to reduce bit rate shift
  from chroma to luma": compare our `vvc.dep_quant_chroma_scale` (0.25).
- SIMD: SSE4.1 over the four states (structure-of-arrays `StateMem`, shuffles for the
  transitions), 1520 lines.
- **Next for us:** reimplement this design (not the code) as an nc-dsp kernel (scalar
  reference and SIMD over the four states, checkasm), then price the decisions by DQ everywhere
  as VVenC does, aiming at <= 1.15x encode time at faster.

**Our decoder:** streams with any of these tools fail the own-stream path's canonical SPS
check and decode through the general path. Tests `lfnst_ / cclm_ / mip_ /
dependent_quantization_matches_standard_decoders` (VVdeC, FFmpeg and ours bit-exact, DQ on
and off); landing conformance cases `vvc-medium-intratools` and `vvc-medium-depquant`.

## Intra multi-type tree (vvc-mtt-intra, 2026-12-01): `vvc.intra_mtt`, landed off

**Why.** VVenC medium loses J +7.2 % on single-frame keys with `--MaxMTTDepthI 0`, the largest of
its intra tools we lacked (docs/handoff/key-frame-size.md "AV2 and VVC keys: where the gap is").

**What** (default `vvc.intra_mtt` 0 = previous streams, `preset_identity` identical):
- 1 signals `sps_max_mtt_hierarchy_depth_intra_slice_luma` 1 with binary splits up to 32x32, 2
  also ternary (`coding_tree::Partitioning::of_modes`, the SPS's intra and inter fields side
  by side). One level, as inter: the parts of a shape are CUs. Single tree.
- Intra nodes split shapes only up to 32x32 (`INTRA_MTT_MAX_LOG2`): 64x32 CUs would need
  rectangular 64-point transforms and would switch `vvc.tx64` off for the stream.
- `MinCbSizeY` 8 with either tree: no split ever makes the mode constraint (local dual tree)
  of §7.4.12.4 apply.
- Rectangular intra CUs everywhere in the intra path: references of `2w` top and `2h` left
  samples (`intra::gather_chain`), the general rectangular predictor with wide angles
  (`Dsp::vvc_intra_predict_rect`, scalar), the §8.4.5.2.8 filter rule by shape
  (`nc_dsp::vvc_intra_filter_references`), the SATD direction proxy and RD on rectangles, and
  chroma on rectangles. ISP stays square-only (`isp::supported`).
- Our decoder's own-stream path decodes rectangular intra CUs (it refused them before).
- Search: the key RD search's shapes (`planner.key_rd_split` with `planner.key_rd_shapes`), or
  the key plan's shapes (`planner.key_shape_ratio`, engine `key_plan.rs` "Shapes": a planned
  leaf becomes its cheapest shape where the shape's transform estimate is below the ratio
  times the leaf's; under the key RD search the planned shape is then coded against the leaf).
- Tests: `roundtrip::intra_multi_type_tree_streams_reconstruct_exactly` (own decoder = recon:
  RD shapes, plan shapes, random shapes, with inter shapes, CTU 32/64) and
  `conformance::intra_multi_type_tree_matches_standard_decoders` (VVdeC, FFmpeg and ours
  bit-exact, 48 streams). Landing conformance cases `vvc-medium-intramtt` and
  `vvc-medium-intramttplan`.

**Key loop** (`~/nanocodec-data/scratch/vvc-mtt-intra`, the cheaper-keys loop: frame 0 of the 30
history clips at 8 quantizers, bits at equal J where the base key is 0.15-0.5 of the 1 s buffer,
median over clips; key CPU is the run's own ratio):

| arm (medium) | J | key CPU |
|---|---|---|
| key RD quadtree (`planner.key_rd_split` 1) against medium | -3.9 | 1.68-1.77x |
| + BT+TT shapes everywhere, against the RD quadtree | -2.2 | 2.05x (scalar predictor: 2.3x) |
| + direction gate 1.0 (`planner.key_rd_shape_gradient`) | -2.1 | 1.53-1.60x |
| + direction gate 1.2 / 1.3 / 1.5 | -1.3 / -0.9 / -0.7 | 1.42x / 1.31x / 1.21x |
| shapes, inherited directions 2/3 (`vvc.shape_inherited_modes`, `_rd_candidates`) | -2.1 | 1.74x |
| gate 1 + inherited 3/5 | -1.8 | 1.48x |
| key-plan shapes by estimate (`planner.key_shape_ratio` 0.9 / 1.0 / 1.1, no RD) | 0.0 / +0.2 / +1.2 | 1.08-1.19x |
| quad children inherit (`vvc.split_inherited_modes` 3, RD 5), against the RD quadtree | 0.0 | 0.91x |
| slower: shapes everywhere / at planned leaves | -1.8 / -0.6 | 2.58x / 1.36x |

- The DC transform estimate cannot choose shapes (the key-plan route loses), so shapes are
  decided by coded trials, made cheap.
- **Where a shape trial's CPU went** (callgrind, one 960x540 key, QP 32): the quadtree RD search
  5.35 G, + shapes 10.92 G. 75 % of the extra was the scalar rectangular predictor. The 8-bit
  route now predicts through the 16-bit lane kernels (`Dsp::vvc_intra_predict_rect`, every
  tier tested against the scalar reference); its scratch is sized to the block (an 8 KB one
  zeroed per call cost 3 G). With the gate and inheritance: 7.03 G (1.31x). What remains is RD
  pricing itself: the coefficient walk 31 %, quantisation and trellis 16 %, the predictor 8 %.

**Later rounds (2026-12-01, not landed; branch `feature/vvc-mtt-intra`), key loop against the key
RD quadtree:**
- Leaf-cost gate (`planner.key_rd_shape_min_cost` 4 / 8 / 16 / 32): -2.0 / -1.8 / -1.4 / -1.0 at
  1.56 / 1.51 / 1.45 / 1.39x. Shapes at planned leaves only: -0.5 at 1.17x.
- `VVenC`'s rules, read from v1.14.0 (`EncModeCtrl::trySplit`, `IntraSearch::
  xEstimateLumaRdModeList`) and tried as switches on the branch:
  - no ternary where the leaf coded no residual: no effect (-2.2 at 2.06x, against -2.2 at 2.07x);
  - its gradient gate with the diagonal guard, 1.0: -2.0 at 1.57x (our gate: -2.1 at 1.53x);
  - 3 full-RD modes plus the MPMs per part: dearer (-2.3 at 2.35x), as the MPMs add RD candidates;
  - all three: -2.3 at 1.75x.
  - `VVenC` is not cheap per trial: it pays the same per-part RD inside a search ~20x our CPU.
- SVT-AV1 codes no rectangles at our benchmark's settings
  (docs/analysis/rect-partition-decision-2026-12-01.md): rectangles are a slow-rung tool.
- **Parked (coordinator, 2026-12-01):** intra MTT is worth about 2 % of a key at ~1.5x key CPU,
  about 0.05 % of a stream. The shared square-reading gate stage of the rect-partition study is
  the way to make it cheaper if it is resumed; target slower and veryslow, which already run the
  key RD search. The branch's extra switches (`planner.key_rd_tt_residual`, the diagonal-guarded
  gradient gate, `vvc.shape_rd_candidates` without inheritance) did not earn a place and stay
  off main.

## VVC vs VVenC at low delay on P frames (2026-12-01, stopped before any result)

Asked: which `VVenC` tools carry its low-delay P-frame lead at real-time speed (the H.264 key
decomposition method). Stopped by the owner (near-term gains first) after the pipe-clean; no
numbers. What there was:
- **Prior result** (above, "Gap vs VVenC", 2026-11-22): `VVenC` LD faster, our closest point, costs
  13x our medium; with our flat structure it is +21.6 J worse than our medium. Its lead in that
  configuration was the picture structure (GOP-8 QP cascade, 4 references, MCTF), not tools.
- **`VVenC` LD faster switches almost every P tool off** (`lowdelay_faster.cfg`: Affine, SbTMVP,
  MMVD, IMV, Geo, CIIP, BCW, LFNST, MIP, ISP, MTS, SBT, DQ, JCCR and P-slice MTT all 0; on: ALF,
  CCALF, CCLM, TMVP, DMVR (inactive without a future reference), MCTF, BIM, RDOQ, sign hiding).
  `lowdelay_fast.cfg` adds Affine 5 + PROF, SbTMVP, MMVD 3, IMV 5, DQ, LFNST, MRL, JCCR, merge 6,
  intra MTT 1 and SAO. So a tool decomposition only means something on the fast configuration.
- **Planned run** (free, build box): 20 of the 30 history clips (`cheapkeys/spec_h264c.json`),
  150-frame windows, fixed QP 27/32/37/42, bits at equal J plus CPU:
  - our VVC faster and medium; `VVenC` LD faster and fast in their own configuration and on our
    flat structure (`share/vvenc/cfg/nanocodec/structure-flat.cfg`);
  - then `VVenC` fast on the flat structure with one tool off at a time: Affine, SbTMVP, MMVD,
    IMV, DQ (with sign hiding back), LFNST, JCCR, MRL, P-slice MTT, intra MTT, ALF, CCALF, SAO,
    CCLM, TMVP, MCTF, BIM, dual tree.
  - Size: 1,920 encodes, three ~15-min runs on the build box.
- **Tooling note:** `nceval.fixedqp gap` cannot run on the build box: the pool draw needs the
  clip-set JSONs, which nc-remote refuses to upload (they name private clips). A small window loop
  over the history clips (`.yuv.zst`, uploaded with `--clip`) did run its pipe-clean; it lived
  in the agent's scratch (`scratch/vvc-ld/wloop.py`), which is not kept.

## Gap vs VVenC v1.14.0 at matched CPU (vvc-gap, 2026-11-22)

Measurement only, no encoder or preset change. Build df380823 (variance-integration
0b69e843 tools), VVenC v1.14.0 `vvencFFapp` (BSD-3-Clause-Clear) with its
`cfg/experimental/lowdelay_<preset>.cfg`: B pictures from past pictures only, 4
references, GOP-8 QP cascade, MCTF and BIM, one thread. Quality: `nceval.fixedqp gap`,
draw fixedqp-2026-11-22 quick (24 clips), 4 quantizers per curve at the ladder's rates,
BD-J against our VVC medium. CPU: `tools/dev/fixedqp_timing.py plan-pool/run` on c8a.large
(Zen 5, one thread pinned to one core) on the gap runs' own encodes. Per clip, the CPU is
the sum over the curve's quantizers. The table gives the geometric mean of the ratio to medium.
Evidence: `~/nanocodec-data/work/vvc-gap2/` (`ldp150.json`, `key.json`, `abl*-c12.json`,
the timing plans and `*-time/`).

**Low delay, 150 frames**

| family | CPU vs medium | ms/frame | BD-J vs medium [interval] |
|---|---:|---:|---:|
| ours faster | 0.48x | 3.6 | +23.2 [+20.5, +26.9] |
| ours fast | 0.64x | 4.7 | +18.6 [+13.5, +26.4] |
| ours medium | 1.00x | 7.3 | 0 |
| ours slow | 1.28x | 9.4 | -4.3 [-5.1, -3.8] |
| ours slower | 2.06x | 15.0 | -9.0 [-9.7, -8.2] |
| ours veryslow | 3.02x | 22.1 | -10.8 [-11.9, -9.7] |
| VVenC LD faster | 13.3x | 100.8 | -9.1 [-12.9, -5.3] |
| VVenC LD fast | 34.5x | 258.1 | -18.8 [-22.0, -15.3] |

VVenC LD medium was dropped: its slowest curve walks (HD at 150 frames, run serially)
went past the 35-minute run cap three times. On the key-only run it costs 19x our medium.

**Key picture only** (`--frames 1 --key-share 0.15`)

| family | CPU vs medium | BD-J vs medium |
|---|---:|---:|
| ours faster / fast | 0.32x / 0.37x | +13.1 / +10.5 |
| ours slow / veryslow | 0.63x / 0.89x | +6.7 / +6.3 |
| ours medium | 1.00x | 0 |
| VVenC faster | 1.33x | +1.0 [-0.3, +2.2] |
| ours slower | 2.23x | -5.7 [-6.4, -4.8] |
| VVenC fast / medium / slow | 5.3x / 19x / 42x | -11.2 / -15.9 / -16.4 |

**Gap at matched CPU.** There is no VVenC point inside our CPU range (0.5-3x medium): its
fastest low-delay preset costs 13.3x medium. Our veryslow is -10.8 at 3.0x, which beats VVenC
faster (-9.1) at 4.4x less CPU. Ours has no point at 13x or more, so a gap at VVenC's CPU
cannot be stated. VVenC fast (34.5x) is 8 points better than our veryslow. On keys, VVenC
faster (1.33x, +1.0) sits on our front. Interpolated in log CPU, VVenC's front at slower's
2.23x is about -3.6, against slower's -5.7. The proof's -17 to -36 % compared runs that did not
match CPU. A side finding: on keys, slow and veryslow are cheaper than medium and worse
than it (+6.7, +6.3), because their key path is lighter. Medium's key search sets the key front.

**Where VVenC's low-delay lead comes from** (from VVenC LD faster, one switch at a
time, first 12 clips of the draw, BD-J vs VVenC faster. CPU is the loaded box's `cpu_s`,
not timed on one core: most cheap switches read about 1.4x from box load alone, so only large
ratios mean anything)

| change from VVenC faster | BD-J | CPU (box) | ours |
|---|---:|---:|---|
| our picture structure: flat QP, 1 ref (`~flat`) | +32.1 | | flat P, cadence 4 (base -3, leaf +1; start-up 8, base -6) |
| flat QP, 4 refs (`~flat4`) | +26.2 | | 1 ref + `structure.unified` long-term ref |
| flat, no MCTF, no BIM | +39.3 | | no prefilter, no BIM |
| MCTF and BIM off (GOP-8 kept) | +1.4 | | — |
| BIM off | +1.3 | | — |
| deblocking off | +3.2 | | have |
| TMVP off | +1.8 | | have (`vvc.temporal_mvp`) |
| RDOQ off | +1.4 | | trellis (`quant.trellis`; faster: off) |
| LM chroma (CCLM) off | +0.9 | | **lack** |
| dual tree (keys) off | +0.9 | | **lack** |
| sign hiding off | +0.8 | | have (SPS sign hiding on) |
| CC-ALF off | +0.5 | | **lack** (luma ALF + APS have) |
| ALF + CC-ALF off | -0.3 (PSNR +2.4, VMAF -5.4) | 0.75x | have luma ALF |
| MTT depth 2 (P) on | **-8.2** | 4.8x | `vvc.mtt` 0 (measured +4.6 for us, 2026-11-20) |
| MTT depth 1 (P) on | **-4.7** | 2.4x | same |
| DepQuant on (SDH off) | -1.8 | ~1.0x | `vvc.dep_quant` 0 (+6.5 for us, 2026-11-20) |
| MIP on | -1.4 | ~1.0x | **lack** |
| AMVR (IMV 5) on | -1.4 | ~1.0x | **lack** |
| MTT depth 1 on keys | -1.2 | 1.4x | QT only on keys |
| LFNST on | -1.1 | 1.2x | **lack** |
| affine (5, PROF) | -0.6 [-1.4, +0.3] | 2.9x | `vvc.affine` 0 |
| MTS / SBT / CTU 128 / SAO / ISP | -0.4 to -0.5 each | | MTS `vvc.mts` 0, ISP keys, SAO have, CTU 64 |
| SbTMVP / merge 6 / CIIP / BCW / MRL / EncDbOpt | -0.2 to +0.1 | | merge 6 have; rest lack |
| GEO / MMVD / JointCbCr | +0.6 / +0.7 / +1.0 (worse) | | lack |
| BDOF, DMVR, SMVD | n/a: need a future reference | | — |

Against our medium on the same 12 clips: VVenC faster is -10.5. VVenC faster with our flat
structure is **+21.6** [+10.6, +33.1] (flat4 +14.4; flat without MCTF/BIM +28.6). At 13x
our CPU, VVenC's engine and tools lose to ours once both code our picture structure. Its whole
low-delay lead is the frame-level structure: the GOP-8 cascade (at `-q 37` its
inter pictures code at QP 43-45, every 8th at 37, the key at 35) and 4 references. Among
tools, only MTT (-4.7 / -8.2 at 2.4x / 4.8x VVenC CPU), DepQuant (-1.8), MIP, AMVR,
LFNST and key MTT (-1.1 to -1.4 each) are worth more than a point on VVenC's engine. Of
those, we measured MTT and DepQuant as losses on ours. CCLM, dual tree, CC-ALF, MIP,
AMVR and LFNST are tools we lack, worth about 1 point each on VVenC.

Next lever (not built here): a deeper fixed-QP picture structure in the shared engine
(`rate.cadence_*`: period 8, leaves well above +1, λ from the frame QP), with references
to the base pictures. It is the >25-point factor. Its CBR and worst-frame guards decide how
much survives.

Tooling landed for this: ca5b0a7b6 (plan-pool on pool draws and VVenC; VVenC
`~cfg+Option=value` switches and `~flat`/`~flat4` structures), 21ed52fa7 (VVenC
non-standard clip rates), d76c15a26 (short clips timed on their own frames).

## Fixed-QP cascade sweep (qp-cascade, 2026-11-22)

Measured the "structure is VVenC's whole lead" lever above with existing parameters only.
Build 376da53a (038043e0f), `nceval.fixedqp ab`, draw fixedqp-2026-11-22, J against medium;
evidence `~/nanocodec-data/work/qp-cascade2/` (`ab*.json`).

- **VVenC's shape is already ours for 104 frames.** `lowdelay_faster.cfg`: base POC 8 at
  q+1, even POCs q+4+3, odd q+5+3 (the QPOffsetModel term), key q-1; each picture references
  the previous one and the last three base pictures. Our medium's start-up cadence (period 8,
  base -6, middle 0, leaf +1) is the same relative ladder. The `~flat` profile behind the
  +21.6 also puts every inter picture at the key's level (key 1 QP finer), so it removes
  VVenC's key-to-P gap; ours is 9-12 QP (`fixed_qp_key_offset`). Most of that +21.6 is the key
  relation, which the 2026-11-10 qp-cascade work already took.
- **Deeper is worse** (quick, n21-24; VVC / HEVC / AV1): period 8, base 6, leaf 1 throughout
  +0.60 / +0.49 / +3.73 at 150 f, -0.91 / -1.43 / +1.12 at 600 f; base 8 +6.0 / +10.3 / +14.5;
  leaf 3 +1.3 / +2.5 / +5.4; period 4 leaf 3 +0.5 / +1.8 / +0.3.
- **References.** `refs.second 1` is a no-op beside `structure.unified 1` (every medium):
  `TierPlan` keeps the second reference on high-quality frames whatever `refs.second` says
  (streams identical). With unified 0 and `refs.second 1` (every frame references the last
  HQ frame) J is -0.4 to -0.7 % at 150 and 600 f, at a second mode decision per block;
  references to several base pictures (VVenC's 4) are not built.
- **Gentler base, period 8:** period 8, base 4, leaf 1, no start-up gave -2.2 / -2.0 / -1.6 at
  600 f on the quick draw, but on the adopt draw (n47-48) VVC -0.18 [-0.80, +0.43], HEVC -0.53
  [-1.28, +0.11], AV1 -1.34 [-1.67, -0.99]; quick draw VP9 -1.53, AV2 -1.31, H.264 -0.12.
  Held (ledger `fixed-qp-profile-period-8-base-4`) as a fixed-QP-profile candidate for
  AV1 / VP9 / AV2.

So at fixed QP there is no >= 3 % structure prize left on our engine; VVenC's lead at its CPU
is its engine (RD, MTT) on top of a structure we already code.

The [shared CABAC encoder trial](astra-shared-cabac.md) (2026-11-14) was
byte-exact but rejected on the whole-encoder gate; no runtime was adopted.

**2026-11-10 temporal-layer update:** the encoder now supports the shared two-
and three-layer structures, including TMVP and substream extraction. See
[VVC temporal layers](vvc-temporal-layers.md); older single-layer limitations
below describe earlier implementation stages.

## RD-checked partition search for VVC Slow (2026-11-20, `vvc-rd-split`)

**Withdrawn 2026-11-21 (623342262), fixed in the node trials (`rd-split-carry`).** With the search
on, VVC Slow's reconstruction did not match the decoded stream on still content (the landing
conformance's still scene, lowlight_city_night, fixed QP and CBR; first difference frame 8, luma
off by up to 2 around CTU edges); our decoder and VVdeC agreed. Cause: deblocking reads each CU's
`QpY` from the block-QP map, which the node snapshot did not hold, so a kept coding put back over
a lost one was filtered with the lost coding's QPs (only nested trials, a leaf above a planned
split together with a split below a planned leaf: either window side alone matched). The snapshot
now notes the map's cells (`coded_snapshot.rs`). The landing conformance ran its still cases at
medium only; it now runs them at every preset (565ce6ff5). **The numbers below scored the
mismatching reconstruction and are re-measured before the search returns to Slow.**
Re-measured on the fixed node trials (fixed QP, draw fixedqp-2026-11-21, 24 clips, against VVC
Slow with both off): the search alone J -8.9 % [-9.6, -8.4] (was -9.1 %), with the final stage
(0.1 λ, no winner limit, as c1f6a14ea) -10.0 % [-10.8, -9.3].
Back in VVC Slow (both, as c1f6a14ea), against 0caff0bda (Slow with neither): CBR k 0 L1 -11.48 %
[-12.47, -10.49] n24 (L2 -11.07 %); final-check (34 clips, 600 f, ladder, scored on a rented box,
`tools/dev/aws_measure.py`) J **-9.85 % [-11.16, -8.82]**, 0/34 clips worse (PSNR -11.1, VMAF v1
-9.1, MS-SSIM -10.1 balanced). Pulse guard (+0.80 dB, long +1.27) overridden as before: keys
unchanged on meva_bus_detail and otw_natural_noise (the worst) with P frames before them +0.28..+1.01
dB; on the three clips of the earlier note keys within ±0.06 dB but static_chirla_seq_024 -0.48 at
47 k (all frames +0.14), otw_homes_00323 +0.59..+0.71. `landing_conformance --codecs vvc` 25/25 with
the still cases at Slow.

**Why.** `vvc.mtt` 2 loses fixed QP J +4.6 % (+1.2 % with `planner.rect_rd`), because shapes are
chosen by the planner's variance model (transform blind, luma only) and small/rectangular CUs
code chroma 0.1-0.3 dB worse (docs/analysis/tools-that-hurt-2026-11-20.md section 5). VVenC
gains -4..-6 % from MTT with RD split decisions at 1.9-2.3x CPU. A luma-only coded estimate at
planning time (`planner.split_rd`, 2026-11-14, dropped) split *more* and lost (+1.1..+2.1 J):
the decision must price what is really coded, in all planes, with the real mode decision.

**Design.** The variance planner (VLPD0) still proposes a partition per CTU; with
`planner.rd_split` 1 the engine then decides each node of inter pictures by **coding** its
candidates and comparing their coded cost, as SVT-AV1's PD1 refines PD0's depth and VVenC's
`xCompressCU` compares its split modes:

- **Candidates at a node** (inside the picture, outside intra refresh, no random decisions):
  the leaf, the quad split (children searched recursively) and each rectangular shape the
  backend declares (VVC: BT/TT, one MTT level, parts are leaves), restricted to a depth window
  around the plan: a split is tried at most `rd_split_deeper` levels below a planned leaf, a
  leaf at most `rd_split_shallower` levels above the planned leaves; shapes where a leaf is
  tried. Static nodes (pre-analysis) keep the plan.
- **Coded cost.** Each candidate is coded by the real path (`code_leaf`: mode decision and
  `encode_block`), priced by the codec over the node (`CodecBackend::node_trial_cost`: squared
  error of the three planes with chroma weighted by the inverse chroma λ ratio, plus λ times
  the bits of every split flag and CU coded since the trial began, priced by the slice
  writer's own syntax walk), then undone (`undo_node_trial`). Trials nest (a split's children
  open their own), so the backend keeps a stack of snapshots (`begin_node_trial` /
  `end_node_trial`); VVC's reuses the whole-CU trial's snapshot (`backend/cu_trial.rs`) over a
  rectangle. The engine undoes its own side state (rate-control block offsets, reuse-term
  blocks, gate evidence).
- **Order and keeping the winner.** The planned choice is coded first, so it bounds the rest;
  the winner is kept as coded when it was the last candidate, else the node is undone and the
  winner's recorded partition replayed (`code_node` on the chosen tree; decisions are
  deterministic on the restored state).
- **Pruning** (VVenC mode-control style; each with a parameter so the knee can be searched):
  early exit when the planned leaf is coded as a skip CU (no residual: smaller CUs cannot code
  less; VVenC's early-CU / early-skip rule); a split or shape stops as soon as the cost of
  its coded parts reaches the best so far (costs are nonnegative: exact); ternary shapes only
  where the binary shape of the same direction came within `rd_split_tt_margin` of the best
  (VVenC's fast-TT rule).
- **Shared first.** The search driver, window and pruning are the engine's
  (`nc-encoder/src/rd_split.rs`); the codec supplies only the node snapshot, the coded cost
  and whether the last CU was a skip. Any backend with node trials can use it (HEVC and AV1
  have the same transform-blind 16->8 split losses, tools-that-hurt sections 3-4).

**Implementation.** `nc-encoder/src/rd_split.rs` (driver), `CodecBackend::NODE_TRIALS` with
`begin_node_trial` / `node_trial_cost` / `undo_node_trial` / `keep_node_candidate` /
`restore_node_candidate` / `end_node_trial` / `last_cu_skipped`; VVC: `backend/coded_snapshot.rs`
(the snapshot and price shared with the whole-CU trial, now over rectangles; a snapshot taken
*after* a trial keeps the best candidate's items, grid cells, history and added affine models)
and `backend/node_trial.rs` (the stack). The first version re-coded the winner from its
recorded partition when it was not the last candidate coded; keeping the best coding instead
codes identical streams (pan, rd and rd + MTT 2, MD5-identical) at +99 % instead of +147 %
P instructions (the replay re-decided every planned winner, once per level above it). Tests:
`roundtrip::rd_split_streams_reconstruct_exactly_and_differ` (partial CTUs, block QP, MTT 0/1/2)
and the rd case in `conformance::multi_type_tree_matches_standard_decoders`.

**Results** (fixed QP, draw fixedqp-2026-11-20, 24 clips, against VVC Slow at 094fead48's
parent; x86 callgrind P instructions, `nceval.fixedqp cost`):

| candidate | J [90 % CI] | PSNR / VMAF / MS-SSIM | P instr |
|---|---:|---|---:|
| quadtree, window ±1 (`rd_split` 1) | **-9.1 [-9.7, -8.7]** | -10.0 / -8.6 / -9.5 | +99 % |
| quadtree, no deeper split (`deeper` 0) | -4.4 [-5.1, -4.0] | -4.9 / -4.4 / -4.4 | +38 % |
| quadtree, no larger leaf (`shallower` 0) | -4.5 [-5.0, -3.8] | -4.9 / -4.0 / -5.2 | +72 % |
| + `vvc.mtt` 1, shapes wherever a leaf is tried | -9.8 [-10.7, -8.9] | -10.8 / -9.1 / -11.7 | +320 % (replay build) |
| + `vvc.mtt` 2, shapes wherever a leaf is tried | -10.7 [-11.7, -9.8] | -11.3 / -10.4 / -12.6 | +283 % |
| + `vvc.mtt` 2, only planned shapes (`shapes` 0) | -7.2 [-8.0, -6.5] | -8.4 / -7.0 / -8.7 | +118 % |
| + `vvc.mtt` 2, shapes at planned leaves, motion gate 1 | -8.0 [-8.7, -7.2] | -9.0 / -7.6 / -9.6 | +147 % |
| + `vvc.mtt` 2, shapes at leaves, motion gate 1 | -8.5 [-9.3, -7.7] | -9.3 / -8.4 / -10.1 | +162 % |
| + `vvc.mtt` 2, planned-leaf shapes gated, `deeper` 0 | -3.8 [-4.6, -3.1] | -4.0 / -3.7 / -5.2 | +69 % |

Probe (30 f, PSNR-YUV BD, quadtree search): crowd -9.5 %, pan -8.7 %, lowlight -7.7 %, static
-1.6 %; chroma gains with luma (crowd U/V -8.3 / -8.9 %), so the small-CU chroma loss is gone
once chroma is in the decision. **MTT now gains** (-1.6 J on top of the quadtree search with
every shape tried) but costs +184 points for it; every pruning that brings it near the
quadtree search's CPU loses more than the shapes add. Shipped: the quadtree search alone.
The search window matters both ways (each side alone gives half the gain).

**Shipped in VVC Slow** (`planner.rd_split` 1, quadtree only): CBR k 0 (draw 2026-11-21) L1 J
-9.50 % [-10.20, -8.76] n24, L2 -9.65 % [-10.37, -8.95] n48; `preset_identity` 297/306
identical, the 9 differing streams all VVC Slow; `landing_conformance --codecs vvc` 21/21
bit-exact (VVdeC, FFmpeg, ours). Final-check against the old Slow (draw 2026-11-21, 34 clips,
600 f, ladder): J **-9.26 % [-10.20, -8.35]**, 0/34 clips worse (PSNR -10.1, VMAF v1 -9.3,
MS-SSIM -8.8 balanced). The periodic-key pulse guard tripped (worst clip +0.79 dB, long +1.12)
and was overridden on judgement: the pulse is the P frames getting better, not the keys getting
worse. Absolute PSNR-Y (`slow-presets/pulse_abs.py`): P frames before the key +0.4..+1.9 dB on
the static clips that trip it, keys within ±0.06 dB on most clip-rungs and better on some
(otw_homes_00015 +0.6..+0.8, otw_homes_00323 +0.6..+0.7 at three rungs); keys worse on four
clip-rungs: static_chirla_seq_024 -0.87 / -0.64 dB at its two lowest rungs (all frames -0.01 /
+0.06), otw_lots_064 -0.87 at its top rung (all frames +0.36), otw_homes_00323 -0.57 at its lowest
(all frames +0.63). The key frames' coding is unchanged (the search runs on inter pictures only),
so these come from rate control's key budget against cheaper P frames? Measured, no: over every clip-rung the keys are +0.09 dB (HEVC) / +0.14 dB (VVC) on average, a one-quantizer flip either way (docs/handoff/rate-control.md "Better P frames, "worse" periodic keys").

**VVC Default (not changed).** Fixed QP on the Default at e94d4c070 (with its final decision
stage), same draw, 24 clips, and P instructions: quadtree search J -5.7 % [-6.6, -5.2] at +78 %;
`deeper` 0 -3.0 % at +61 %; `shallower` 0 -2.2 % at +34 %. At the Default's weighting (J + 0.1 ·
dCPU %) each is worse: +2.1, +3.1, +1.2 points (break-even k about 0.07 for the full search).
It would need the gain at about half the CPU: cheaper decisions inside the trials (VVenC's
fast modes during split search) or a gate on which nodes are searched are the next things to
try. Not screened further.

## 64-point transforms in the Default, deblocking offsets, CU trials (2026-11-19, `port-hevc-wins`)

`vvc.tx64` 1 with `vvc.tx64_min_qp` 34 in the Default (pool L3 -0.86 %, final-check -0.75 %, fewer
instructions); `vvc.deblock_beta_offset` / `vvc.deblock_tc_offset` (rejected at +2 / +2; removed 2026-12-03);
whole-CU pricing trials (`backend/cu_trial.rs`, `vvc.trial_full_intra`; off, small on VC-1K).
Numbers and judgement: [port-hevc-wins-2026-11-19.md](../analysis/port-hevc-wins-2026-11-19.md).

## Exact 64-point forward (2026-11-19, `vvc-tx64-exact`): not the cause of the fine-QP loss, not landed

Question: does an exact 64-point forward remove the fine-QP loss behind `vvc.tx64_min_qp` 34?
Built (branch `vvc-tx64-exact`, commits 7617ea305 + 1d9c2fd39, evidence
`~/nanocodec-data/work/vvc-tx64-exact/`): the 32 coded low frequencies of the exact DCT-II on
H.266's basis, as the matrix product (tests: bit-exact against a 64-bit matrix product, within one
level of VVenC's rows-first order), by moving AV2's forward drivers (32-bit and x86 16-bit-pair) to
a shared `codec_txfm::dct_forward` generic over `DctBasis` and giving `HevcBasis` H.266's
64-point level; plus a first-pass zero proof. Checkasm AVX2 / AVX-512 pass; clippy x86 / aarch64 /
wasm clean; conformance 21/21 with and without the floor.

- Fixed QP 26-38, 60 f, `bodycam_airport` (`nceval.screen --mode cqp`), tx64 against tx64 0
  (no floor): exact +6.4 % PSNR-YUV BD, +1.0 % VMAF (matched QP -0.39 dB); approximate +9.5 % /
  +5.2 % (-0.48 dB). Static clips within ±0.8 % PSNR-YUV either way (most points rate-capped).
- QP 34-46, exact against approximate (both Default): `bodycam_airport` -1.3 % PSNR-YUV, the six
  static clips -0.05..+0.17 %: neutral where the Default uses 64-point units.
- final-check (600 f, n 36, keys every 10 s), exact without the floor against exact with it:
  J -0.26 % [-0.52, -0.00] WORSE on the pulse guard (`pool_meva_bus_g506` +0.55 dB); the static
  keys are still lost: `pool_meva_hospital_g301` dKey1 -1.50 dB (PSNR-YUV +21 %),
  `pool_static_chirla_chirla_seq_024` -1.34 dB (+23 %), `pool_otw_lots_064` -0.65 dB.
- Instructions (gate, 30 f, QP 36, no floor; Johnny / KristenAndSara / WestWindEasy): +5.4 / +5.1
  / +0.4 % against the approximate forward (the forward is 3.7 % of Johnny's instructions).

So the 2026-11-11 attribution of the fine-QP loss to the approximate forward was wrong, and the
exact forward costs ~5 % instructions for no measured gain where the Default uses it: the floor
stays, the approximate forward stays. The cause: the zero-out on static P pictures (next section).

## Zero-out: the cause of the fine-QP loss (2026-11-19, `vvc-tx64-zeroout`): found, fixed in the shared planner, floor removed

Without the floor the loss is in static **P pictures**, not keys; the dKey1 column
(`d_first_pulse_psnr_y`) is the change in |key minus steady P PSNR|, not key quality.
- Keys: `pool_meva_hospital_g301` frame 0 at fixed QP 22-40 codes byte-identical streams with
  `vvc.tx64` 0, `tx64_min_qp` 0 or 63 (the key planner's transform leaf cost already prices the
  zero-out, and picks no 64x64 leaf there).
- CBR 400, 600 f (`--sse-log`, Default 8dc6cfb5): mean PSNR-Y 46.63 dB with the floor, 44.40
  without (150 kbps: 41.64 / 39.47) at equal rate; same key, P pictures settle 1-4 dB lower.
- Every P picture is static (`static_fraction` 1.0), so the inter planner's static rule keeps
  every 64x64 node whole without costing it, and each is one 64-point unit. Logged per coded
  64x64 unit (float DCT of the residual): 78 % of the residual energy lies above frequency 32
  (68-81 % per picture, 29 508 units): fine detail no quantiser can code there.

Fix (branch `vvc-tx64-zeroout`, commit 185ceedcf, evidence `~/nanocodec-data/work/vvc-tx64-zeroout/`):
`CodecBackend::full_spectrum_log2` (VVC: 5 with tx64) and, in `partition_plan.rs`, a coded-cost
confirmation of a leaf larger than it (`inter_leaf_cost` of the 64x64 leaf, whose recon error
includes the discarded energy, against four 32x32 leaves), also on static nodes; gated by
`planner.zero_out_gate` 0.2 (no trial where the leaf's residual sigma < 0.2 x step: ungated it cost
+14 % instructions at QP 36). Hospital mean PSNR-Y without the floor: 41.78 / 46.57 dB (floor
41.64 / 46.63). Instructions (gate, 30 f, Johnny / KristenAndSara / WestWindEasy) vs Default:
QP 30 -1.0 / -0.6 / +0.7 %, QP 36 -0.8 / -0.8 / +1.2 %, QP 42 -2.9 / -1.3 / +1.7 %.
Conformance 21/21; only VVC Default streams change (preset identity 299/306).
- Pool (draw 2026-11-19, k 0.1, dCPU -0.4): L1 -0.02 % [-0.36, +0.34], L2 -0.00 %
  [-0.28, +0.23], L3 -0.16 % [-0.75, +0.43] AMBIGUOUS, no guard.
- final-check (600 f, n 36): +0.33 % [-0.06, +0.71] AMBIGUOUS, no guard; hospital -1.6 %
  (without the fix +3.0 %), static class -0.0 %, `drone_roundabouthd_c004` +3.3 %.

Landed as 021e2fb44 (the coordinator's call under CLAUDE.md "Shared first": equal J within the
interval, no guard, -0.4 % CPU, honest pricing in the shared planner instead of a QP-floor stopgap,
and the 2 dB static-P loss fixed); `vvc.tx64_min_qp` is deleted. The roundtrip test's QP 4 byte
claim had held only through the floor (4110b6e6b: 1720 against 1711 bytes there now; QP 22-51 must
still save bytes).

AV1 / AV2 (branch `av1-zeroout`, 5e6b54017, evidence `~/nanocodec-data/work/av1-zeroout/`): their
Default RD-tries the 64x64 inter transform split (`av1.inter_tx_split`, `av2.p_tx_split`), which
prices the zero-out. Hospital, CBR 150 / 400, 600 f, mean PSNR-Y with the split search on vs off:
AV2 Faster non-base layers -0.01 / -0.08 dB (no loss); AV1 Fast +0.56 / +0.69, Faster +0.51 /
+0.89, VeryFast +0.25 / +0.67 dB. Searching only 64x64 blocks (`av1.inter_tx_split_min_log2` 6)
keeps most of it (Fast +0.71 / +0.70, Faster +0.87 / +0.48; VeryFast -0.21 / +0.32) for
instructions (gate, 30 f, q 140, Johnny / KristenAndSara / WestWindEasy) Fast +0.8 / +0.6 / +0.2 %,
Faster +1.0 / +1.0 / +0.1 %, VeryFast +1.7 / +1.5 / +0.3 %. Turning the split search on also arms
`av1.ceiling_tx_split` under TX_MODE_SELECT: L1 Fast +3.2 %, Faster +7.3 % (texture +20 / +45 %,
16 % mean over the rate ceiling), so it was screened with `ceiling_tx_split` 0. Pool (k 0.6, draw
2026-11-19): Fast L1 +0.26 % [+0.06, +0.46], L2 +0.28 % [-0.14, +0.70], L3 +0.55 % [+0.10, +0.99]
WORSE (quality -0.01 %, static -0.21 %); Faster L3 +0.27 % [-0.09, +0.62] AMBIGUOUS (quality
-0.04 %, static -0.18 %), no guard. Not landed: the static gain is real on hospital but too rare
in the pool to pay the CPU at k 0.6. The VVC-style planner confirmation would need an AV1
`inter_leaf_cost`.

## Shared SAO decision (2026-11-18, `feature/sao-full`)

VVC's SAO decision is now the engine's `nc_encoder::sao` (shared with HEVC; details,
numbers and HM attribution in [hevc.md](hevc.md) "Shared SAO decision"). VVC's `sao::code`
writes and reads band offset (§7.3.11.3) and the fast decoder applies it; the encoder only
evaluates it with `vvc.sao_band` 1 (default 0: no measured gain). Callgrind (KristenAndSara
720p, 12 f, QP 38): −0.2 % instructions.

## Second reference (second-ref-vvc, 2026-11-14): `refs.second` in VVC

Backend support only; the engine picks the HQ frame (`second_reference.rs`)
and decides per CU (`encoder.rs` `with_secondary`). Off by default; with
`vvc.affine` on it is refused (affine candidate lists know one reference).

- **Syntax** (`references.rs`, `headers.rs`): the HQ picture in the engine's
  long-term slot is a second short-term entry of the local RPL0 on every P
  picture while it differs from the previous picture and lies within
  `MaxPicOrderCntLsb / 2 - 2` (126) POCs: a picture absent from the RPLs
  leaves the DPB (§8.3.2), so it stays listed, inactive, between uses. It is
  active (`sh_num_ref_idx_active_override_flag`, `NumRefIdxActive[0]` 2,
  `sh_collocated_ref_idx` 0 under TMVP) where the plan carries it as
  `secondary`. The SPS's `sps_max_dec_pic_buffering_minus1` grows by one
  (`Tools::second_reference`); default SPSs are unchanged.
- **CU syntax and prediction** (`syntax.rs`, `motion.rs`, `temporal.rs`):
  `ref_idx_l0` (truncated Rice, contexts 20/35, §7.3.11.7); merge
  candidates carry `refIdxL0` (zero candidates step through the active
  indices, the pairwise average takes the first one's, §8.5.2.2-5); AMVP
  takes only neighbours and history entries into the target picture (no
  spatial scaling in H.266, §8.5.2.10); the collocated vector keeps its own
  POC distance per 8x8 block and is scaled to the target's (§8.5.2.12);
  deblocking gives strength 1 across different references (§8.8.3.5).
- **Off path kept out of the reference index** (vvc-offpath, 2026-11-15):
  a picture of one active reference carries no index. Cells hold the
  vector alone (as before the port); the per-cell index lives in
  `MotionGrid::ref_indices`, written only in two-reference pictures. The
  merge/AMVP derivation and the deblocking motion test are written once
  over `motion::Candidate` and compiled for `Mv16` (one reference) and
  `RefMv` (two), chosen per picture. The collocated field stores vectors
  and its picture's reference distances, plus per-block indices only for
  a two-reference picture (`temporal.rs`). Merge lists know whether they
  hold indices (`MergeList::position` compares vectors alone without);
  the backend's cached predictors are dropped when the active reference
  changes (`set_active_ref`), so the cache stays keyed by the block, and
  vector bits take the predictors' reference (`Predictors::amvp_ref`).
- **Our decoder**: parses the RPL, keeps the listed pictures (a small DPB of
  at most two besides the current one), reads `ref_idx_l0`, predicts from
  the indexed picture. The SPS's DPB size tells it the stream keeps a second
  reference.
- **Conformance** (VVdeC, ffmpeg and ours, bit-exact): the landing check
  with `--param refs.second=1` (all six supported cases: main, starved,
  large at Default and VVC Fast; layers / refresh / timed are refused by the
  engine), plus CBR 720p (cheap and `refs.second_full`), QP 32, QP 45
  VVC Fast, a 300-frame starved still and a 600-frame single-key stream (POC
  wrap, the HQ frame leaving and re-entering the DPB); a roundtrip test
  (`second_reference_returns_to_the_key_and_decodes_exactly`).
- **Off path**: VVC Default streams byte-identical with `refs.second` 0.
  Cost against the pre-port parent (fd1be899^ = this head with fd1be899
  reverse-applied), VVC Default, 720p CBR 600, 31 f, crowd / bodycam /
  low-light:

  | Build | x86 callgrind instr | Jetson instr | Jetson cycles (min of 7) |
  |---|---|---|---|
  | fd1be899 as landed | +0.35 / +0.40 / +0.32% | +0.51 / +0.49 / +0.46% | +0.88 / +0.78 / +0.52% |
  | vvc-offpath | +0.085 / +0.093 / +0.104% | +0.14 / +0.13 / +0.15% | +0.55 / +0.22 / +0.42% |

  Jetson cycles of the same two builds moved by up to 1.1 points between
  runs (on: +1.31, +1.11, +0.88% on crowd), so cycles are within spread;
  instructions are not zero. What is left (x86, crowd, per function):
  `transform_tree::coded_units` +1.8M (untouched code, register
  allocation only), the predictor derivation +0.8M net, `encode_block`
  +1.9M, `record` +1.4M (five-entry history of `RefMv`), `mv_candidates`
  +1.3M (the reference filter), against −2.2M `memcpy` (Predictors copies
  now inlined). Same order as HEVC's port (+0.09% x86).
- **Measured** (VVC Default vs the same build, gating as shipped; engine
  gating is another agent's work):

  | Arm | fixed QP (quick, n=24) | CBR L1 | CBR L2 | CBR L3 (n=126) | x86 instr | Jetson cycles |
  |---|---|---|---|---|---|---|
  | cheap (`refs.second 1`) | J −3.0% [−4.9, −1.2] | −2.49% | −1.55% | −1.75% [−2.27, −1.29] BETTER | +6.0% | +8.2% |
  | full (`+ refs.second_full 1`) | J −3.3% [−5.4, −1.4] | −2.93% | −1.70% | −1.91% [−2.46, −1.44] BETTER | +11.4% | +13.7% |

  Fixed QP: `nceval.fixedqp ab`, draw `fixedqp-2026-11-14`. CBR:
  `nceval.screen --clips adopt`, draw 2026-11-14, no guards. CPU: x86
  callgrind crowd 720p 31 f CBR 600; Jetson `jcyc.py`, chart clips 150 f
  CBR 600, against the build with the lever off (+1.1% cycles over the
  base). L3 J per 1% Jetson cycles: cheap 0.21, full 0.14.
- `conformance::skip_chain_poc_wrap_and_key_recovery_match_standard_decoders`
  (VVdeC returned 3 of 262 pictures) was a test bug, not a stream bug:
  since frame hold went on by default (7ee79a2f, 2026-11-11) its still
  source is a run of repeats, which are not coded at all (`hold.rs`), so
  the stream held three pictures (IDR, one P, the requested IDR) and the
  test still expected 262. Both standard decoders agreed on those three.
  The test now sets `hold.enable` 0: 262 pictures, the POC LSB wrapping
  at 256 (§8.3.1, `log2_max_pic_order_cnt_lsb_minus4` 4), a skip chain
  and the IDR at 260 (no_output_of_prior_pics_flag 0, §C.5.2.2), bit-exact
  in VVdeC, ffmpeg and ours.

## vvc-default-prune (2026-11-14): win rates and pruning levers

Worktree `~/nanocodec-data/worktrees/vvc-default-prune`; scripts and logs in
`~/nanocodec-data/work/vvc-default-prune/` (`cg.sh` callgrind, `st*.py` win-rate
tables from an instrumented build (branch `scratch/vvc-default-prune-instr`,
not landed: `NCS` lines on stderr), `screens/` L1 logs, `ident.sh`). Jetson:
same directory (`jprof.sh` perf profile, `stagetab.py` + `stages_rules.py`,
`jcyc.py` cycles A/B with `BIN@param=value` specs).

**Stage table at 90174de5** (Jetson, chart clips, 150 f, CBR 600, core 3,
perf user cycles, M per frame, 3-clip mean; key frame included, it is 767 M
once, 5.1 M per frame):

| stage | VVC Default | HEVC Default |
|---|---:|---:|
| transform + quant | 11.90 | 4.61 |
| inter decision (ranking, sub-pel) | 8.10 | 6.06 |
| MC / prediction | 5.72 | 2.92 |
| ALF | 5.72 | - |
| memcpy / memset / alloc | 3.56 | 0.92 |
| MV predictors / motion grid / mode bits | 3.55 | 1.14 |
| intra search / prediction | 3.53 | 1.30 |
| analysis (HME, pre-analysis) | 3.53 | 3.18 |
| deblocking | 2.04 | 0.56 |
| coefficient pricing | 1.70 | - |
| entropy writing | 1.50 | 1.20 |
| trellis | 1.36 | 1.51 |
| total | 59.03 | 33.05 |

(HEVC's unmatched symbols fall in "glue", 5.9.) P frames only: the 32-point
staged forward alone is 3.5 M, `quantize_rect` 2.1 M, the 16-point forward
1.5 M.

**Win rates** (instrumented build, chart clips at 720p, 60 f, CBR 600, P
pictures only):
- Transform trials: of the inter transform blocks that pass the residual-SAD
  zero bound, 77% of 32x32 luma, 39% of 16x16 luma, 56% of 8x8 chroma and
  87% of 16x16 chroma still code nothing. An energy test (engine
  `zero_residual.rs`) separates them well once the 8x8 sub-blocks' allowance
  grows with the block (sub-block 4, gradient 1 at 32x32): it flags 46% of
  the tested 32x32 luma blocks, saving 22% of the full transforms, and
  zeroes 0.5% of the coded ones. The same scale for both parts (as AV2 uses
  it) flags 24% at 32x32 or, at 2, zeroes 2.3%.
- Inter ranking (`choose_inter_mode`): winners by leaf size 16 / 32 / 64:
  zero vector 24 / 25 / 71%, a cheap (merge / AMVP) vector 48 / 50 / 21%,
  the search vector unrefined 4 / 7 / 2%, refined 6 / 6 / 2%, the integer
  probe 11 / 9 / 4%, the refined cheap vector 7 / 3 / 1%. Where the search
  vector's whole-sample distortion is at least 1.1x the best cheap vector's,
  its refinement wins 1.2-5.6% and the unrefined vector never; below 0.9x,
  the refined cheap vector wins 0.5-3.5%.
- Intra test: DC beats inter on 16% of the 16x16 leaves that pass the gate
  (3% at 32), the directional estimate on 4%. P-picture intra CUs: 14.5 K
  searched, 4.5% fall back to inter, 66% end planar or DC.
- Pairwise merge confirmation: the SATD winner wins 82-84% of checks; the
  SATD leads are small (a 0.8 cost-ratio cut never fires).

**Levers (landed off, cb78523d and after; values and numbers for the
tuner in tuning.md "VVC Default pruning levers"):** `vvc.zero_residual_texture`
(1: Jetson -2.4%, L1 J -0.15%), `decision.seed_refine_ratio` (shared engine;
1.1: -1.7%, J -0.09%), `vvc.pairwise_merge_sure_ratio` (0.97: -0.4%),
`vvc.early_merge_lambdas` (HEVC Fast's early merge ported; 0.03: -0.9%,
J +0.27%), `vvc.inter_intra_estimated_only` (1: -2.9%, J +0.45%). Zero 1.25
alone: -4.1% at J +0.06%. Best
quality-neutral pair: zero 1 + seed 1.1, Jetson -4.05% at L1 J -0.01%;
with zero 1.25 and sure 0.97 -5.9% at +0.25%. The -8% target is **not** met
at equal quality by these: every P-intra cut costs J (`inter_intra_dc_only`
-4.4% cycles but +1.4% J in the bundle; `inter_intra_estimated_only`
+0.45% alone, +0.85% in the bundle).

Did not work / not pursued: the texture zero test with one scale for both
parts (scale 1 -0.3%; scale 2 -2.7% at J +0.62%); `decision.max_cheap_vectors`
4 / 3 (J +0.34% / +0.39%, curve reshaped); early merge 0.1 (J +2.7%).
Not built: an exact (Parseval-proof) zero test (its margin would have to
cover the staged forward's approximation); ALF and deblocking (worked over
by vvc-enc-speed / Astra). Port candidates: the grown sub-block allowance
for HEVC's SAD-only pre-transform zero test (the engine function is shared);
the seed gate is engine-wide but measured on VVC only.

## Coefficient pricing source view (2026-11-13)

Candidate `d2746327` against untouched `fea384fd`; artifacts and reproducible
probes in `~/nanocodec-data/work/astra-vvc-pricing/`. The shared syntax walk
uses a pricing-only source-magnitude view with a small unsigned group halo,
while writing/decoding retain the reconstructed grid. Every context neighbour
is later in grouped scan: first-pass clipping and reverse remainder ordering
make the complete source magnitudes equivalent. No bin, context update, or
`f32` addition is reordered. Singleton last groups use their known-zero halo;
pricing also skips the unused context derivation for the inferred last level.

Exactness: 3,744 randomized shape/channel/dependent-mode/context-state cases
compare bit-total `to_bits()` and every final context against the reconstructing
walk, including narrow ISP groups, 64-wide transforms, exhausted bin budgets,
and last levels at later groups' first positions. Complete native tests pass
(85 unit and 15 integration), strict all-target nc-vvc clippy passes; all 85
unit tests pass on ARM. All eight host encoder comparisons have identical
streams, reconstruction hashes, and own-decoder hashes.

Matched whole-encoder Callgrind, 720p CBR600, Default/Fast, one key and twelve
P frames (`P` = difference between 13-frame and one-frame totals):

| clip / preset | key Ir | 13-frame Ir | marginal P Ir |
|---|---:|---:|---:|
| crowd Default | -2.372% | -1.472% | -0.152% |
| crowd Fast | -2.574% | -1.406% | -0.001% |
| bodycam Default | -2.638% | -1.494% | -0.098% |
| bodycam Fast | -2.713% | -1.324% | -0.005% |

The same 73,988 crowd Default keyframe pricing calls cost 6,425 -> 5,628 Ir
inclusive (-12.4%); bodycam Default is 7,612 -> 6,534. This is a keyframe
improvement and does **not** reach the requested <=3,000 Ir/walk target.

Jetson core-3 isolated pricing probes (three interleaved rounds; two call
counts to remove setup; identical context snapshot included) improve all
12 selected cases. DC4/8/16/32 cycles/call: 533/585/783/1415 ->
513/564/717/1323 (-3.6..-8.5%). First16 coefficients improve 7.1..8.4%; dense
blocks improve 5.3..7.9%. An intermediate source-only variant regressed dense
blocks, and the first halo variant regressed DC; both were superseded, not
adopted. Raw final counters are `jetson-final-counts.json` and host
`probe-counts.json`.

Whole-encoder ARM cycles are **unmeasured**. Per PROCEDURES §1, the exact
whole-host comparison plus ARM equivalence tests and positive ARM per-call
cycles are the scoped adoption evidence; the extra matched ARM CLI build was
omitted. No whole-encoder ARM speed claim is made.

Cross-codec review: H.264/HEVC already read source levels directly; AV1 derives
contexts from complete magnitudes, and VP9 uses its source/token contexts.
AV2's reconstructed map contains coded low parts, including TCQ and hidden
parity, so this VVC clipping substitution needs a separate correctness proof
and profile there. No other codec change is included.

## vvc-default-speed (2026-11-13): stage table and exact cuts

Worktree `~/nanocodec-data/worktrees/vvc-default-speed`; scripts and profiles in
`~/nanocodec-data/work/vvc-default-speed/` (`cg.sh`/`cg3.sh` callgrind of the chart clips
at 720p CBR 600 (60 f plus key-only runs), `incl.py`/`selfp.py`/`calls.py`/`callers.py` per P
frame, `lines.py`/`q.py` per source line from a line-table build, `pw-*.txt` pairwise stats).
Jetson: `~/nanocodec-data/work/vvc-default-speed/` (`prof.sh` pcsample, `cyc.sh` jperf).

**Stage table at d3d34d6d** (x86 instructions, M per P frame, mean of bodycam_bc1 /
lowlight_city_night / crowd_mot17_09; inclusive):

| P frame | VVC Default | VVC Fast | HEVC Default | AV2 Default |
|---|---:|---:|---:|---:|
| total | 143.5 | 86.6 | 91.8 | 139 |
| analysis (shared) | 6.5 | 6.5 | 6.5 | 6.5 |
| planner | 8.5 | 8.5 | 4.9 | 4.1 |
| inter mode decision (engine) | 30.9 | 17.8 | 24.4 | 15.9 |
| block coding (encode_block) | ~56 | ~30 | 40.8 | 76.3 |
| of it: pairwise merge search + RD check | ~9 | 0 | | |
| loop filters | 27 (ALF 14.1, deblock 9.9, SAO ~3) | ~13 | ~6 (deblock ~2.5, SAO 3.3) | 22.6 |
| entropy write (end_frame) | 6.8 | 8.0 | 3.4 | |
| key frame (M, once) | 2563 | 1273 | 733 | 1534 |
| per frame at 150 f, one key | 159.6 | 94.6 | 96.1 | 148.7 |

VVC Default's +52 M per P frame over HEVC Default: loop filters +21 (ALF; deblocking's luma
kernel takes 930 instructions per 8-line edge against HEVC's 395, about 4900 edges per
picture, and the edge walk another ~4.5 M), block coding +15 (the pairwise merge check
about 9: 51 checks per crowd picture, 174 on lowlight, each two luma RD codings of ~32 K
instructions), the engine's inter decision +6.5 (more candidates measured), planner +3.6,
entropy writing +3.4. Key picture (2563 M, 10.7% of the chart frame): direction search 1629 M
(SATD proxy 433 M for ~28 directions per CU, luma RD of 4 candidates, chroma RD 214 M, ISP),
key planner 457 M (DC leaf cost per node); the coefficient pricing walk is 469 M of it (74 K
walks at 6.3 K instructions). Jetson pcsample (60 f, crowd / bodycam): no hot kernel lacks
NEON; libc memcpy 5.4 / 3.8% (input read 0.9%, context copies in the direction search),
`staged32_bounded` 4.2 / 4.5%, ALF `filter_block_row` 2.8 / 4.2%, deblock luma 1.4 / 2.8%,
MotionGrid record / predictors / split contexts ~3% together.

**Landed (exact, streams identical over 12 Default / Fast settings):**
- 3537ac94 (+ 6ec4d868 clippy): the pairwise merge confirmation reuses the candidate's and
  the vector's predictions: x86 lowlight -0.64%, crowd -0.48% (30 f).
- 1514c1c6: CABAC `Context` 16 -> 6 bytes (u16 states, u8 shifts): context-set copies per RD
  candidate shrink to 38%: key -0.9%, Default P -0.35%, Fast -0.17% (x86).
- `vvc.pairwise_merge_check` (lever, landed at 1 = unchanged): see tuning.md; 0 saves 3.1% of
  P instructions at quality +0.5% (L2), not worth it at Default's k 0.1.

**Jetson cycles** (jperf, 150 f CBR 600, 3 rounds, core 3; d3d34d6d -> 8d1a6af4, which also
holds the tuner's d9d2cfa0 lambda / rounding cut): crowd -1.6%, bodycam -1.9%, static -2.4%
(instructions -1.9 / -2.3 / -3.6%); `vvc.pairwise_merge_check` 0 on top a further -1.0 / -0.9
/ -0.6%. Per-frame ALF (crowd, 13 f): derivation pictures 21 M, reuse pictures 5.1 M (almost
all the exact filtering of the previously-on CTBs, which the output needs): nothing left there.

**Chart refresh at 8d1a6af4** (`chart_refresh.py`, VVC Default only): -53.80% @ 26.7 fps ->
**-53.98% @ 27.5 / 67.5 fps** (Jetson / x86; BD-PSNR-YUV -59.8 -> -60.2, VMAF v1 -59.6 ->
-59.3). Against HEVC Default (-49.3% @ 51.0 / 121): 1.85x Jetson time, 1.79x x86 (bar 1.3x).

**Final chart refresh at cba4292f** (VVC Default and Fast): VVC Default -53.98% @ **27.9 / 71.8
fps** (Jetson / x86; was 26.7 / ~62-65 at d3d34d6d); VVC Fast -46.45% @ 47.3 / 115.4. Ratio of
time to HEVC Default (51.0 / 121.0): 1.83x Jetson, 1.69x x86; to AV2 Default (31.5 / 85.5):
1.13x / 1.19x.

**What remains (measured shares; none of it is a free exact cut):**
- Deblocking: walk 300 instructions per edge visit (9000 visits, 2.7 M) plus `segment_motion`
  0.95 M, kernel 890 per 8-line luma edge (4200 per picture, 3.7 M): together 3.5% of a P
  picture, 2x HEVC's whole deblocking. Kernel request below. The walk is a dead end as an
  exact cut: an instruction-level profile spreads its 300 instructions evenly over plane
  views (~13%), cell lookups (~12%), the edge record (~15%) and the block QPs (~8%); one cell
  lookup per visit saved 0.01% of the encode, per-plane lazy QPs cost +1% of the walk.
- Pairwise merge: `vvc.pairwise_merge_check` 0 (tuner).
- Key picture: the coefficient pricing walk (469 M, 18%), the SATD proxy (433 M) and the RD of
  4 candidates; levers `vvc.rd_candidates`, `chroma_rd_candidates`,
  `isp_residual_gate` (tuner).
- P-picture intra search on crowd: `block_mode` 11 M per P picture (8%), lever
  `vvc.inter_intra_dc_only` (tuner).
- MotionGrid cells: landed compact (below).

**Landed after the stage table: compact MotionGrid cells** (84 -> 40 bytes: one vector per
cell, an affine CU's sub-block vectors derived from its model, kept once per picture in
`affine_models`). Streams identical (12 Default / Fast settings, and 12 more with
`vvc.affine` 2). Jetson cycles (150 f CBR 600, 3 rounds): Default -0.8 / -0.8 / -1.1%, Fast
-1.3 / -2.7 / -0.8% (crowd / bodycam / static); x86 instructions +0.02..+0.07% (Default),
+0.24% (Fast): memory traffic, which callgrind does not count.

**Kernel requests (Astra):**
1. `nc_dsp::vvc_deblock` in-place luma edge (`inplace.rs`, AVX2 and NEON): 890 x86
   instructions per 8-line edge against HEVC's `hevc_luma` 395; 3.7-4.4 M per 720p P picture
   (2.9% of VVC Default, ~5% of VVC Fast; Jetson 1.4% / 2.8% of Default / Fast cycles).
   Target <= 450: decide both 4-line segments in one pass, return before any filter
   arithmetic for segments decided off, keep the common short (3-sample) filters in 8 lanes
   without the long filter's 16-position widening. Reference: VVenC `LoopFilter`
   (BSD-3-Clause-Clear), the scalar `vvc_deblock::luma_edge` for the checkasm test.
2. The coefficient pricing walk (`nc_vvc::coeff::emit_rect` / `emit` with `io: &mut BitCost`,
   i.e. `walk_sized::<BitCost>`): 6.3 K x86 instructions per walk, 74 K walks and 469 M of a
   2.5 G key picture (18%), about 2 M per P picture. Exact definition of the request:
   - **Inputs:** the levels of one transform block's coded region in raster order (`&[i32]`,
     `transform_tree::coded_samples(w, h)` long; zero blocks are never priced), its size
     (sides 4 to 64 with the coded region at most 32x32, or a luma intra sub-partition 1 or 2
     wide / high, at least 16 samples), the channel (0 luma, 1 chroma) and the
     `CoeffContexts` (with its `dependent` flag: dependent quantisation's state machine and
     no sign hiding when set; Default has it off).
   - **Outputs that must be bit-exact:** (a) the `f32` bit total `BitCost.0`, accumulated
     in the walk's coding order: every regular bin adds `Context::bits(bin)` (the 256-entry
     `BITS` table) before that context's `update(bin)`, every bypass bin adds its bit count
     as `f32`; the same additions in the same order (f32 addition is not associative: a
     reordered sum changes RD decisions and streams); (b) the `CoeffContexts` state after
     the walk (every context updated as in §9.3.4.2 by the same bins in the same order).
     The levels are not needed back (the pricing path discards them).
   - **What the syntax is:** `walk` in `coeff.rs` (last position prefix / suffix, coded
     sub-block flags, sig / gt1 / parity / gt2 in the regular pass under the context-coded
     bin budget `context_bin_budget`, then remainders with the template Rice parameter,
     bypass levels, signs with sign hiding over spans > `SIGN_HIDING_THRESHOLD`).
   - **Where the time goes now:** zeroing and indexing a padded `i32` level grid per walk
     (`Levels`, up to 40x40), the five-neighbour template per position, and the per-bin
     context update. A pricing-only walk can keep the template sums in `u8`/`u16`, touch
     only the coded groups, and skip materialising signs. Test: the existing walk as the
     reference on random levels of every size / channel / dependent setting (the checkasm
     style), comparing `BitCost.0` bits (`to_bits`) and every context.
   Target: <= 3 K instructions per walk (key picture -9%).

## vvc-enc-speed (2026-11-13): ALF bank reuse, where VVC Default's CPU goes

Worktree `~/nanocodec-data/worktrees/vvc-enc-speed`; binaries, logs and tools in
`~/nanocodec-data/work/vvc-enc-speed/` (`tools/prof.sh` per-frame callgrind at CBR 600,
`tools/pf.py`, `tools/costbatch.py` tune cost, `tools/ident.sh` stream identity without
files, `tools/longh.py` the tuner's long-horizon guard for any params). Jetson:
`~/nanocodec-data/work/vvc-enc-speed/` (`jbuild.sh`, `mkw.sh`, `cyc.sh`).

**Profile at 321c291e** (x86 callgrind, crowd_mot17_09 720p CBR 600, 13 f; M instructions):
VVC Default P 153.1 vs HEVC Default 88.4, key 2703 vs 691; VVC Fast P 85.3, key 1239.
P-frame excess over HEVC: ALF about 24 (`decide` 19.9: exact filtering of every candidate
CTB 6.5, statistics (Gram, samples, class scatter) about 6, bank derivation (Wiener,
groups, merging) about 4, estimate choice 1.5; classification 2.5 and the padded copy
outside it), deblocking +8 (Astra's), the leaf coding and entropy writer +4, the
directional P intra about +5 (`vvc.inter_intra_dc_only` 1 on Default: x86 P -2.9%;
`decision.intra_directional` 0: -0.9%; tuner's levers), the engine's inter decision +3.
`quantize_rect` (23.6) is the leaf coding as HEVC's `code_residual` (22.5), not an
excess. Key: the leaf direction search 1815 (`luma_cost` RD 764, the SATD proxy 445,
chroma 216, ISP 100) and the key planner 742; its levers (`vvc.rd_candidates`,
`vvc.angular_candidates`, `vvc.angular_step`, `vvc.isp`) are the tuner's.

**Landed: temporal bank reuse** (`vvc.alf_bank_interval`, `vvc.alf_reuse_on_only`; Default
4 and 1). VVenC's APS reuse: a P picture re-signals the bank derived up to N pictures
earlier (every picture still carries its own APS, so loss resilience is unchanged)
without statistics, derivation or the estimate pass, deciding its CTBs on the exact error
change only; with `alf_reuse_on_only`, only in the CTBs the previous picture filtered (the
rest are not classified or filtered until the next derivation). A picture whose reused
bank no CTB chose makes the next one derive. Reuse needs `vvc.alf_exact_decision` and no
fixed sets. x86 tune cost P (geometric mean, COST_CLIPS): 183.2 -> i2 178.3, i4 175.8, i8
175.6; with on-only i4 172.9, i8 172.1. Jetson cycles (CBR 600, 150 f, crowd / bodycam /
static): i4 -2.8 / -4.2 / -3.9%, i4 + on-only -3.1 / -4.6 / -3.7%. J_real (k 0.1): i4 L2
quality +0.1 / 0.0% (J -0.36%); i4 + on-only L2 0.0 / 0.0% (J -0.57%), L3 BETTER (pooled
n 127, J -0.40% [-0.48, -0.31]); i8 + on-only L2 0.0 / -0.1%. Long horizon (720 f, keys
10 s): J +0.39% (z 0.85; crowd_mot20_02 +0.45%), no guard.

**Key picture** (x86 callgrind, crowd CBR 600, 2703 M; profiling build tree): the
direction search 1815 M (SATD proxy 445 M for 28 directions per CU, luma RD 380 M for 4
candidates, ISP about 380 M, chroma RD 216 M), the key planner 742 M (DC transform leaf
cost at every node 452 M). Two kernels carry much of it and are leads for the kernel
owner: `vvc_intra` angular `predict` (the generic code instantiated for AVX2) 449 M self
(16.6% of the key picture, 2.1 M of a P picture), and the rectangular forward DCT
`vvc_forward_dct` 235 M (8.7%: ISP strips and other non-square blocks take the scalar
rectangular transform). Landed as levers, off (values for the tuner, tuning.md):
`vvc.chroma_rd_candidates` (VVenC's chroma SATD pre-selection) and
`vvc.isp_residual_gate` (VVenC's fast ISP). The VVenC fast-intra items already present
as levers: coarse-to-fine angular SATD (`angular_step`), SATD shortlist size
(`rd_candidates`), cost-ratio termination (`rd_proxy_margin`), MPMs always ranked.
ALF search settings take non-base values (`nonbase.vvc.alf_*`, 2cd6412c).

**Status at stand-down (2026-11-13, after d92bf49e).** Landed: 3a3d48f5 (bank reuse in
Default, chart 34d6f18b: Jetson 25.9 -> 26.7 fps, BD-J unchanged), 2cd6412c (ALF search
settings per picture), d92bf49e (key levers, off); AV1/AV2 exact cuts e498b196. VVC
Default P frame now 145.9 M vs HEVC Default 88.4 (x86, crowd CBR 600): about 1.65x
against the 1.3x bar. The structural list is exhausted; what remains:
- ALF, about 15 M per P frame: exact pass 6.6 M (filtering 5.5 M, needed by the chosen
  CTBs anyway), classification 2.4 M, statistics and derivation on derivation pictures.
  Derivation on base pictures only is available as `nonbase.vvc.alf_bank_interval`
  (not screened). Skipping the exact pass for clear-cut CTBs would save only their SSE
  and AC-energy measurements (about 1 M) and was not built; classification already
  runs only on CTBs that may be filtered (candidates; on reuse pictures the previously
  filtered ones).
- Lever values (tuner, tuning.md): P intra (`vvc.inter_intra_dc_only`,
  `decision.intra_directional`), key search (`vvc.rd_candidates`,
  `angular_step`, `chroma_rd_candidates`, `isp_residual_gate`), ALF intervals.
- Kernels (Astra): `vvc_intra` angular predict, the rectangular forward DCT, and
  deblocking (about +8 M per P frame over HEVC, mostly kernels).

## fast-catchup (2026-11-11): tonight's Default arms screened for VVC Fast

Each lever alone on top of VVC `fast`, staged J_real at k 0.6 (worktree
`fast-catchup`, logs `~/nanocodec-data/work/fast-catchup/logs`; x86 tune cost,
Jetson jperf instructions crowd_mot17_09 / bodycam_bc1 720p CBR 300 150 f):

| lever | x86 | Jetson | J_real | result |
|---|---:|---:|---|---|
| `vvc.tx64` 1 | -3.0% | -5.4% / -7.9% | TRAIN BETTER -2.4% (quality -0.4% / -0.8%); VAL proxy-5 WORSE +1.7%, bodycam_airport +18.3% / +19.3% (guard) | off |
| `vvc.isp` 1 (8x8-32x32) | +5.1% (key +104%) | +3.7% / +2.9% | proxy-6 +2.1% (quality -1.0%) | off |
| `vvc.chroma_search` 1, inter 0 | +0.8% (key +17%) | +1.9% / +1.0% | TRAIN WORSE +0.1% (quality -0.3% / -0.4%) | off |
| `decision.intra_directional` 1 | +0.1% | +0.5% / +1.7% | proxy-4 +0.1%, quality 0.0% (DC-only P intra) | off |

**The Default's tx64 has the same hole:** Default tx64 1 vs 0 on bodycam_airport alone (k 0.1,
full gate): J_real +14.5% (full +15.3%, low +13.8%; PSNR-YUV +20.2%, VMAF v1 +15.0%, worst-1%
NEG +3.1%), three guards. The Default adoption (res-indep) was screened on TRAIN only. Likely
the AV1 story (deebb63a): a 64-point transform cannot follow rate control's coarse steps on a
starved high-motion clip; worth a ceiling split like AV1's before tx64 goes anywhere else.

## vvc-tx64 (2026-11-10): 64-point transform units (`vvc.tx64`, landed off)

Worktree `~/nanocodec-data/worktrees/vvc-tx64`, evidence `~/nanocodec-data/work/vvc-tx64/`
(`tools/mini.py` streamed fixed-QP/CBR points incl. FoodMarket from a memfd, `tools/bd.py`,
`results.jsonl`, `screen1.log` / `screen3.log`, `cpu*.txt`).

**What it does.** `vvc.tx64` 1 (with `vvc.ctu_size` 64 and `vvc.mtt` 0; ignored otherwise)
sets `sps_max_luma_transform_size_64_flag` (`headers::Tools::large_transforms`): a 64x64 CU
is one transform unit, a 64-point DCT-II luma TB coding its 32x32 lowest frequencies
(§7.3.11.11 zero-out) and 32x32 chroma TBs. A TB's levels are stored compactly as its
coded region (`transform_tree::coded_samples`), so quantisation, trellis, dependent
quantisation, sign hiding and coefficient coding work on 32x32 unchanged; only the
last-position contexts follow the 64-point side (§9.3.4.2.4 `offsetY[5]` 15, `cMax` of
the zero-out side) and the inverse scaling the 64x64 area. MTS and ISP never apply at 64
(ISP's flag is coded 0: with MaxTbSizeY 64 a 64x64 intra CU signals it). Intra 64x64 CUs
predict as one block (`Dsp::vvc_intra_predict_rect`, scalar); their direction is priced
on the 32x32 top-left quadrant (pricing every candidate at 64 cost +7% instructions).
Our decoder's own-stream path reads the flag; the general decoder already handled 64-point
TBs. Conformance: `large_transforms_match_standard_decoders` (ours = recon = VVdeC =
FFmpeg 8, plain / trellis / dep-quant / ISP+MTS / random decisions, QP 4-51, edge CTUs);
all 14 ignored conformance tests pass; a real 720p bodycam stream decodes identically in
all three decoders.

**Kernels (nc-dsp `vvc_tx64`).** Forward (encoder, approximate, Mark's design): 2x2-mean
residual (new SIMD kernel, generic over `I16Pairs` + `narrow_pairs`, AVX2/NEON/SIMD128,
checkasm), the existing 32-point forward, then a `cos(πk/128)` repair per dimension. Error
vs the exact low half (tests): smooth content 1.9% below diagonal 16, ~68% above (aliasing,
tan(πk/128)); the repair helps 5-7% above diagonal 16. Fixed-QP mini-BD with an exact
forward instead: -2.2% vs -2.0% (noise): the approximation costs nothing measurable.
Inverse (normative): `Dsp::vvc_inverse_dct64`, exact (bit-identical to the general
`vvc_primary::inverse`, tests and checkasm), scalar sums bounded to the nonzero rows and
columns, i16 out.

**Results.**
- Fixed QP 42/47/52, 90 f, vs tx64 0: PSNR-YUV -1.6% (bodycam -2.5, crowd -0.6, FoodMarket
  -2.9, pan_jaad_0117 -1.6, static_cam22 -0.2), VMAF NEG +0.0%. Much of the PSNR-YUV gain
  is chroma (one 32x32 chroma TB instead of four 16x16).
- CBR 150 f (PSNR-YUV / NEG at equal rate): bodycam 100k +0.31 dB / +0.36, 300k +0.07 /
  +0.12; FoodMarket 100k +0.15 / +0.11, 300k +0.04 / +0.22; crowd 100k -0.00 / -1.06,
  300k -0.02 / -0.13.
- Staged J_real (first build, 64-point direction search): TRAIN 18 clips BETTER on quality
  alone, J_real -0.4% (full -0.2, low -0.6; bodycam -1.9/-2.6, static +1.9/+1.6), no
  guards, periodic pulse +0.19 dB. That build cost +8.4 / +12.2 / +2.4% instructions
  (crowd / bodycam / static, x86 callgrind, CBR 300, 30 f).
- Final build (quadrant direction pricing, sparse inverse): +2.4 / +4.6 / -0.2%
  instructions (geomean about +2.3%). Staged screen with `--dcpu 2.3` at k 0.1: proxy-4
  +0.5% and proxy-6 -0.0% (both with the static class over its +3% guard), TRAIN 18 clips
  J_real -0.1% (full -0.2%, low -0.5%), no guards, "BETTER" by the tool but within noise
  of zero. Not adopted into Default or Fast: it needs the planner change below (or cheaper
  64-point kernels) to pay.
- Why the gain is far below VVenC's 9.5% (Fable's `vr-tb32` ablation): our partition
  planner decides 64 vs 32 by prediction variance, blind to the transform, so 64x64 CUs
  keep the same share of the area (bodycam QP 52: 46-47%, 10% with residual) instead of
  growing. An opt-in planner RD confirmation of 64x64 splits (coded cost of the leaf vs
  the four children; probed, not landed) gave PSNR-YUV -2.1% but NEG +1.5% with tx64 and
  +0.9% / +0.9% without.

**Off path** (`tx64` 0, streams identical, 31 f crowd CBR 600, `offpath_ab.sh`): the
landed commit cost +0.56% x86 instructions (first version +3.8%: zeroed 64x64 search
buffers). The follow-up (intra reference edges sized per block, `intra::EdgeReferences`:
64x64 ones only for 64-point blocks) took -0.54% / -0.67% x86 (Default / Fast) and -0.67%
Jetson instructions, -1.2% cycles. Left against the tree before tx64: x86 +0.18% / +0.22%,
Jetson +0.18% instructions, mostly the trellis' last-position pricing and the coded-region
bookkeeping per transform block. Checkasm of the new averaging kernel: AVX2, NEON (Jetson),
SIMD128 and SIMD128 + relaxed SIMD all pass.

**Next.** Make the planner transform-aware at 64 (res-indep's area); SIMD or a partial-
butterfly inverse and a vector 64x64 intra predictor to remove the remaining CPU; Jetson
cycles. Other codecs (checked, no change needed): AV1 codes TX_64X64 (32x32 zero-out) for
64x64 blocks and the block-size transform otherwise; Default RD-tries the 4-way inter split
(`av1.inter_tx_split`, energy-gated), Fast never splits; intra is always whole. AV2 likewise
(`av2.tx_split` / `p_tx_split` 1: whole Tx64 or an RD 4-way split; P-frame intra whole).
VP9 starts from the largest (32x32; a 64x64 block must use four) and RD-tries smaller
(`vp9.inter_tx_depth` / `intra_tx_depth` 2).

### Note from res-indep (2026-11-11): 64-point level amplitude at the ceiling

A transform's quantisation is orthonormal-consistent, so one level of an
N-point basis adds about step/N sample values of amplitude: the 64-point
transform is twice as fine per level as the 32-point one at the same QP.
AV1 hit this: at qindex 255 its TX_64X64 level is 228/64 = 3.6 sample values,
too fine for 720p at starved rates (CrowdRun 100 kbps wants about 6.3), so
720p skipped into stale patches. AV1 now codes 64x64 inter blocks with four
TX_32X32 past twice the qindex-255 λ (`av1.ceiling_tx_split`, deebb63a:
CrowdRun 100k 20.00/.584 → 20.21/.605 PSNR-Y/MS-SSIM). For VVC the ceiling
is far away: at QP 63 a 64-point level is 912/64 = 14 sample values (QP 51,
our 720p FoodMarket 100k, about 3.6). Nothing is needed now. If VVC ever
plans past QP 63 (λ headroom, which VVC does not support yet), fall back to
four 32-point TUs the same way, from about QP 57 equivalent.


## vvc-intra (2026-11-10 night): intra replay, ISP on 8x8 CUs

Worktree `~/nanocodec-data/worktrees/vvc-intra`, target `targets/vvc-intra`; binaries, logs and
tools in `~/nanocodec-data/work/vvc-intra/` (`bins/`, `logs/`; `tools/rt.sh` streamed round trip
recon / ours / VVdeC / FFmpeg 8, `tools/cost.py` x86 tune cost, `tools/jbuild.sh` +
`tools/jtime.sh` Jetson build and jperf, `tools/screen.sh`, `tools/longgop.sh`).

**All-intra replay** (the step the Fable diagnosis could not run; fixed QP 32-47, 8 f, the four
TRAIN clips, vs VVenC `vr`, YUV / Y BD; `results.jsonl` names `ir*`, `intra-isp8`):

| ours, all-intra | YUV | Y |
|---|---:|---:|
| own decisions (before) | +6.4% | +13.9% |
| own decisions, ISP on 8x8 (landed below) | +4.3% | +11.4% |
| VVenC's partition, our modes and ISP (`ir8-part`) | **-0.6%** | +6.0% |
| VVenC's partition, modes and ISP flags (`ir8-full`) | +1.8% | +9.5% |

VVenC's all-intra partition is square only (no MTT in `vr`), so the replay is exact apart from
its 64x64 ISP CUs (we cap transforms at 32). Split: **partition choice ~5 points** (YUV 4.9, Y
5.4), **mode choice none** (VVenC's own modes do 2.4 / 3.5 points worse in our encoder than our
mode search on the same blocks), and the rest (+6% Y at -0.6% YUV) is the chroma-for-luma trade
(chroma-policy) and residual coding. Before 8x8 ISP the replay was confounded: VVenC uses ISP on
13-35% of its 8x8 CUs, which we could not replay (`ir-full` +5.3 / +13.8 was worse than
`ir-part` +2.1 / +9.3). So the intra item left is the **key-picture partition** (planner owners).

**ISP on 8x8 CUs** (adopted, `vvc.isp` 1 now covers 8x8 to 32x32; `isp.rs`): 8x2 strips and
2x8 columns. Narrow luma transform blocks: 1x16 / 2x8 coefficient groups (`scan::group_shape`,
the scan tables, trellis places, `CodedGroups`, `last_significant`), the forward DCT with the
2-point basis and an untransformed 1-sample side (nc-dsp `vvc_forward`), `VvcQuantizer::rect`
from 16 samples, a scalar residual and residual add for blocks the kernels do not take. 2-wide
columns predict as one 4-wide region (§8.4.5.1 `predRegDiffFromTB`) through `isp::Predictor`
(shared by the encoder search, its reconstruction and the subset decoder; it caches the region).
Deblocking filters only the sub-partition edges on the 4-sample grid. nc-dsp's square-CU
`vvc_isp_predict` is gone: `vvc_intra_predict_isp` gives identical output (tested over all
directions) and handles every shape. With MTS enabled 8x8 CUs keep no ISP (no 2-point DST
kernels; MTS is off everywhere). The search stops a candidate once its partial cost reaches the
best (exact: both terms only grow; key instructions +35% -> +29%).
- Conformance: `intra_sub_partitions_match_standard_decoders` now also with `vvc.isp_inter` 1;
  `tools/rt.sh` crowd / bodycam / lowlight / pan at QP 32 / 45, CBR 300, `isp_inter` 1 at QP 37,
  CBR 150 at CTU 32: recon = ours = VVdeC = FFmpeg 8 on all 20.
- CPU: x86 tune cost +2.3% (key +29%, P +0.9%); Jetson cycles +0.9% / +0.1% (crowd / bodycam,
  CBR 300, 150 f); with ISP off, P instructions +0.13% (the narrow branches in the quantiser).
- Quality: all-intra -2.0% YUV / -2.2% Y vs ISP on 16/32 only (static -4.4%). Staged J_real
  (k 0.1, dCPU +1.1%): TRAIN BETTER (full -0.3%, low -0.3%, 5/18 worse), VAL BETTER, J_real
  -0.2% (full -0.4%, low -0.3%; worst-1% Y -0.9%, NEG -0.9%), no guard, pulse +0.04 dB. Long GOP
  (900 f, one key, CBR 300, Y by thirds): pan_bdd 33.47 / 28.47 / 31.68 vs 33.48 / 28.46 /
  31.68, chirla 37.32 / 38.71 / 38.09 vs 37.27 / 38.56 / 37.98.
- `vvc.isp_inter` 1 on top: x86 P +9.6% (unchanged by 8x8: +0.4% more), not re-screened yet.

**Chroma direction search on key pictures** (adopted: `vvc.chroma_search` 1 with the new
`vvc.chroma_search_inter` 0; Fast keeps 0): the five-candidate full-RD chroma search of key-picture
intra CUs only. x86 tune cost +0.42% (key +6.3%), Jetson cycles +0.3% / +0.4%. Staged J_real
(k 0.1): TRAIN BETTER, -0.2% (full -0.2%, low -0.3%; PSNR-YUV -0.6%, NEG 0.0%), VAL BETTER,
-0.5% (full -0.5%, low -0.6%; static -1.6%), no guard, pulse +0.02 dB; long GOP neutral. All
pictures (`chroma_search_inter` 1) costs +1.3% x86 (P +1.0%): not screened.

**Not adopted** (staged J_real TRAIN, k 0.1, on the build with both changes above):
- `vvc.coarse_inter_intra` 0 (full P-picture intra direction search; the closed-loop point the
  Fable diagnosis left unrun): x86 tune cost +5.5% (P +5.9%); WORSE, J_real +0.4% (full -0.1%,
  low -0.1%; crowd +0.0% / +0.2%). Teacher-forced the crowd gain was 4.3 points of a P frame's
  bits; closed loop it does not show.
- `vvc.isp_inter` 1 (P-picture ISP, now with 8x8): x86 +7.9% (P +8.4%); WORSE, J_real +0.7%
  (full -0.1%, low -0.0%). The rectangular transforms are scalar; even free it buys nothing.

**Next** (intra): the key-picture partition is the remaining all-intra item (~5 points vs
VVenC, planner owners); 64x64 ISP comes with the 64-point transform (`isp::signalled` already
allows it once `MAX_TB_LOG2` is 6; its parts are 64x16 / 16x64); ISP with MTS needs a 2-point-side
DST-VII forward. Diagnostic build with the Fable hooks on top of 8x8 ISP: `bins/diag-isp8`.

## Directional P-frame intra estimate (p-intra, 2026-11-11)

The Default turns on the engine's directional intra estimate
(`decision.intra_directional` 1, `decision.intra_directional_dc_ratio` 2)
with VVC's fallback (`backend.rs` `inter_fallback`): a CU the estimate sent
to intra compares its best direction's RD cost (`intra::choose`, first
transform unit, scaled to the CU's area) with `inter_leaf_cost` of the
vector it beat and codes the cheaper; a CU whose search is DC only falls
back. J_real k 0.1 (dCPU 0.8; cost-clip P frames +0.7%): TRAIN BETTER
-0.3% (quality -0.3% / -0.3%; static_meva_hospital +0.9% / +1.9%), VAL
proxy-5 BETTER -1.0% (every class better), pulses +0.01 / +0.05 dB.
Single-key 300 f CBR thirds (off -> on): crowd_mot20 400 kbps
+0.02/+0.06/+0.05 dB, pan_bdd 600 kbps +0.04/+0.01/+0.02, chirla 150 kbps
34.95/36.97/38.19 at 156.2 kbps -> 34.77/36.84/37.86 at 152.6 kbps (2.3%
fewer bits, -0.13..-0.33 dB: the static long clip is the weak spot, as
meva_hospital in TRAIN). VVC `fast` keeps it off. Overview:
[h264.md](h264.md), "P-frame intra: directional estimate".

## Fable gap diagnosis (vvc-fable, 2026-11-10): the gap is not partition or mode decision

Analysis only: no encoder change landed. Worktree `~/nanocodec-data/worktrees/vvc-fable`; the
diagnostic hooks are commit 59b58718 on branch `vvc-fable-diag` (env-gated, **never land them**);
evidence, tools and frozen binaries in `~/nanocodec-data/work/vvc-fable/` (`results.jsonl`
closed-loop points, `tf.jsonl` teacher-forced points, `st/` streams and dumps, `bins/diag9` the
last diag build, `bins/base` = 7c2c1627). Everything below is **fixed QP** (42/47/52, 90 frames,
flat QP both sides: ours `--param rate.cadence_fixed_qp=0 --key-qp-offset 0`), TRAIN clips
bodycam_bc1 / crowd_mot17_09 / pan_jaad_0223 / static_cam22, anchor VVenC `vr` (vvc-gap below;
its tool printout: ALF, TMVP, MIP, LFNST, MTS, JCCR, DepQuant off, max TB 64, λ = 0.57·2^((QP−12)/3)
as ours). **No CBR / J_real measurement was made.**

**Gap re-measured** (key at the P QP on both sides): ours vs `vr` PSNR-YUV **+21.0%**, PSNR-Y
**+34.8%**, NEG **+27.4%** (bodycam +36.8 / +47.9 Y). The luma gap is far larger than the YUV
headline because we code chroma 1-1.5 dB better than VVenC.

**Decisions are not the cause.** VVenC's CU partition, intra/inter choice and vectors replayed in
our encoder (`NC_REPLAY`): YUV +18.5%, Y +34.4%, NEG +25.5% vs `vr`, i.e. 2-3 points better than our
own decisions (bodycam +37 -> +25 YUV, the one clip where they matter). No planner or decision
param moves more than 2-3% (planner λ x8 -2.5%, 8x8 inter blocks +2.9%, `decision.lambda_scale`
1.0/1.4 -1%). The vvc-gap row "engine RD at equal tools -24%" is therefore misattributed.

**Teacher forcing** (`NC_TF`: every P frame coded with VVenC's decisions from VVenC's own decoded
reference, fed through a FIFO): our P-frame bits vs VVenC's at equal luma PSNR (+0.02..+0.16 dB),
bodycam QP 42 / 52, crowd QP 42 / 52:

| | bc 42 | bc 52 | crowd 42 | crowd 52 |
|---|---:|---:|---:|---:|
| Default | +21% | +78% | +44% | +71% |
| `vvc.chroma_qp_offset` 6 (chroma PSNR within 0.3 dB of VVenC's) | +9.7% | +41.5% | +16.8% | +19.6% |
| + TU zero-out at 1.5λ (`NC_ZERO_RD=1.5`; luma -0.03..-0.21 dB) | -13.8% | +10.2% | +5.5% | +3.4% |
| chroma 6 + ALF off | +3.8% (-0.06 dB) | +41.1% | +11.7% (-0.05 dB) | +18.0% |
| chroma 6 + merge list 2, TMVP off | +7.9% | +36.0% | +15.4% | +17.9% |
| chroma 6 + P-frame intra: VVenC's modes, or `vvc.coarse_inter_intra` 0 | +9.1% | +41.1% | **+12.4%** | +17.8% |

- **Chroma allocation** is the largest stage (11-51 points of P-frame bits). It is a metric trade
  (closed loop, offset 6: Y -5.5%, NEG -5.8%, YUV +23.5%; offset 3: Y -3.3%, YUV +10.6%). Owned by
  the `chroma-policy` agent: no VVC-only fix.
- **The quantiser is equivalent to VVenC's RDOQ.** Per-TU comparison on identical coefficients
  (`NC_LVCMP`, inter luma, CUs up to 32x32; VVenC's actual levels priced with our distortion and bit
  model): bits ours / VVenC per frame 3795 / 3699 (bc 42), 245 / 188 (bc 52), 5062 / 4777 (crowd 42),
  892 / 770 (crowd 52); J = D + λR equal within 0.2% in all four. The TUs only we code are J-neutral
  before signalling cost. VVenC's `QuantThr` (trailing coefficient groups all under one step are
  dropped; `NC_QTHR=1`) explains 2-5 points only.
- **Residual keep/drop.** Under replay we code residual in ~196 inter CUs per frame that VVenC
  leaves empty (about 2 levels each) and leave empty ~80 (bc) / ~63 (crowd) that it codes. A per-TU
  check (coefficient bits + 1) pays little in closed loop, as H.264's `residual_rd` did: own
  decisions at 1λ Y -1.5% / YUV +0.1%; at 1.5λ Y -2.9 points, YUV -1.5, NEG -1.0; at 2λ Y -2.4%
  (static -8.6%, bodycam +2.3%); replay + chroma 6 at 1.5λ Y -5.5 points. Teacher-forced it only moves
  along the frame's R-D curve (1λ removes 4-10 points of bits for <= 0.04 dB). A shared-engine,
  signalling-aware (skip -> merge + cbf, about 3-4 bits more) per-CU version was **not built**.
- **Loop filters are not a loss**: per stage (`NC_SRC` dump) ours add 0.10-0.18 dB luma, VVenC's
  0.07-0.11 dB; ALF off under replay is +2.8% Y.
- **64x64 transform** (owned by `vvc-tx64`): VVenC `vr` with `--Log2MaxTbSize 5`, P coding: YUV
  **+9.5%**, Y +1.9%, NEG +1.1% (bodycam +16.4 / +2.9, pan +14.0 / +3.1, crowd +3.5 / +1.0, static
  +4.2 / +0.4); all-intra +1.7% / +0.5%. Mostly chroma (one 32x32 chroma TB instead of four 16x16).
  `results.jsonl` names `vr-tb32` (90 f), `iv-tb32` (8 f).

**P-chain amplification (why per-frame gains do not carry).** Free-running with VVenC's decisions,
chroma 6 and the 1.5λ zero-out (bodycam QP 42, `tools/tf2.py`, `NC_TF_FRAMES=0`): luma vs VVenC
+0.26 dB at the key, -0.5 dB by frame 10, -0.8 dB by frame 60 at equal bits; teacher-forced every
frame the same configuration is -0.21 dB at -14% bits. A per-frame inefficiency of ~10% at VVenC's
quality (bc 42, chroma 6) becomes ~+33% PSNR-Y closed loop: distortion left in a frame is paid
again by every frame that predicts from it, bits are paid once. So (a) small per-frame items
(side info, intra-in-P, 64x64 CUs, marginal TUs: 1-4% each) are worth about 3x in the chain, and
(b) anything that trades a frame's quality for bits at λ (zero-out, stronger trellis λ) looks good
teacher-forced and nets little closed loop. Judge residual-stage changes closed loop only.

**Key frames and intra.** Closed-loop split (per-frame BD on PSNR-Y, `tools/pbd.py`): key +21.6%
(bc) / +24.1% (crowd); P frames +49% / +31% own decisions, +41% / +32% replay. All-intra (8 f, QP
32/37/42/47, `INTRA=1`): ours vs `vr` YUV **+6.4%**, Y **+13.9%**, NEG +12.9% at 0.33x CPU.

| VVenC all-intra, vs `vr` | YUV | Y | | ours all-intra, vs Default | YUV | Y |
|---|---:|---:|---|---|---:|---:|
| ISP off | +6.0% | +6.0% | | `vvc.isp` 0 | +1.3% | +1.6% |
| RDOQ + sign hiding off | +3.2% | +4.7% | | `quant.trellis_key` 0 | +0.8% | +1.0% |
| MTS on (explicit) | -1.8% | -2.1% | | `vvc.trellis_key_lambda_scale` 1 | -1.0% | +0.2% |
| MIP on | -1.6% | -1.9% | | `vvc.rd_candidates` 0 or 8 | -0.7% | -0.6% |
| LFNST on | -0.9% | -1.3% | | `vvc.chroma_search` 1 | -1.7% | 0.0% |
| implicit MTS on | +0.2% | +0.6% | | `vvc.intra_rounding` 171 | +0.8% | -0.3% |
| dual tree on | -5.3% | -0.3% | | `planner.intra_bias` 1200 | +3.3% | -1.1% |
| max TB 32 | +1.7% | +0.5% | | `vvc.chroma_qp_offset` 6 | +8.2% | -3.2% |
| MRL off / CCLM on | 0.0% / +0.5% | 0.0% / +1.5% | | `vvc.alf` 0 | +2.1% | +2.6% |

- Missing tools do not explain the gap against `vr` (MIP, LFNST, MTS are off in it; 1-2% each to
  VVenC when on). **ISP is the largest intra item**: worth 6% to VVenC (static 10%), 1.3-1.6% to us;
  VVenC uses it on 14-38% of intra CUs (all sizes), ours covers square CUs of 16x16 and 32x32 and
  searches key pictures only. VVenC's chroma direction differs from luma on 2-10% of CUs; ours is
  never searched by default.
- Intra CUs in P frames (replay, same blocks): 28-44% more residual bits, fewer mode bits (crowd QP
  42: residual +10.7% of the frame, mode bits -3.0%). Teacher-forced, VVenC's intra modes and our own
  full search (`vvc.coarse_inter_intra` 0) both remove 4.3 points on crowd QP 42 and under 1 point
  elsewhere: the coarse P-frame intra search is the mode-choice part; the rest is not modes.
- **Not run** (a wait-loop bug blocked them): the all-intra replay of VVenC's intra partition, modes
  and ISP (splits the gap into mode choice vs residual), and the closed-loop
  `vvc.coarse_inter_intra` 0 point. Commands below.

**Tools** (`~/nanocodec-data/work/vvc-fable/tools/`; run from that directory inside the memory
scope; nothing writes YUV, references go through FIFOs; VVenC needs `-o /dev/null`, its cfg sets
`ReconFile rec.yuv`):
- `gap.py CONFIGS FRAMES QPS CLIPS [W]` with `OURS=bins/diag9`: the vvc-gap probe plus kind
  `replay` (`NC_REPLAY=st/${RTAG:-vr}_CLIP_QP.cu`) and leading `NC_*=` tokens passed as environment;
  `INTRA=1` for all-intra. `bd2.py ANCHOR FRAMES [names]`: BD on YUV, Y and NEG.
- `mkstreams.sh CLIP QP FRAMES ours|vr|rp`, `mkintra.sh CLIP QP`: streams plus `.cu` dumps from the
  general decoder (`NC_VVC_STATS=1 NC_VVC_GENERAL=1`: `NC_CU` per-CU mode and residual bits,
  `NC_FRAME`, `NC_MV` partition and vectors, `NC_LV` levels, `NC_IM` intra modes).
- `custats.py`, `cujoin.py A.cu B.cu` (matched CUs of two streams), `stages.sh CLIP STREAMS`
  (distortion after prediction / reconstruction / deblocking / final), `perframe.py`, `pbd.py CLIP`.
- `tf.py CLIP QPS LABEL [NC_*=.. args]` teacher forcing; `tf2.py` with `TRAJ=1` and
  `NC_TF_FRAMES=N` (force only the first N frames); `lvcmp.sh CLIP QP` + `lvagg.py` per-TU levels.
- Do not wait on jobs with `pgrep -f 'tools/gap.py'` from a shell whose own command line contains
  that string: it matches itself and never returns.

**Next steps** (for the agent continuing; chroma and the 64-point transform have owners):
1. Intra replay, all-intra: `RTAG=vi INTRA=1 OURS=bins/diag9 python3 tools/gap.py l.txt 8
   32,37,42,47 CLIPS 4` with `l.txt` lines `ir-full | replay | NC_INTRA_MODES=1 --key-qp-offset 0`
   and `ir-part | replay | --key-qp-offset 0` (the `st/vi_*` dumps exist), then
   `bd2.py intra-vr 8 intra-ours ir-part ir-full`.
2. `vvc.coarse_inter_intra` 0 closed loop (fixed QP, then staged J_real with its CPU), expected to
   matter on crowd-class content only.
3. ISP: extend to the sizes VVenC uses (8x8 upward, non-square where legal) and screen
   `vvc.isp_inter` again once it does; chroma direction search (`vvc.chroma_search`) on keys.
4. Shared keep/drop check per CU with full signalling cost, judged closed loop under J_real; expect
   low single digits.
5. P chain: the remaining per-frame excess after chroma is side info (SAO + ALF 1-5% of P bits at
   fixed QP), merge signalling and the items above; each is worth about 3x closed loop. Re-run
   `tf.py` after the chroma and 64x64 work lands to see what is left.

## Gap vs VVenC (vvc-gap, 2026-11-10): where the bits go

**Superseded in part (Fable gap diagnosis above):** replaying VVenC's decisions in our encoder
shows the "engine RD" row is not partition or mode decision.

Analysis only, no code changes. **Built at d327b15a, before signalled ALF entered Default**
(vvc-depquant-alf below, TRAIN PSNR-YUV -4.2%), so the gaps are now about 3-4 points smaller. Worktree `~/nanocodec-data/worktrees/vvc-gap`, evidence
`~/nanocodec-data/work/vvc-gap/`. `tools/gap.py CONFIGS FRAMES QPS CLIPS`: streamed fixed-QP
points, PSNR plus VMAF NEG, no YUV written. Our points pass our own decoder's hash gate;
VVenC points are not gated. `tools/bd.py ANCHOR 90 [names]` gives the mini-BD. `results.jsonl`
holds every point. The config lists are `anchors.txt`, `ablate.txt`, `engine.txt`, `ours2.txt`
and `gop.txt`; VVenC's GOP files are in `cfg/`.

The setup: VVenC a455d51e (`vvencFFapp`), one thread, 8-bit, and low-delay **P** made from
`cfg/experimental/lowdelay_{faster,fast}.cfg`. The base is `cfg/p1.cfg`: GOP 1, one reference
and a flat QP, i.e. our structure without our cadence; BIM and GOPQPA are off for pure fixed
QP. The runs were 90 frames, QP 42/47/52 (every point ≤ 50% of the source rate; QP 37 was
over it on bodycam), on the TRAIN clips bodycam_bc1, crowd_mot17_09, pan_jaad_0223 and
static_cam22, plus lowlight_city_night for the anchors. BD is PSNR-YUV; NEG is given where
it was measured. One clip-QP point is about ±1% noise. CPU is encoder user+sys time on a
loaded host (load ~15/30), so the ratios are approximate.

**Anchors (vs our VVC Default, 5 clips)**

| Encoder | PSNR-YUV | NEG | CPU |
|---|---:|---:|---:|
| our VVC Fast | +9.2% | +7.7% | 0.74x |
| VVenC faster, flat P | **-19.0%** | -22.4% | 4.9x |
| VVenC fast, flat P | -27.9% | -30.8% | 8.4x |
| VVenC faster, its own LD structure as P (GOP 8 cascade, 4 refs, BIM, MCTF) | -43.7% | -46.8% | 4.1x |
| VVenC restricted to about our tool set (`vr`: QT only, SAO, SDH, RDOQ, AMVR, ISP, merge 2, no ALF/CCLM/TMVP/MCTF/dual tree) | -16.2% | -24.3% | 4.4x |

Our Default codes the fixed-QP cadence (period 4, base -3, leaf +1). It is worth -2.1% vs
flat (`ours-flat`). VVenC `vr` with the same cadence (`cfg/p4cad.cfg`) is -2.6% vs `vr`, and
**our Default is +24.3% vs it** (bodycam +38, crowd +26, pan +18, static +15). That is the
engine gap at equal tools and equal frame QPs. From `vr` it is not RDOQ (off: +0.1%),
search range 16 (+0.1%), Hadamard ME (+0.4%) or SAO (+0.8%).

**Ranked decomposition** (ablating one tool at a time; "from vf" means faster flat P plus or
minus that tool):

| # | Factor | Value at our point | Ours | CPU class |
|---|---|---:|---|---|
| 1 | Frame QP/λ structure (mostly the key QP: see qp-cascade below): VVenC GOP 8 LD cascade (leaves about +10 QP over the GOP-8 picture) vs our cadence, on `vr` | **-19.8%** (1 ref), -23.8% (4 refs incl. the base pictures) | cadence 4 (-3/+1) on; a deeper cadence probe (`rate.cadence_period` 8, base 6, leaf 3) gives only -4.5% | none (cheaper) |
| 2 | Engine RD at equal tools and frame QPs (partition and mode decision) | **-24%** (bodycam -38%) | — | VVenC `vr` 4.4x ours; this is what exhaustive RD buys |
| 3 | Block importance (BIM from MCTF motion error, causal here) | -8.3% from vf; MCTF+BIM -10.7% on `vr`; only about -3% on top of the GOP-8 cascade (overlaps #1) | no | medium (motion on past pictures) |
| 4 | MTT (P), depth 1 / 2 | -4.1% / -6.3% from vf (1.9x / 2.3x VVenC CPU) | `vvc.mtt` exists: depth 1 is **+6.1%** for us (a symptom of #2) | high |
| 5 | Deblocking | -4.4% | yes | — |
| 6 | TMVP | -4.3% (bodycam -8.1%) | no | low |
| 7 | ALF + CC-ALF (CC-ALF alone 0.0%) | -3.5% | fixed sets +0.2% here; signalled luma ALF since adopted (above) | medium-high |
| 8 | AMVR | -3.0% from vf, -4.8% on `vr` | yes | low |
| 9 | Merge list 4 vs 2 | -2.6% | 2 (the merge-6 branch gave -0.3%) | low |
| 10 | Dual tree (key pictures) | -2.6% (pan / static -4.5%) | no | low (keys) |
| 11 | ISP | -2.5% from vf; -3.5% on `vr`, all pictures | key pictures | low |
| 12 | MIP / MTS / LFNST | -1.9% / -1.7% / -1.1% | no | low-medium (mostly intra) |
| 13 | MCTF prefilter alone; SbTMVP; MRL; CCLM; min QT 4 | -1.2%; -0.9%; -0.6%; -0.5%; -0.4% | no | — |
| — | Within noise (±1%): 4 refs with flat QP, DepQuant, RDOQ level, SDH, FastSearch, SAO on, EDO, JCCR, SBT, CIIP, affine (+0.7%), MMVD (+1.7%) | ~0 | | |
| — | PerceptQPA | +23% PSNR (perceptual tool; NEG not measured) | | |

VVenC fast vs faster: -10.7% for 1.7x CPU.

**Top 3 levers**

1. **Frame-level QP/λ structure.** It is the largest factor and costs no CPU. On VVenC's
   own engine, a GOP 8 cascade over plain IPP with one reference is -20% vs our cadence.
   Referencing the base pictures as well adds about -4%: a second reference or an LTR to
   the last base picture. Start by tuning the existing `rate.cadence_*` parameters jointly
   (period 8, a coarse leaf, λ following the frame QP) at fixed QP and under CBR J_real.
   The worst-1% and flicker guards decide how much of this survives; the fixed-QP PSNR
   gain is an upper bound. It is shared-engine policy, so keep it as a VVC backend default
   if the aim is VVC vs HEVC.
2. **Partition and mode-decision RD.** With VVenC's tools and frame QPs we are +24% behind,
   and MTT makes us worse (+6%) where it helps VVenC (-4..-6%). Until this is fixed, MTT,
   affine and the other partition-dependent tools cannot pay. Next step: compare CU-size
   and skip/merge statistics per CTU with a VVenC tracing run on bodycam_bc1 (our worst
   clip), and check the planner's split and λ against full RD on a few CTUs.
3. **TMVP plus a 4-entry merge list.** About -4.3% and -2.6% (bodycam -8%) at low CPU. TMVP
   is also the cheapest step towards using the co-located motion that bodycam and pan
   need.

Not worth it at this operating point: DepQuant, SBT, MMVD, JCCR, CIIP, affine (consistent
with its closure above), more references with a flat QP, CC-ALF alone.

## qp-cascade (2026-11-10): the "cascade" gap is mostly the key QP

Worktree `~/nanocodec-data/worktrees/qp-cascade`, evidence `~/nanocodec-data/work/qp-cascade/`
(`tools/gap.py` = the vvc-gap probe with `OURS=`/`CODEC=` env, `results.jsonl`, `logs/`, `s*.txt`
config lists). Analysis only: no code changes. Fixed QP, 90 f, QP 42/47/52 (HEVC 37/42/47),
PSNR-YUV mini-BD, bodycam_bc1 / crowd_mot17_09 / static_cam22 (+ pan_jaad_0223 for ours).

**What VVenC's LD-P GOP 8 actually codes** (`EncSlice::getCascadeQP`, `xCalculateLambda`; the
per-frame log at `--Verbosity 4`, pan_jaad_0223, `-q 42`): I at q-1 = 41 (`IntraQPOffset -1`),
base POC 8k at q+1 = 43, even POCs q+4+3 = 49, odd q+5+3 = 50 (the `QPOffsetModel` term
`clip(0, 3, floor(0.259·QP - 6.5 + 0.5))` is +3 everywhere at our QPs, +2 near q 27). λ just
follows the picture QP (`LambdaFromQpEnable 1`: 0.57·2^((QP-12)/3), no per-layer factor), no
per-layer chroma offsets, `p8r1` references only the previous picture (`p8` adds the last
three base pictures). Base pictures take ~10x the bits of leaves (9.2 vs 0.6-1.4 kbit).
Our roles already express it: `rate.cadence_period` 8, `base_boost` 6, `leaf_penalty` 1
(base -6, middle 0, leaf +1).

**Why VVenC gains ~20% and we do not** (vs each encoder's flat P):

| | VVenC `vr` | ours VVC | ours HEVC |
|---|---:|---:|---:|
| GOP 8 cascade, key as configured | -22.2% (key 8 finer than the P pictures) | -3.9% (`vv8`, key = q) | -4.1% (key 15 finer) |
| flat P, key 8 QP finer | **-21.4%** (`vr-k8`) | **-19.7%** (`flatk8`) | (Default already 15 finer; key = q: +26%) |
| GOP 8 cascade, key at the middle level | -8.6% (`vr-gop8r1-k7`) | | |
| cadence 4 (-3/+1) | -2.6% | -3.4% (static scaling 0) | |

So almost all of the gap row #1 is the **key-to-P QP relation at fixed QP**: VVenC's cascade
moves every P picture 2-9 QP above `-q` while the I picture stays at q-1, and in 90 frames that
key is what static and slowly moving content inherits. Our VVC fixed-QP key is at q
(`key_qp_offset` 0), HEVC's at q-15 (`key_frame_qp_offset`). The cascade proper is worth
about -4% to us and about -9% to VVenC at fixed QP. Under real-use CBR rate control sizes the
key itself, so none of the key part reaches J_real.

**CBR (staged J_real proxy-4, VVC, k 0.1, dCPU 0)**: the full-strength deep cascade trips the
guards. `period 8, base 6, leaf 1, static_scaling 0`: J_real -7.2% but worst-1% Y +9.5, NEG
+13.8, flicker +0.28 dB (WORSE); leaf 3: flicker +0.15 (WORSE); base 8 with static scaling:
flicker +0.12 (AMBIGUOUS, stopped). With static scaling (the default 1), `period 8, base 6,
leaf 1` was BETTER at proxy-4: J_real -5.1% (static -12.2%, crowd -1.0%, pan -0.9%),
flicker +0.04 dB (limit 0.05), pan_jaad_0117 worst-1% NEG +10.5%. Almost all of it is the
static clip. It is not adopted: it needs proxy-6/TRAIN, VAL and the long GOP, and the flicker
margin is thin.

Not built: a second reference to the last base picture (VVenC `p8` vs `p8r1`, -3.6% on its
engine). The engine is single-reference per frame (`structure.rs`), so that needs multi-reference
inter in every backend. Per-layer λ (`decision.base_lambda_scale`, `nonbase.decision.lambda_scale`)
and the cadence offsets are already registered params, so nothing in VVenC's structure is missing
from the engine except that reference.

**Landed: VVC fixed-QP key offset** (`nc_encoder::fixed_qp_key_offset`, shared with HEVC,
whose streams are unchanged; `vvc.key_qp_offset_delta` like `hevc.key_qp_offset_delta`). Keys
at fixed QP are coded 9 QP finer at a 60-frame intra period, +3 per factor of 5 (12 at 300),
within 6..12; before, VVC keys were at the P QP. Probe (fixed QP 42/47/52, 150 f, PSNR-YUV BD
vs 0, bodycam_bc1 / crowd_mot17_09 / static_cam22; `kq*.txt`): period 60: 9 -20.9%, 12 -19.5%,
15 -15.3%; period 300: 9 -19.8%, 12 -20.4%, 15 -19.5%. VVC's optimum is 3 QP below HEVC's.
Rate control is unaffected (CBR keys are sized by the controller), so J_real does not change.

**Static-scaled period 8 / base 6 / leaf 1 cascade** (`rate.cadence_period=8
rate.cadence_base_boost=6 rate.cadence_leaf_penalty=1`, static scaling kept at 1; staged J_real,
k 0.1, dCPU 0, `logs/{vvc,hevc}-c8-*.log`):

| | VVC | HEVC |
|---|---|---|
| proxy-6 (6 clips, 150 f) | BETTER, J_real -3.3% (static -6.4%, pan -4.0%, crowd -3.0%, bodycam +0.1%); flicker +0.05 dB (at the limit), w1% NEG -1.2% (pan +0.7%) | BETTER, J_real -3.4% (static -6.4%, pan -4.4%, crowd -3.1%, bodycam +0.5%); flicker +0.05 dB, w1% NEG -0.2% |
| VAL (val-proxy-5) | BETTER, J_real -4.8% (crowd -7.9%, static -6.8%, bodycam -5.0%, lowlight -3.0%, pan -0.2%); flicker +0.04 dB; pulse -0.10 dB | BETTER, J_real -4.1% (static -7.2%, crowd -7.1%, lowlight -3.4%, bodycam -2.7%, pan +0.5%); flicker +0.04 dB; pulse pass not run (stopped: the long GOP already blocks adoption) |
| long GOP, 900 f one key, CBR 300, 1 s buffer: chirla static Y (thirds) | 37.94 (37.12/38.69/38.02) -> 37.81 (37.09/38.54/37.81) at +0.9% rate, flicker 0.249 -> 0.312 | 37.66 (36.81/38.36/37.82) -> 37.47 (36.75/38.08/37.58) at +0.5% rate, flicker 0.246 -> 0.283 |
| long GOP: pan_bdd Y | 31.09 -> 31.11, flicker 0.377 -> 0.385 | 30.37 -> 30.42, flicker 0.361 -> 0.373 |

The pan clip's worst-1% NEG (+10.5% at proxy-4) did not hold up (pan +0.7% at proxy-6, -4.6% on VAL),
so a stillness gate is not needed for pan. **The long static scene is the problem:** in both codecs
the cascade loses 0.13-0.19 dB luma on chirla at equal rate. It is spread over the clip, not a
drift (VVC Y per 100 frames, default vs cascade: 35.45/35.54, 37.53/37.36, 38.37/38.36, 38.37/38.18,
38.83/38.77, 38.88/38.68, 38.51/38.19, 37.74/37.70, 37.80/37.54). Gentler period-8 forms lose too (VVC base 4 leaf 1: 37.70; base 6 leaf
0: 37.83), so it is the period: the default period 4 / -3 / +1 is best for a static scene that has
no periodic key. The 150-frame screens see a key and its first few hundred frames only. **Not adopted**:
it fails the long-GOP check. **Parked** after a one-hour diagnosis (`tools/roles.py`, rate logs and
per-frame Y in `scratch/`):
- Where the bits go (VVC chirla, 900 f, one key, CBR 300; QP / kbit per frame / Y by cadence
  position): default period 4: base 32.3 / 28.8 / 38.09, others 34.6-35.7 / 2.0-4.8 / 37.9. Period 8:
  base 32.9 / **57.6** / 38.30, others 37.1-38.8 / 1.3-5.2 / 37.6-38.0. The base picture lands at the
  same absolute QP as before, but now re-refines 8 frames of decay and takes ~70% of every 8-frame
  budget, so the level of the other seven rises ~3 QP. Level smoothing and `key_level_offset` are not
  involved (the key is identical; the level moves where the role models put it).
- It is the period, not the boost: period 4 base 6 37.91, base 4 37.98 (vs 37.94); period 8 base 4
  37.70, base 6 leaf 0 37.83. But period 4 base 6 loses the screens (proxy-4 WORSE: static_cam22
  +5.5%, flicker +0.16 dB), so period 8 is what wins on the 150-frame clips.
- The win is a post-key effect: with 5 s keys on the same 900 frames the period-8 cascade wins
  (Y 35.39 -> 35.67 at -0.6% rate, worst-1% Y 28.43 -> 31.24); with one key it loses from about
  frame 100 on (per-100-frame Y above).

**Start-up cadence + motion gate (landed off: 5fa3ef8a..817f6596).** Engine params
(`qp_cadence.rs`): `rate.cadence_startup_period` / `_base_boost` / `_frames` (a deeper cadence for
the first frames after a key, switching to `rate.cadence_period` at a start-up base frame) and
`rate.cadence_motion_gate` with `_max_camera_motion` 2 / `_max_compensable` 0.68 (a frame with
little camera motion and a low compensable share gets the full cadence whatever its still-block
share: layers-conf found clean talking heads coded almost flat because their still share is low;
full below 75% of both limits, 0 at either). The J_real flicker guard now compares 8-frame window
means (`jreal.window_flicker`, coordinator 2026-11-10); the frame-to-frame form is reported as
`dFlk1`. Screens may name adv12 clips (`realuse.EXTRA_SCREEN_CLIPSETS`).

Candidate `c3` = start-up period 8 / base 6 for 100 frames + motion gate (one binary both arms,
k 0.1, dCPU 0; `logs/*-c3-*.log`, `long3-*.log`):

| | VVC | HEVC |
|---|---|---|
| proxy-6 (150 f) | BETTER, J_real -4.2% (static -7.2%, crowd -6.1%, pan -3.5%, bodycam +0.1%); window flicker +0.00 dB, dFlk1 +0.10; w1% NEG +1.0% (crowd +7.8%) | BETTER, J_real -4.5% (static -8.1%, crowd -6.4%, pan -3.4%, bodycam +0.6%); flicker +0.01, dFlk1 +0.10; w1% NEG +1.3% |
| conference (johnny, fourpeople, meridiantalk; 130 f) | J_real **-19.3%** (-20.8 / -17.6 / -17.8%), w1% Y -6.8%, NEG -6.7%, but window flicker **+0.09 dB** (fourpeople +0.17, johnny +0.09, meridian +0.01): WORSE on the guard | J_real **-20.5%** (-21.9 / -20.0 / -17.5%), w1% Y -5.6%, NEG -6.4%; window flicker **+0.12 dB** (fourpeople +0.25, johnny +0.10, meridian +0.01): WORSE on the guard |
| long GOP chirla (Y, one key, CBR 300) | 37.94 -> 38.08, frame flicker 0.249 -> 0.250 | 37.66 -> 37.63 (-0.4% rate), 0.246 -> 0.236 |
| long GOP pan_bdd | 31.09 -> 31.11 | 30.37 -> 30.40 |

The start-up form without the motion gate (`su`): VVC proxy-6 -2.7%, VAL -4.1% (pulse -0.10 dB),
HEVC proxy-6 -2.7%, all BETTER under the old flicker guard; chirla 37.98 / 37.64.

**What the conference flicker is** (VVC adv_fourpeople_270p, 150 kbps, `scratch/fp*.csv`): Y 31.09
-> 32.09 dB at -1.8% rate, window flicker 0.18 -> 0.40. Two parts: (1) the stream's first base frame
(QP 30 after a QP 37 key: its role model is unmeasured) took 50 kbit, as much as the key, and the
next 16 frames ran at QP 43-49 to repay it; halving the offset of unmeasured roles removes that
transient but costs 0.4 dB and leaves window flicker at 0.31; (2) the window means follow the
content as the default's do, amplified: gain and window flicker scale together (start-up base 4:
+0.58 dB / +0.10; base 5: +0.79 / +0.16; base 6: +1.0 / +0.22). Keeping base frames no finer than the key removes both the flicker and the whole gain. So at 0.05 dB the window guard
still rejects the conference gain; that is a guard-threshold decision (coordinator), not a bug.
**Flicker calibration and the calibrated guard (coordinator, 2026-11-10).** Window flicker
(`tools/dev/flicker_calibrate.py`, ladder means, `logs/flickcal-*.log`):

| set | SVT-AV1 M12 rtc | x265 superfast | x264 veryfast | our VVC / HEVC Default | candidate VVC / HEVC |
|---|---:|---:|---:|---:|---:|
| conference (3 clips, 130 f) | 0.417 | 0.310 | 0.366 | 0.129 / 0.126 | 0.222 / 0.245 |
| TRAIN proxy-6 (150 f) | 0.361 | 0.209 | 0.225 | 0.356 / 0.361 | 0.362 / 0.367 |

On conference our Default pumps far less than every real-time anchor and the candidate stays
0.17-0.19 dB below SVT; on TRAIN both sit at SVT's level. The guard now judges the flicker delta
minus each clip's headroom below SVT-AV1 rtc (`nceval.flicker_reference`, `jreal.flicker_over_headroom`;
PROCEDURES "How to judge a change"); uncalibrated clips (VAL) get no headroom, i.e. the plain
+0.05 dB. Re-judged from the cached points: conference VVC BETTER -19.3% (guarded flicker -0.19
dB, pulse -1.52 dB), HEVC BETTER -20.5% (-0.17 dB, pulse +0.04 dB).

**VAL** (staged, full gate): VVC BETTER **-11.3%** (static_otw_homes390 -34.4%, crowd -15.7%,
bodycam -3.5%, lowlight -3.7%, pan -0.1%; worst-1% Y -1.3%, NEG -3.6%; window flicker +0.02 dB;
pulse +0.08 dB). HEVC J_real -9.7% (static -29.8%, crowd -14.6%, pan +0.5%; flicker +0.04 dB) but
periodic-key pulse **+0.27 dB** (guard 0.25): AMBIGUOUS; adopted as HEVC Default anyway
(coordinator: 0.02 dB over the guard is negligible), HEVC Fast pins both off.

**Landed: VVC Default** takes the start-up cadence and the motion gate; VVC Fast pins both off.
(The VVC crate moved under this work: c3 was built at 817f6596, Default streams of the landed
tree differ from c3's in unrelated VVC changes; the params' A/B is what was screened.)

**Current head and Fast** (bins/h1, 6d25e3af): VVC Default with vs without the cadence (TMVP,
merge 6, staged forward now in Default): proxy-4 ambiguous, proxy-6 BETTER -4.2%, pulse -0.21 dB.
VVC Fast (k 0.6, proxy-6) BETTER -3.4%, pulse -0.13 dB: **adopted, the Fast pin removed**. HEVC
Fast J_real -3.2% but worst-1% Y +2.85% (crowd +5.2%, bodycam +2.9%): WORSE at start-up boost 6;
boost 5 BETTER -1.5% (worst-1% Y +0.0%, pulse -0.18 dB), boost 4 BETTER -0.7%: **HEVC Fast adopts
boost 5**, the pin removed.

**State at the 2026-11-10 session stop (all codecs).** Start-up cadence + motion gate are Default
in VVC (boost 6), HEVC (6), AV1 (4), H.264 (4) and VP9 (4); in Fast for VVC, HEVC (boost 5), AV1,
H.264 (H.264 Fast, H.264 Faster) and VP9. h264-balanced pinned it off until screened (now adopted, below).
**AV2 not done (finished below)**: boost 4 staged TRAIN proxy-4 AMBIGUOUS (J -1.7%), proxy-6 AMBIGUOUS (J -1.7%,
no guard); stopped during the full-TRAIN stage (`logs/av2-su-b4.log`). AV2 boost 6 was never
screened (chain stopped before it). Next for AV2: rerun `tools/screen.sh av2 su-b4` (staged; the
proxy points are cached), then `tools/valong.sh av2 4` (VAL + long GOP) and
`BOOST=4 tools/fastscreen.sh av2` (AV2 Fast, k 0.6); adopt in `nc-av2` DEFAULT_PARAMS if all pass.
Note AV2 already scales cadence offsets by 0.7 (`RateModel::cadence_scale`) and AV2 Fast uses
nonbase overlays. Tools: `~/nanocodec-data/work/qp-cascade/tools/` (screen.sh, valong.sh,
fastscreen.sh with BIN=bins/h2: the eval tree now passes options h1 lacks).

**Finished 2026-11-10 (binary from 7c2c1627; logs `av2-su3-b{4,5}`, `av2-su-b5-val`, `av2-fast-su5`,
`long-av2`, `h264-balanced-su4`; `tools/presetscreen.sh` screens a preset with vs without the cadence).**
- **AV2 adopts start-up boost 5 in Default (Fast inherits it).** TRAIN (18 clips): boost 4 BETTER -1.5%
  (worst-1% Y -0.7%, pulse -0.17 dB), boost 5 BETTER **-2.5%** (lowlight -5.4%, static -4.0%, crowd
  -3.6%, bodycam +0.3%; worst-1% Y -1.2%, pulse -0.22 dB; buffer overrun frames 49 vs 21, no
  non-compliant point). Boost 5 VAL (val-proxy-5, full gate) BETTER -5.3% (static -18.2%, crowd
  -6.3%; pulse -0.11 dB); long GOP chirla 37.20 -> 37.27, pan_bdd 31.25 -> 31.26; AV2 Fast (k 0.6,
  proxy-6) BETTER -2.2%, pulse -0.16 dB.
- **h264-balanced takes the Default's boost 4** (pin removed): TRAIN BETTER -1.7% (lowlight -5.4%,
  static -2.6%, pan +0.4%; worst-1% Y -0.4%, pulse -0.08 dB). VAL and long GOP not rerun: the same
  setting passed both on H.264 Default. H.264 Faster was handled by its owner (h264-faster3).
- **VVC temporal layers (7c2c1627) with the cadence:** no double counting. Layered frames take only
  the `layers.*` ladder, flat frames only the cadence (rate control, fixed QP and `is_high_quality`
  are exclusive branches). With `layers.adaptive=0` the CBR streams (static_cam22, FourPeople, L3) are
  byte-identical with the cadence on or off; adaptive streams differ only in their flat frames (the
  first two after the key) and the rate-control state that follows. `temporal_layers_conformance.sh
  vvc` passes (12 cases, 30 operating points, Default with the cadence on).

**VP9 at start-up boost 4 (adopted in Default and Fast).** Boost 6 proxy-4 worst-1% Y +3.0%.
Boost 4: TRAIN BETTER -2.6% (static -6.4%, lowlight -5.2%; worst-1% Y -1.2%; pulse -0.02 dB); VAL
BETTER -6.5% (static -22.0%, crowd -7.8%; pulse +0.19 dB); long GOP chirla 37.14 -> 37.18, pan_bdd
30.67 -> 30.70; VP9 Fast (k 0.6, proxy-6) BETTER -1.3%.

**H.264 at start-up boost 4 (adopted in Default and Fast).** Boost 6: TRAIN WORSE (worst-1% Y
+2.4%, lowlight +15.8%). Boost 4: TRAIN BETTER -1.8% (lowlight -5.4%, static -2.6%; pulse -0.06
dB); VAL BETTER -5.0% (static -22.5%, crowd -4.5%, bodycam +2.2%; pulse +0.05 dB); long GOP chirla
38.14 -> 38.18, pan_bdd 27.04 -> 27.06; H.264 Fast (k 0.6, proxy-6) BETTER -0.4%. H.264 Faster
(k 0.6, dCPU 0; h264-faster3 agent): TRAIN proxy-4 BETTER -2.8% (pulse -0.10 dB), VAL BETTER -4.4%
(static -20.2%, bodycam +2.6%; pulse +0.07 dB), long GOP chirla / pan_bdd no loss (thirds within
+0.00..+0.07 dB), x86 instructions -1.7..+0.2%: adopted (pin removed). h264-balanced pins it off
until its owner screens it.

**AV1 at start-up boost 4 (adopted in Default; Fast inherits it).** TRAIN (18 clips, staged
to the full set) BETTER -2.6% (static -5.8%, lowlight -6.1%, crowd -3.1%; worst-1% Y -0.4%, pulse
-0.12 dB); VAL BETTER -6.5% (static_otw_homes390 -25%, crowd -6.9%, bodycam +1.2%; pulse -0.08
dB); long GOP chirla 37.46 -> 37.58, pan_bdd 30.96 -> 30.98; AV1 Fast (k 0.6, proxy-6) BETTER
-1.3%, pulse -0.01 dB.

**AV1 quick check** (proxy-4, 60 f): J_real -1.7% but worst-1% Y +3.8% / NEG +5.9% (crowd
+8..+15%): WORSE, AV1 keeps its defaults. Its crowd clips lose worst frames where VVC/HEVC gained.
Next for AV1/HEVC: HEVC's periodic-key pulse (+0.27 dB) and AV1's crowd worst frames; a gentler
start-up boost (4-5) is the first thing to try for both.

**First-base burst, not fixed.** A base-role prior scaled from the key (half a key's bits at the
same step) only moved the dip before the first base frame (FourPeople frames 2-7 at QP 46-47,
window flicker 0.45 vs 0.40, worst-1% Y 29.5 vs 30.6) and changed Default streams; dropped.
The layers-conf agent's adaptive temporal layers target the same content: its L3 and this cadence
are alternatives, not additive (its casc8s0 arm is this cadence without the start-up switch).

For H.264 Faster's L1T2: under CBR the frame-to-frame quality swing of a QP cascade is what the
flicker guard punishes (+0.05 dB at this strength, +0.12..+0.28 dB without static scaling). The
static scaling is what kept it inside the limit here.

## vvc-cpu7 (2026-11-10, worktree `vvc-cpu7`): low-frequency forwards fail Fast too; quantisation path

Worktree `~/nanocodec-data/worktrees/vvc-cpu7`, target `targets/vvc-cpu7`; binaries, logs and tools
in `~/nanocodec-data/work/vvc/cpu7/` (the vvc-cpu6 tools, plus `tools/fastbase.sh`: VVC Fast's
preset as `BASE` for `tools/screen.sh`). Jetson: `~/nanocodec-data/work/vvc-cpu7/` (`jperf-*.txt`).

**Jetson VVC/HEVC Default at the start** (d06055f7, CBR 600, 150 f, crowd / bodycam / static
cycles): 1.77x / 1.77x / 1.54x, **about 1.69x**. VVC Fast / HEVC Fast 1.55x / 1.39x / 1.48x.

**Landed, exact:** the trellis reports the coefficient groups of the levels it writes,
so `quantize_into` no longer rescans the block with `CodedGroups::of` after it. Streams identical
(x86 and Jetson, Default and Fast). x86 -0.28% (crowd, 13 f); Jetson instructions -0.30 / -0.32 /
-0.09%, cycles -0.3 / -1.0 / -0.6%. VVC/HEVC after it **1.76x / 1.75x / 1.53x (about 1.68x)**.

**VVC Fast: `vvc.forward_low16` + `vvc.forward_low32` rejected.**
- Both (x86 tune cost 115.1 -> 107.3 M/frame, -6.7%; Jetson cycles -3.0 / -4.1 / +0.1%;
  `logs/screen-fastlow.log`, k 0.6): proxy-4 AMBIGUOUS (worst-1% Y +2.1 guard), proxy-6
  AMBIGUOUS, J_real -4.7% but quality full -0.5% with PSNR +5.0% and the worst-1% Y guard +3.5
  (pan_jaad_0223 +15%, crowd_pp22_027 +9.7%). Stopped before TRAIN; low16 is the guard's cause.
- `vvc.forward_low32` alone (x86 -2.75%, Jetson cycles -2.0 / -3.7 / -3.5%; weighted dCPU -2.9%):
  proxy-6 BETTER, J_real -1.5% (quality +0.1% / -0.1%), no guard, periodic pulse +0.07 dB
  (`logs/screen-fastlow32.log`); **VAL val-proxy-5 WORSE** (`logs/screen-fastlow32-val.log`):
  J_real -0.2% but bodycam class guard: bodycam_airport +7.0% / +6.7% (PSNR +9.3%, NEG +13.7%),
  as at Default. Both levers have now failed at both presets; they are candidates for removal
  (with the nc-dsp `hevc_forward_low` kernels) unless a gate that keeps the 32x32 high
  frequencies where they matter is found.
- **Removed** 2026-11-10 (commit "remove `vvc.forward_low16` / `vvc.forward_low32`": params,
  `HevcForwardMode::low_half`, the `hevc_forward_low` kernels, tests); restore from c82ee057,
  cf203782 and fb7354c5. Streams identical (every codec, Default and Fast).

**VVC Default final quantisation: no further exact saving of size.** x86 callgrind (crowd P
frame, 157 M): `quantize_rect` from `encode_block` 23.6 M inclusive = forward 9.9 M (32-point
6.1, 16-point 3.5), its own body 4.8 M (candidates, sign hiding, the shared trellis search),
trellis rate model 4.4 M, `CodedGroups::of` 1.7 M (now about half), `hevc_quantize_from` 1.1 M.
- The forwards are needed: of about 2,580 forward calls per frame 755 stop after the first pass
  (proven zero) and only about 30 of the rest quantise to all zero. Extending the zero-column
  groups with the centered bound (per column, as the whole-block test does) saves 0.07%: dropped.
- Trellis skips are not near-exact (60 f, 3 clips, CBR 600): the trellis changes 37-47% of the
  single-level luma blocks (zeroing 27-38%) and 41-50% of two-level ones; blocks of at most two
  levels are 28-48% of its work.
- Trial reuse: only the planner's `inter_cost::residual_cost` (about 230 calls per frame) and the
  P-intra RD (`intra::luma_cost`, about 230) quantise before `encode_block`, against about
  5,500 coded units; caching their coefficients would save well under 0.5%.
- SIMD: the quantise / dequantise / square forwards have AVX2 and NEON kernels; the scalar
  rectangular forward (`vvc_forward::forward`) is not hot (no multi-type tree in Default).
- `recon::add_sized` zeroes two N-sample arrays per call (0.47% x86 as memset, crowd); not taken.

**P-picture intra:** `vvc.coarse_rd_candidates` 1 (HEVC Default's single RD direction): x86 tune
cost -0.27%, Jetson cycles -0.5 / -0.75 / -0.13%: too small to pay for a quality screen at
k 0.1. The p-intra agent's engine change (`decision.intra_directional`, sends more blocks to the
codec's intra search) will raise this stage's share; the VVC side has no large exact saving left
(proxy 1.7 M, RD 3.4 M per crowd P frame on x86).

## vvc-cpu6 (2026-11-10, worktree `vvc-cpu6`): exact glue, low-frequency forwards

Worktree `~/nanocodec-data/worktrees/vvc-cpu6`, target `targets/vvc-cpu6`; binaries, logs, tools
in `~/nanocodec-data/work/vvc/cpu6/` (`tools/prof.sh` per-frame callgrind, `tools/toplines.py`
hottest source lines, `tools/ident.sh A B [F] [CODEC]` identity at Default and Fast,
`tools/screen.sh`, `tools/costbatch.py`). Jetson: `~/nanocodec-data/work/vvc-cpu6/` (`jbuild.sh
NAME`, `mkw.sh`, `cyc.sh`, `ident.sh`; `pmp_pc.sh` gdb samples that keep inlined frames when run
on a `--profile profiling` build: `bins/h0-prof`, samples `pmppc-h0-vvc.txt`).

**Jetson profile at the session start** (6dd4ceec + Astra's deblocking, gdb samples with
inlined frames, CBR 600, 150 f, three clips; VVC/HEVC 1.77x / 1.76x / 1.53x cycles, about
1.69x): `encode_block` is 35% of a VVC encode: its quantisation 17% (trellis 4.8%, 32-point
forward 5.8% = rows 2.7 + columns 3.0, `hevc_quantize_from` 1.9%, `CodedGroups` / sign hiding
1.4%), P-picture intra directions 5.7%, `recon::store` 4% (of which per-row `memcpy` 1.3%),
the pairwise merge search 2.9% (its eighth-sample predictions 1.3%), `MotionGrid::record`
1%. Elsewhere: the engine's prediction variance 8.7% (VVC +4 units over HEVC), ALF exact
decision filtering 3.4%, ALF statistics 3.2%.

**Landed, exact** (678d1fa1; streams identical x86 and Jetson, Default and Fast): fixed-width
prediction copies in `recon::store`, row fills of non-affine motion-grid cells, motion choice
without buffer clones/allocations. x86 tune cost -0.76%; Jetson instructions -1.3 / -1.0 /
-1.3%, cycles -0.6 / -0.1 / +0.1% (identical HEVC code moved +0.6..0.8%: layout noise).
VVC/HEVC after it about 1.68x.

**`HevcForwardMode::low_half`** (nc-dsp; separate kernel table entries `hevc_forward_low`, so
the usual forwards keep their code): the 16/32-point HEVC forward keeps the N/2 lowest
frequencies per dimension (columns pass only on the low columns, `Line::apply_low` computes
only the low outputs; proven-zero test over the kept columns only). Tests against every mode
and across ISAs; checkasm checks `hevc_forward_staged_unless_zero` in random modes (AVX2,
NEON). Off path: x86 HEVC -0.05%, Jetson instructions +0.13% HEVC / +0.2% VVC (the
dispatch's mode test, about 10 instructions per call), cycles within noise.
- `vvc.forward_low32` (32-point; the quantiser then quantises only the upper rows): x86 tune
  cost -3.7% per frame, Jetson cycles -2.6 / -2.4 / -1.9%. Staged TRAIN, k 0.1, dCPU -2.7%
  (`logs/screen-low32.log`): proxy-4 -0.8% AMBIGUOUS, proxy-6 -0.0% AMBIGUOUS, TRAIN **BETTER,
  J_real -0.1%** (full +0.2%, low +0.1%; largest lowlight_city_night +0.7%, bodycam_bc1
  +0.6%), no guard. **VAL WORSE** (`logs/screen-low32-val.log`, val-proxy-5 J_real +1.7%):
  bodycam_airport +7.6% (PSNR +11%, NEG +12%, first key -0.35 dB), static_otw_homes390
  +2.3%. Restricted to inter blocks (f920f1e4, `recon::Forward::full` for intra): x86 still
  -4.4%, but VAL val-proxy-5 still WORSE (+1.7%; bodycam_airport +9.0%,
  `logs/screen-low32i-val.log`): its P pictures need the 32x32 high frequencies. Not in
  Default. Long GOP (`logs/longgop-low32.log`, antare 250 f): no drift.
- `vvc.forward_low16` (16-point, 8 kept): x86 -5.3% alone, -11.6% with low32. Both
  together, staged TRAIN k 0.1 (`logs/screen-low1632.log`): proxy-4 -1.4% AMBIGUOUS (worst-
  frame Y guard +2.2), proxy-6 **WORSE** (static class +3.7%, worst-1% Y +4.6 guards): 16x16
  blocks keep levels above 8 on static content. Inter-only (x86 -11.2%): proxy-4 -1.8%
  AMBIGUOUS, no guard (stopped there after the low32 VAL result). Both off; candidates for
  VVC Fast at k 0.6 (screen TRAIN and VAL; watch bodycam_airport and static).

**Tried and dropped**: ALF exact decision only on the CTBs the estimate put on the bank
(patch `alf-exact2.diff` in this session's scratch): x86 -0.56%, most CTBs are on the bank.

**Next**: the trellis on the coded block (4.8%), the pairwise merge ranking (2.9%: predict
only where the vector's SATD leaves room, or rank by bits first), P intra directions (5.7%),
ALF statistics; `vvc.forward_low16` for Fast.

## vvc-cpu5 (2026-11-10, worktree `vvc-cpu5`): the vvc-cpu4 levers as one bundle

Worktree `~/nanocodec-data/worktrees/vvc-cpu5`, target `targets/vvc-cpu5`; binaries, logs and
tools in `~/nanocodec-data/work/vvc/cpu5/` (`tools/screen.sh NAME DCPU CLIPS K PARAM...`,
`EXTRA`/`WORKERS`/`BASE` env; `tools/costbatch.py`), long GOP with
`work/vvc/cpu4/tools/longgop.sh` (pinned FFmpeg 8). Jetson: `~/nanocodec-data/work/vvc-cpu5/`
(`mkw.sh`, `cyc.sh` as in vvc-cpu4; `jperf-*.txt`).

**Method:** the nine vvc-cpu4 levers screened together, then bisected (halves, then quarters on
the failing clips at 150 f), instead of one staged screen per lever.
- All nine (`logs/screen-bundle.log`; Jetson -15.5 / -14.7 / -12.1% cycles): proxy-4 WORSE,
  quality +2.6% / +3.3%, static_cam22 +5.4% / +7.2% (guard), worst-1% NEG +3.1 (guard).
- Halves at proxy-4 (SAO+ALF levers / the rest): both +1.4% / +1.9%, each static_cam22 +3%.
- Quarters (static_cam22 + crowd_pp22_027, 150 f, not staged): SAO pair J_real -0.7% (quality
  -0.2 / -0.4); **ALF pair (`alf_skip_unchanged` 2, `alf_stats_row_step` 8) +0.6%** (quality
  +1.1 / +1.0, both clips): the culprit, dropped; P-intra + key levers -0.2% (+0.3 / +0.1);
  zero bound 2 + seed gate -0.9% (-0.4 / -0.6).
- **static_cam22 at 60 f (proxy-4) swings by about +-3% under any perturbation** (old-Default
  sao4 alone -3.0%, every bundle here +3..+5%; the same clip at 150 f +0.8%): proxy-4's static
  guard trips on it. The seven-lever bundle was therefore judged on the proxy-6 clips at 150 f.

**Adopted in Default** (seven levers, `DEFAULT_PARAMS`): `vvc.sao_search_interval` 4,
`vvc.sao_skip_unchanged` 1, `vvc.coarse_rd_candidates` 2, `vvc.rd_candidates` 4,
`vvc.chroma_search` 0, `vvc.pre_transform_zero_scale` 2, `decision.codec_subpel_seed_lambdas`
0.05. VVC Fast pins all of them already except `coarse_rd_candidates` (inert under its DC-only
P intra): Fast streams identical.
- proxy-6 clips, 150 f (`logs/screen-r7-p6.log`): BETTER, J_real -0.9% (full +0.3%, low +0.1%;
  PSNR-YUV +1.5%, NEG -0.5%, worst-1% NEG -1.0%), no guard, periodic-key pulse +0.03 dB.
- VAL, 11 clips (`logs/screen-r7-val.log`): BETTER, J_real -0.2% (full +0.8%, low +1.0%; PSNR-YUV
  +1.8%, NEG -0.3%, worst-1% Y +1.8%), no guard; largest static_london_bus +4.6% / +5.5%,
  handheld_mot17_10 +1.0%. A CPU trade at k 0.1, not free.
- Long GOP (`logs/longgop-r7.log`, one key, full gate, Y by thirds): pan_bdd 33.31/28.36/31.56
  -> 33.30/28.35/31.55, chirla 37.05/38.69/37.98 -> 37.13/38.60/38.00, antare 34.84/34.37/32.10
  -> 34.85/34.38/32.08: no drift.
- CPU: Jetson cycles (CBR 600, 150 f) -13.4 / -10.5 / -10.1% (crowd / bodycam / static); x86
  tune cost -9.5% (P 201.4 -> 183.4 M, key 3857 -> 3190 M). **Jetson VVC/HEVC Default 1.90x /
  1.85x / 1.63x -> 1.64x / 1.65x / 1.46x (about 1.79x -> 1.59x).** VVC Default / Fast 1.65x /
  1.71x / 1.66x -> 1.43x / 1.53x / 1.49x: Fast must get faster (below).

**Landed together upstream:** TMVP and six merge candidates (vvc-tmvp, +6.9% weighted) entered
Default during this screen (the bundle was screened without it). **Jetson after both landings**
(fb9845dc, same binary, CBR 600, 150 f, crowd / bodycam / static): VVC/HEVC Default **1.78x /
1.74x / 1.54x (about 1.68x)**; VVC Default / Fast 1.56x / 1.61x / 1.57x; VVC Fast / HEVC Fast
1.69x / 1.51x / 1.62x.

**VVC Fast, third round** (`presets/vvc/fast.toml`; Jetson cycles alone vs Fast, crowd / bodycam /
static): `vvc.pre_transform_zero_scale` 3 (-3.7 / -2.0 / -2.1%), `decision.exact_rank_margin` 1.0
(-2.0 / -2.3 / -0.4%), `vvc.rd_candidates` 2 (-1.5 / -0.3 / -1.5%), `vvc.angular_candidates` 1
with `angular_step` 8 (-0.7 / -0.8 / -1.1%), `vvc.sao_search_interval` 8 (-0.6 / -0.9 / -0.4%);
measured and not taken: `decision.codec_fullpel_probe` 0 (bodycam +0.7%),
`decision.distortion_row_step` 2 (-0.1 / -0.5 / 0%). Together -7.4 / -5.7 / -5.8%; x86 tune
cost 123.4 -> 116.9 M per frame (-5.3%).
- Staged J_real vs the previous Fast (k 0.6, dCPU -6%; `logs/screen-f5.log`): proxy-4 AMBIGUOUS
  (worst-1% NEG +2.6, 60 f), proxy-6 BETTER, J_real -2.9% (full +0.6%, low +0.7%; pan_jaad_0223
  +2.0%, static_cam22 +1.5%), no guard. VAL (`logs/screen-f5-val.log`): val-proxy-5 BETTER,
  -3.5% (+0.1% / +0.1%), no guard. Long GOP (`logs/longgop-f5.log`, Fast vs new Fast, Y by
  thirds): pan_bdd -0.06 / -0.05 / -0.05, chirla -0.13 / +0.18 / -0.06, antare -0.05 / -0.19 /
  -0.08 dB: no drift.
- Jetson after it (same binary): VVC Default / Fast **1.68x / 1.72x / 1.67x**; VVC Fast / HEVC
  Fast **1.57x / 1.42x / 1.53x** (about 1.61x -> 1.50x; the Fast bar is ~1.3x). x86 tune cost
  (per frame): VVC Default 204.6, HEVC Default 133.9 (1.53x), VVC Fast 116.9, HEVC Fast 73.0.

**Where VVC Default still spends more than HEVC** (Jetson gdb samples of fb9845dc, CBR 600, 150 f,
three clips: 851 VVC vs 469 HEVC samples = 1.81x; in units of HEVC's total = 100): ALF 24.5,
encode glue +20 (`inter::predict_with` 5, `encode_block` 5, `vvc_intra::predict` 3.4 from P
intra, `MotionGrid::predictors` / `record` 3, malloc / memcpy 3), residual RD +12 (48 vs 36:
`quantize_rect` 25, 32-point forward `staged32_bounded` 8.5, 16-point 3.2, trellis rate model
6.4), inter search +9.6 (TMVP / six merges), deblocking +5.9, analysis +3. **Next forward
approximation:** a 32-point forward that computes only the 16 lowest frequencies per dimension
(as AV1's `av1_forward_dct_low`; VVC's coded 32-point blocks at these rates rarely keep levels
there), an nc-dsp kernel (scalar + NEON/AVX2/SIMD128 + checkasm): at most about half of the 4.7%
`staged32_bounded` takes on the Jetson.

**Tried and dropped**
- `vvc.fast_forward` 2 (staged 16/32 columns as well, HEVC's `fast_forward32_columns`): Jetson
  cycles +1.5% / +1.3% / -1.2% on Default (the staged column pass loses the proven-zero column
  skip, which is worth more): no quality screen needed.

## vvc-cpu4 (2026-11-10, worktree `vvc-cpu3`): ALF NEON, Jetson stage profile, speed levers

Worktree `~/nanocodec-data/worktrees/vvc-cpu3`, target `targets/vvc-cpu3`; logs, frozen
binaries and tools in `~/nanocodec-data/work/vvc/cpu4/` (`tools/pf.py` mean per-frame callgrind
profile by function, `tools/stages.py` stage shares of gdb stack samples, `tools/costbatch.py`
tune instruction cost of many configurations, `tools/screen.sh` / `chain.sh` staged k 0.1
screens on `bins/s1`). Jetson: `~/nanocodec-data/work/vvc-cpu3/` (`mkw.sh NAME BIN CODEC
[args]` jperf wrappers in `w/`, `cyc.sh FRAMES KBPS ROUNDS WRAPPER...` jperf on crowd /
bodycam / static at CBR, `ident.sh A B [FRAMES] [CODEC]` stream identity, `pmp.sh BIN CODEC
OUT` gdb stack samples with 48 frames (`pmp.py`); always under `jetson-build.sh` /
`jetson-timed.sh`).

**Landed** (bd2d48c6, f6e52ad0, 14f7e479; streams identical on x86 and NEON, VVdeC + FFmpeg 8
+ ours on all 10 conformance tests, checkasm AVX2 / NEON on the Jetson / SIMD128 under node):
- The luma ALF kernel filters a 4-row block row per call (`Dsp::vvc_alf_filter_block_row`),
  so coefficient vectors are built once for the four rows (AVX2 and SIMD128 hoist their
  coefficient pairs). NEON with the dot-product extension (`vvc_alf/neon_dotprod.rs`, runtime
  detection): samples offset to signed bytes, the 24 neighbours as six `sdot` groups gathered
  by `tbl`, the centre weight `−2Σc` by one `smull`; `smlal` issues on one A78 vector pipe,
  `sdot`/`tbl` on both. Jetson 64x4: 1120 -> 700 ns. Tried: two accumulators per half (same),
  seven groups without the three-register `tbl` (732 ns).
- The exact decision's AC-energy term takes 8x8 moments a CTB row of blocks per call.
- Transposed NEON Gram: eight samples to one vector per value, 91 entries x 2 `smlal` per
  eight samples (the broadcast form spent 148 lane products per sample, plus scalar stores
  per row). Jetson 512 samples 11.2 -> 8.1 us.
- **Jetson cycles** (jperf, CBR 600, 150 f, 3 rounds; HEVC Default from the same binary):
  VVC -2.9% crowd / -4.2% bodycam / -2.3% static; **VVC/HEVC 2.14x / 2.12x / 1.81x ->
  2.08x / 2.04x / 1.76x** (about 2.02x -> 1.95x). x86 tune cost -0.34%. (At CBR 600 the
  ratio is higher than the earlier CBR 300 user-time figures.)

Second landing (exact, streams identical on x86 and the Jetson):
- `MotionGrid::get` borrows cells instead of copying them: x86 tune cost -0.19%, Jetson
  instructions -0.25%, cycles within noise.
- Motion grid cells store compact blocks (u16 positions, log2 sides: 84 instead of about 140
  bytes; every CU writes one per 8x8 and every picture clears them): Jetson cycles -1.3% /
  -1.0% / -1.5% (instructions +0.05%: a memory effect).
- `vvc.coarse_rd_candidates` (default 0, off, identical streams; x86 off-path +0.00%): see the
  levers below.

Third landing (4579ee27, 5ed9b8e6; exact, streams identical on x86 and the Jetson):
- `CodedGroups::of` from row ORs (vectorised, no per-group early exits): x86 -0.93%, Jetson
  cycles -0.1 / -0.5 / -0.8%.
- The encoder keeps its inter prediction buffers between CUs (one per plane, one for the
  motion choice's RD candidates; `inter::predict_cu_into`): x86 -0.52%, Jetson cycles -2.0 /
  -1.7 / -2.2% (allocation churn costs more on the Jetson than callgrind shows).
- **Jetson VVC/HEVC after it** (same binary, CBR 600, 150 f): **2.01x / 1.97x / 1.71x**
  (crowd / bodycam / static; about 1.89x), from 2.14x / 2.12x / 1.81x at the session start.

Then (08446b52): the motion choice and the coded leaf reuse the engine's cached predictors
(three derivations per CU were one): x86 -0.50%, Jetson within noise. Tried and dropped:
`coeff::last_significant` from the whole block's `CodedGroups` mask instead of testing groups
from the end: P -0.0%, key +0.5% x86 (dense key blocks find their last group at once).

**Our decoder** (Jetson jperf, 150 f CBR 600 streams, 5 rounds): ALF cost +15.4% / +15.5%
cycles (crowd / bodycam, ALF on vs off) at the start; the landed work takes decode -6.2% /
-6.5% (ALF -4.0% / -4.3%, the rest the compact grid cells), leaving ALF at +11.8% / +10.6%.
A decode profile (gdb samples) puts **deblocking at 18-23% of our decoder's time** (luma
edges 11%, the chroma gather and edge glue 9%; `vvc_deblock::decide`, in-place loads) and ALF
at 8.6% (filter 5.3%, classification 2%): deblocking is the decoder's next target (shared
`filter.rs` / `nc-dsp` `vvc_deblock`, also 4% of the encoder).

**Where VVC spends more than HEVC** (Jetson gdb samples, Default, CBR 600, 150 f, three
clips; 921 VVC vs 486 HEVC samples = 1.90x; in units of HEVC's total = 100):

| Stage | VVC | HEVC | extra | inside |
|---|---|---|---|---|
| ALF | 24.5 | 0 | +24.5 | exact decision filtering 33%, APS bank derivation (Wiener solves) 18%, statistics (Gram 14%, samples 6%), classification 9% |
| intra search (P intra + key directions, chroma, ISP) | 23.5 | 6.8 | +16.7 | |
| residual RD (forward/inverse, quantise, trellis, coefficient pricing) | 54.3 | 37.9 | +16.5 | 16-point forward (`fast_forward` 0) |
| other | 18.9 | 9.3 | +9.7 | `MotionGrid::record` (1.7% of VVC: 140-byte cells per 8x8), malloc/free |
| SAO | 11.9 | 2.5 | +9.5 | `byte_stats`; Default searches every picture (HEVC every 4th) |
| deblocking | 7.8 | 2.5 | +5.3 | the TU walk and grid lookups as much as the kernels |
| partition planning | 6.2 | 2.5 | +3.7 | |
| inter search | 25.3 | 22.2 | +3.1 | |
| key planner | 3.1 | 0.6 | +2.5 | |

Key pictures alone (1-frame encodes): VVC 0.78 / 0.66 / 1.02 G cycles vs HEVC 0.21 / 0.19 /
0.32 G (3.7x / 3.5x / 3.2x), 7.5% / 5.1% / 10.4% of a 150-frame VVC encode and about 11% of
the VVC-HEVC gap. x86 callgrind (crowd, CBR 600, 13 frames): P 181.5 vs 93.6 M, key 2791 vs
637 M.

**Speed levers on Default** (registered params, all in VVC Fast; Jetson jperf cycles, CBR 600,
150 f, 2 rounds, crowd / bodycam / static):

| Lever | Jetson | x86 tune cost (P / key) | screen (staged TRAIN, k 0.1) |
|---|---|---|---|
| `vvc.fast_forward` 1 | -5.4 / -4.8 / -3.9% | -2.2% (-2.3 / -1.1) | **adopted**: TRAIN BETTER -0.7% (quality -0.3 / -0.3), VAL BETTER -0.9% (-0.4 / -0.6), long GOP no drift |
| `vvc.sao_search_interval` 4 | -3.7 / -3.0 / -3.7% | -2.9% (-3.1 / 0) | queued |
| `vvc.coarse_rd_candidates` 2 (new) | -3.4 / -3.2 / -1.3% (1: -3.9 / -4.0 / -1.4%) | | queued |
| `vvc.chroma_search` 0 | -3.5 / -2.5 / -3.8% | -1.2% (-0.9 / -6.3) | queued |
| `vvc.pre_transform_zero_scale` 2 | -2.5 / -2.1 / -1.9% | -1.2% (-1.2 / 0) | queued |
| `vvc.sao_skip_unchanged` 1 | -2.6 / -0.5 / -2.6% | -1.4% (-1.5 / 0) | queued |
| `vvc.rd_candidates` 4 (key) | | (Fast data: key -12%) | queued |
| `vvc.alf_skip_unchanged` 2 | -1.2 / -3.0 / -0.6% | -1.2% (-1.2 / 0) | queued |
| `vvc.alf_stats_row_step` 8 | -1.3 / -1.5 / -0.7% | -1.3% (-1.3 / 0) | queued |
| `decision.codec_subpel_seed_lambdas` 0.05 | -1.2 / -0.6 / -0.4% | -0.6% (-0.6 / 0) | queued |

The screens run on `bins/s2` (ffwd on `bins/s1`, identical streams), one at a time
(`tools/chain.sh`, PID 2962651 when this was written; it runs sao4 vs the old Default, then the
rest with `BASE=vvc.fast_forward=1`, i.e. vs the new Default), logs
`logs/screen-NAME.{log,json}`. **To continue**: each TRAIN-BETTER lever needs its VAL
confirmation (`BASE=vvc.fast_forward=1 tools/screen.sh NAME-val DCPU val PARAM`) and a
long-GOP check (`tools/longgop.sh OUT BIN BIN --param ...`, on the pinned-FFmpeg eval of this
worktree; `A_ARGS` for the anchor arm), then a `DEFAULT_PARAMS` entry with the evidence. The
dCPU values passed are Jetson:x86 2:1 from the table; recompute J from the JSON terms if a
lever's measured CPU changes. Mind the Default >= 1.5x Fast separation (above).

With `vvc.fast_forward` in Default (Jetson, same binary, CBR 600, 150 f): **VVC/HEVC 1.91x /
1.87x / 1.64x** (about 1.80x); VVC Default / VVC Fast 1.65x / 1.70x / 1.66x (Fast pins it
already). Preset separation (Default >= 1.5x Fast) leaves room for about 10% more on Default
alone: adopting most of the levers below needs Fast to get faster too.

Together about -19% if additive: VVC/HEVC ~1.95x -> ~1.6x. The 1.3x bar needs more than
these: P intra, residual RD and the ALF decision are the next structural targets.

## vvc-mts (2026-11-10): multiple transform selection (landed off)

Worktree `~/nanocodec-data/worktrees/vvc-mts`, target `targets/vvc-mts`, binaries and logs in
`~/nanocodec-data/work/vvc-mts/` (`tools/cqp.sh BIN LABEL PARAMS...`: fixed-QP mini-BD on
bodycam_bc1 / crowd_mot17_09 / pan_jaad_0223 / static_cam22, 60 f; `tools/cost.py`;
`tools/offcg.sh BASE CAND [ARGS]`: off-path callgrind diff).

**What** (all off: `vvc.mts` 0 in Default and VVC Fast):
- **nc-dsp `vvc_mts`**: the §8.7.4.2 primary transforms of any DCT-II / DST-VII / DCT-VIII pair
  for 4- to 32-point sides (32-point DST-VII / DCT-VIII zero-out to 16 frequencies): the
  normative inverse (`vvc_inverse_primary` routes its 2-D blocks here, so Astra's general
  decoder gets the SIMD too) and the encoder forward (`vvc_forward_primary`; a DCT-II pair
  equals `vvc_forward_dct`). Plain scalar reference; AVX2 / NEON / SIMD128 kernels are matrix
  products on interleaved basis tables with a 16-bit pairwise multiply-add (new lane trait
  `simd::I16Pairs`). checkasm `check_vvc_mts`: AVX2, SIMD128 (node) and NEON (Jetson) ok.
  Working memory sized to the block (`with_scratch`): zeroing a 64x64 buffer per block was
  43% of an implicit-MTS key frame (x86 callgrind).
- **Syntax / our decoder** (`mts.rs`, `headers::write_mts` / `read_mts`): `sps_mts_enabled_flag`
  with the explicit intra / inter flags (`vvc.mts_intra`, `vvc.mts_inter`); `mts_idx` after the
  transform units (no side above 32, an AC level, nothing beyond 16x16; truncated unary, four
  contexts, VVenC init); the luma rule `mts::luma`: explicit by `mts_idx`, implicit (DST-VII on
  sides 4..16) for ISP and, with explicit intra off, for every intra CU. The canonical decoder
  reads and reconstructs it; VVdeC + FFmpeg 8.0.1 + ours bit-exact
  (`multiple_transform_selection_matches_standard_decoders`: explicit intra/inter, implicit
  intra, dependent quantisation, MTT leaves, CTU 32/64, QP 17..45).
- **Search** (`mts::choose`, after the engine's mode decision, CUs of one transform unit up to
  `vvc.mts_max_side` 16): the DCT-II is coded first; when its levels number at least
  `vvc.mts_min_levels` (2), the DCT-II and the first `vvc.mts_candidates` (4) indices are ranked
  by a transform-domain estimate (forward + quantiser; Parseval: only the nonzero levels'
  error less their energy; approximate level bins), an estimated winner is confirmed by exact
  RD at `vvc.mts_lambda_scale` x λ and re-coded; levels that can no longer signal `mts_idx`
  (trellis leaves only DC) fall back to the DCT-II. `vvc.mts_intra_search` 0 keeps intra on
  the DCT-II; `vvc.mts_predicted` 1 tries only the pair the residual's half-energies suggest.

**Results** (Default anchor, same binary):
- Fixed-QP mini-BD (PSNR-YUV / VMAF v1): explicit intra + inter -0.1% / -0.6%; explicit intra
  only -0.1% / +0.3%; explicit inter only +0.3% / -1.2%; **implicit intra (explicit off) +0.6% /
  +0.9%** (the older VVenC oracle also had implicit MTS +0.3%); predicted single pair +0.5% /
  +0.9%. Inter at λ x2 / x4: +0.7% / +1.3% PSNR: the fewer blocks pick MTS, the worse, i.e.
  most of the gross gain is eaten by `mts_idx` signalling (P-slice init gives bin 0 P(1) ~0.83,
  so a DCT-II block pays ~2.6 bits until the context adapts, every picture).
- Where it wins (probe, 720p CBR 600, 30 f): 40-50% of tried blocks, 5-11% of their RD cost;
  inter 32x32 hold 4-9% of the gain (hence `mts_max_side` 16).
- **J_real staged TRAIN, k 0.1**: full (intra + inter, dCPU +50%): proxy-4 **WORSE, J +4.0%**
  (quality full -1.0%, low -1.1%: static -2.5% / -3.9%, others ~0). Quality only (dCPU 0):
  intra only proxy-4 -0.4%, proxy-6 **+0.5%** (full +0.4, low +0.6); inter only proxy-4 -0.7%,
  proxy-6 **+0.5%** (full +0.3, low +0.6); both stopped there: no quality gain to pay any CPU.
  **Not adopted**; VVC Fast stays off.
- CPU (x86 tune cost, P / key vs Default 215M / 3844M): explicit intra + inter +50% / +2.6%
  (before the reorder and `mts_max_side`); intra only +3.4% / +2.6%; implicit only +2.4% / +7.6%.
- **Off path**: streams byte-identical (Default, VVC Fast, fixed QP); instructions (31 f crowd CBR 600, final rebased build) x86 Default -0.78% (block-sized buffers in the rectangular inverse: ISP; memset -38M), VVC Fast +0.32% (no ISP, so none of that saving; the per-block transform test shifts the inlining around `quantize_rect` / `recon::add` / `encode_block`: const-generic and forced-inline restructurings all measured between +0.17% and +0.58%); Jetson Default (earlier build) instructions +0.07%, cycles +0.08%, within spread. Other codecs within ±0.03%.

**Next, if picked up**: the value is in static content at CBR (static_cam22 -2.5..-3.9%); a
search that decides intra direction and MTS jointly, MTS inside the engine's inter leaf cost,
and an encoder rule against the `mts_idx` overhead (zeroing a lone AC ±1 so the block becomes
DC-only and signals nothing) are the levers; implicit intra MTS is a loss here.

## vvc-tmvp (2026-11-10): temporal MVP and longer merge lists

Worktree `~/nanocodec-data/worktrees/vvc-tmvp`, target `targets/vvc-tmvp`, binaries, tools
and logs in `~/nanocodec-data/work/vvc-tmvp/` (`tools/probe.py BIN CLIP KBPS FRAMES ARGS`,
`tools/grid.sh BIN KBPS FRAMES "ARGS"...` probes on bodycam_bc1 / crowd_mot17_09 /
pan_jaad_0223 / static_cam22, `tools/cost.py`, `tools/longgop.sh`; Jetson wrappers in
`work/vvc-tmvp/w/`, source `~/nanocodec-tools/src/vvc-tmvp`).

**What** (encoder and our decoder share it: `motion.rs`, `temporal.rs`):
- **TMVP** (`vvc.temporal_mvp`, §8.5.2.11-12): after each committed picture the grid's
  motion is stored per 8x8 block (the top-left 4x4 sub-block's vector, at storage precision:
  6-bit mantissa, 4-bit exponent, `temporal::storage_precision` = VVdeC `roundMvComp`;
  the task said 16x16, that is HEVC's granularity, VVC's is 8x8). The collocated candidate
  (bottom-right block if in the same CTU row and inside the picture, else the centre;
  none for CUs of 32 samples or fewer) enters the merge list after the spatial candidates,
  AMVP when fewer than two spatial predictors are distinct, the affine constructed merge
  models (bottom-right control point alone: models 1-3 of §8.5.5.6) and affine AMVP (after
  the corner translations). No scaling: every picture references the previous one, which
  is also its collocated picture, so both POC distances are 1. `sps_temporal_mvp_enabled_flag`
  (no SbTMVP), `ph_temporal_mvp_enabled_flag` per P picture (0 under intra refresh,
  `FrameContext::refresh`, as HEVC: a decoder that lost a picture would pick other vectors); no
  `sh_collocated_*` syntax with one L0 reference.
- **Merge lists of 1-6** (`vvc.merge_candidates`, §8.5.2.2-6): spatial, temporal, history
  (up to size − 1), the pairwise average of the first two (§8.5.2.4, ties towards zero),
  zero; `merge_idx` truncated unary (first bin context, rest bypass), absent at 1; GPM
  flag present from 2. `mv_candidates` offers each quarter-sample vector once.
  Eighth-sample pairwise averages are tried by `motion_choice` (SATD rank, luma RD
  confirm, as affine-merged vectors) when within `vvc.pairwise_merge_reach` (1 quarter
  sample) of the engine's vector: reach 1 keeps the quality of any reach (probes) at
  x86 P +4.0% over reach 0 against +12.2% unlimited.
- **Decoder** (for Astra): the canonical path keeps one `MotionGrid` across pictures
  (`Decoder::motion`, reset on an SPS whose geometry or tools change; the collocated field
  is committed only once a picture decoded), reads the SPS tools field by field
  (`headers::read_sps_tools`, then the whole-SPS comparison as before; replaces the search
  over tool combinations) and `ph_temporal_mvp_enabled_flag` before `ph_mvd_l1_zero_flag`.
  The general path (`decoder_blocks`) is unchanged.
- **CPU, exact (default streams identical at Default and Fast)**: the backend reuses the
  predictors cached for the block the engine is deciding (skip_vector, mv_candidates,
  mode_bits by reference, the leaf record, the motion choice): x86 callgrind (crowd 31 f
  CBR 600) vs the branch base 89c4b950 Default -0.78%, Fast -1.34%; Jetson jperf (40 f CBR
  300) instructions -0.54% / -0.53%, cycles -0.30% / -0.09% (crowd / bodycam_airport).
- **Conformance**: `temporal_candidates_and_merge_lists_match_standard_decoders` (CTU 32/64,
  merge 1/2/4/5/6, TMVP on/off, MTT, 6-parameter affine with TMVP, a key every 5,
  QP 22/37/45) and `intra_refresh_switches_temporal_candidates_off`: ours, VVdeC and FFmpeg
  8.0.1 bit-exact; the whole VVC conformance suite passes. Temporal layers and LTR: the VVC
  backend supports neither (`supports_temporal_layers` / `supports_long_term_reference`
  false; `tools/ci/temporal_layers_conformance.sh` has no VVC), so TMVP adds no
  dependency beyond the one reference picture.

| Variant (vs Default) | x86 P instr | Jetson cycles crowd / bodycam | weighted dCPU |
|---|---:|---:|---:|
| `vvc.temporal_mvp` 1 | -0.35% | +0.46% / +1.29% | +0.4% |
| `vvc.merge_candidates` 4 | +6.3% | +5.5% / +6.2% | +6.0% |
| TMVP + merge 6 | +6.9% | +6.8% / +7.1% | +6.9% |
| (TMVP + merge 4, no pairwise search) | +1.4% | +0.7% / +2.8% | |

Results (staged J_real TRAIN, k 0.1; logs `logs/screen-*.log`):
- **TMVP alone** (`screen-tmvp.log`): proxy-4 -0.2% AMBIGUOUS, proxy-6 -0.7% AMBIGUOUS
  (0/6 worse), TRAIN **BETTER, J_real -0.4%** (full -0.4%, low -0.4%; PSNR-YUV -0.3%, NEG
  -0.5%, MS-SSIM -0.3%, worst-1% Y -0.6%, NEG -0.6%; texture -1.6%, bodycam -0.6%, pan
  -0.5%, lowlight +0.8% (city_night +3.4%)), 3/18 worse, no guard, periodic-key pulse
  -0.03 dB. Far from the VVenC ablation's -4.3%: our engine already offers spatial and
  history vectors and finds the motion by search; the temporal vector mostly saves an MVD.
- **Four merge candidates alone** (`screen-m4.log`, with the pairwise search): proxy-4
  J_real +0.6% (worst-1% NEG guard +2.66: pan_jaad_0117 60 f), proxy-6 **+0.1%** AMBIGUOUS
  (quality full -0.7%, low -0.3%, dCPU +6.0%); stopped there (the quality does not pay
  for its CPU at k 0.1 without TMVP).
- **TMVP + six candidates** (`screen-tm6.log`, adopted): proxy-4 -1.3% AMBIGUOUS, proxy-6
  **BETTER, J_real -1.9%** (full -2.5%, low -2.6%; PSNR-YUV -2.6%, NEG -2.9%, worst-1% Y
  -3.7%, NEG -3.3%; pan_jaad_0223 -5.6%, antare -3.3%), 0/6 worse, no guard, pulse -0.02 dB.
  VAL (`screen-tm6-val.log`, 11 natural clips, full gate): val-proxy-5 -0.7% AMBIGUOUS,
  all VAL **BETTER, J_real -1.3%** (full -2.0%, low -1.9%; PSNR-YUV -2.1%, NEG -2.3%,
  worst-1% Y -2.1%, NEG -2.4%; lowlight -3.5%, crowd -2.6%, pan -1.7%, bodycam -1.6%,
  static -0.7%; static_otw_homes390 +1.9% the one worse clip), no guard, periodic-key pulse
  -0.13 dB.
- **Long GOP** (`longgop-tm6.log`, one key, CBR 300, full gate, Y by thirds, off vs on):
  pan_bdd 900 f 33.33/28.37/31.56 vs 33.42/28.46/31.62, chirla 900 f 37.12/38.69/38.02 vs
  37.10/38.72/38.04, antare 250 f at 105 kbps 34.89/34.44/32.12 vs 35.01/34.67/32.17: no
  drift (the collocated chain never breaks: each P picture's field is its reference's).
- **Default** (`DEFAULT_PARAMS`): `vvc.temporal_mvp` 1, `vvc.merge_candidates` 6
  (`vvc.pairwise_merge_reach` 1). VVC Fast pins `vvc.temporal_mvp` 0 and
  `vvc.merge_candidates` 2 (byte-identical); not screened at k 0.6 (TMVP alone would cost
  about +0.4% there, the joint form +6.9%).

- **Landed** 457facdc on top of `vvc.fast_forward` 1 and block QP (d5a26f6b), which entered
  Default meanwhile; the screens above ran on 89c4b950. Re-probe on the landed base (CBR
  300, 60 f, `logs/probe-rebased.log`, YUV PSNR off -> on): bodycam_bc1 31.038 -> 31.033,
  crowd_mot17_09 29.079 -> 29.149, pan_jaad_0223 32.124 -> 32.259, static_cam22 27.229 ->
  27.241 at -0.5% rate: the gain carries over. Off (`temporal_mvp` 0, 2 candidates) and VVC
  Fast streams byte-identical to the base.
- **Next**: the merge search is where the cost is (the pairwise RD check +4.5%; a cheaper
  rank, or pricing merge candidates inside the engine's ranking, would let Fast take TMVP);
  screen TMVP alone for Fast at k 0.6 (dCPU about +0.4%, quality -0.4% at Default).

The other cheap items of the gap table (not done here):
- **ISP on P pictures** (`vvc.isp_inter`): already screened (vvc-quality3 above): proxy-6
  +0.1% quality for +10% CPU; not re-run.
- **Dual tree on key pictures, MIP, MTS, LFNST**: not implemented. Each needs new syntax in
  the encoder and our decoder (dual tree: a separate chroma coding tree per 64x64 and its
  partition search; MTS: DST-7/DCT-8 kernels, `mts_idx` and the 16x16 zero-out; LFNST and
  MIP: large normative tables and their signalling), i.e. a task of their own each. With
  the engine-RD gap above (our TMVP took -0.4% of VVenC's -4.3% alone), expect a fraction
  of the oracle numbers; MTS first (also unlocks implicit MTS for ISP). MTS: done, see
  vvc-mts above (landed off; no J_real gain).

## vvc-depquant-alf (2026-11-10): signalled (APS) luma ALF, adopted in Default

Worktree `~/nanocodec-data/worktrees/vvc-depquant-alf`, frozen binaries and logs in
`~/nanocodec-data/work/vvc-depquant-alf/` (`bins/`, `logs/`; `tools/probe.py BIN CLIP KBPS
FRAMES ARGS` PSNR at a CBR target, `tools/rt.sh` recon / ours / VVdeC / FFmpeg md5,
`tools/cost.py BIN 'a=1,b=2' ...` tune instruction cost, `tools/perframe.py` per-frame Y / NEG /
bits of two configurations, `tools/longgop.sh`). Jetson: `work/vvc-depquant-alf/w/*` jperf
wrappers, source `~/nanocodec-tools/src/vvc-depquant-alf`.

**What** (`alf_aps.rs`, `alf.rs`): each picture may signal its own luma filter bank in a prefix
APS (`aps_adaptation_parameter_set_id` 0, luma only, no clipping, one APS per slice; every
picture carries the bank it uses, so a lost picture never breaks a later one). Encoder:
per-class Wiener filters of the per-CTB tap-sum statistics (Cholesky, small ridge), classes
merged greedily among grid neighbours (direction x activity) by squared error + λ x
coefficient bits, best bank size kept, coefficients rounded and refined +-1; a second round
re-derives from the CTBs that chose the bank. Once the estimate picks a bank, every candidate
CTB is filtered and decided on its **exact** error change (`vvc.alf_exact_decision`) plus
`vvc.alf_detail_weight` x the AC energy (8x8 n·variance) the filter removes; chosen CTBs are
copied from that pass. Syntax: `sh_num_alf_aps_ids_luma` / `sh_alf_aps_id_luma`,
`alf_use_aps_flag` (context init 46). **Our decoder (for Astra)**: `decoder.rs` accepts prefix
APS NALs on the canonical path (parsed by `decoder_headers::Adaptation`, re-exported
`AdaptationData`; anything beyond our subset is Unsupported), stores banks by id
(`alf_banks`), `slice_alf` parses the slice's ALF syntax. VVdeC + FFmpeg + ours bit-exact
(`adaptive_loop_filter_matches_standard_decoders`: CTU 32/64, QP 27/37/45, APS +-fixed sets
+-exact; full-gate probes and the long-GOP runs).

**Default** (`DEFAULT_PARAMS`): `vvc.alf` 1, `alf_fixed_sets` 0, `alf_skip_unchanged` 1,
`alf_stats_row_step` 4, `alf_detail_weight` 0.25. VVC Fast pins `vvc.alf = 0`.
- Staged TRAIN J_real (k 0.1, dCPU +16.5%; `logs/screen-c7d25.log`): proxy-4 AMBIGUOUS (J -1.3%,
  quality -3.0%), proxy-6 **BETTER, J_real -2.9%** (full -4.7%, low -4.4%; PSNR-YUV -4.2%, NEG
  -3.5%, MS-SSIM -6.4%, worst-1% Y -1.6%, NEG +0.1%), 0/6 clips worse, pulse -0.11 dB.
- VAL (`logs/screen-c7d25-val.log`): val-proxy-5 **BETTER, J_real -4.3%** (full -6.2%, low
  -5.6%; bodycam_airport -18%, static -5.3%, lowlight -3.8%, crowd -2.2%, pan -1.6%; pan_bdd
  worst-1% NEG +11.7%), no guard, pulse +0.01 dB. (The screen stops at val-proxy-5; the
  all-natural-clips stage was not run.)
- Long GOP (`logs/longgop-c7.log`, one key, full gate, Y by thirds, off vs on): pan_bdd 900 f
  33.02/28.12/31.35 vs 33.33/28.37/31.56, chirla 900 f 36.81/38.46/37.93 vs 37.12/38.69/38.02,
  antare 250 f at 105 kbps 34.64/33.94/31.81 vs 34.89/34.44/32.12: no drift.
- CPU of the adopted form: x86 tune cost P 202.9 -> 227.4 M (+12.1%), key +1.6%; Jetson jperf 40 f
  CBR 300 cycles +15.2% crowd / +22.1% bodycam. Our decoder: x86 +6%, Jetson cycles +10.8% /
  +9.3% (30 f, CBR 300).

| Variant (x86 P M, COST_CLIPS; base 202.9) | x86 | Jetson crowd / bodycam | Notes |
|---|---|---|---|
| fixed sets only (old `vvc.alf` 1) | 249.1 (+22.8%) | | stats every 2nd row, all CTBs |
| APS + fixed, row 2 | 258.7 (+27.5%) | +30.8% / +32.1% | full search |
| APS, fixed 0, skip 1, row 4, estimate only | 229.8 (+13.3%) | +11.7% / +16.3% | proxy-4 WORSE: J +2.0% (crowd/pan worse, w1% NEG +5.2) |
| + exact decision (adopted, + detail 0.25) | 227.4 (+12.1%) | +15.2% / +22.1% | see above |
| + row 8 | 226.6 (+11.7%) | +13.9% / +20.1% | -0.04..-0.06 dB luma vs row 4 |
| + `alf_skip_unchanged` 2 (no-luma-residual CTUs too) | 226.7 | | -0.01..-0.04 dB |

Findings:
- Fixed sets alone gain 1-2% of the error; per-class Wiener filters 5-50x more on P pictures
  (an in-encoder oracle on the same statistics). Merging only neighbours in class order lost
  0.02-0.04 dB; grid neighbours equal any-pair merging at a quarter of the solves.
- Sampled statistics turn ALF on where it hurts (decisions at 4-row sampling: crowd_mot20_02
  -0.08 dB luma vs off); the exact decision fixes it, and an estimate gate on which CTBs to
  filter exactly keeps only ~88% of the gain at 70% of the filtering: not worth it.
- Wiener filtering trades NEG for PSNR by smoothing (antare 105 kbps: Y +0.3..0.8 dB, NEG
  -2..-6 per frame at equal bits); the detail term at 0.25 keeps NEG (and improved J), at 1 it
  removes most of the PSNR gain.
- Where the CPU goes (x86 crowd P frame, +26 M): filtering every candidate CTB 10.8 M
  (`filter_row` 7.5, `filter_ctb` glue 3.3), decision glue 5.8, Laplacians 2.5, copies 2.7, Gram
  1.5, Wiener 1.3. Jetson kernels (`nc-checkasm --bench`, 64x4): NEON `filter_row` 1120 ns vs
  AVX2 148 (smlal by lane: 48 per 16 samples vs 12 `vpmaddwd`), NEON Gram 2.3x scalar only.
- Next (ALF): a 4-row NEON filter kernel (coefficient vectors built once per block row), a
  transposed NEON Gram, chroma ALF / CC-ALF (VVenC's oracle -5.7% includes them), reusing the
  previous picture's bank (fewer APS bits at low rates), clipping (non-linear ALF keeps detail).
- **FFmpeg 7.1.1 mis-decodes ALF streams** (seen: `small_partitions_and_texture_match_standard_decoders`
  with ALF in Default, 200x136 CTU 32 QP 22: one 16x16 Cr block wrong in the IDR after a
  picture with an APS, VVdeC and ours agree). Cause: FFmpeg ticket 11325, CC-ALF indexes read
  uninitialised when ALF is on without CC-ALF (fixed in f80af3657f, first in n8.0). The conda
  env's `ffmpeg` on PATH is 7.1.1 and `nceval.config.find_tool` takes it before
  `/usr/bin/ffmpeg` (8.0.1, which matches): gates and `tests/conformance.rs` must use FFmpeg
  >= 8.0 for VVC. **Fixed (ffmpeg-pin):** the gates use the pinned `anchors/<arch>/bin/ffmpeg-decode`
  (n8.0.1) only and the VVC gate refuses FFmpeg < 8.0; the Rust tests take `NC_FFMPEG` and check it.
- **DepQuant not pursued**: it already runs only on the coded block (as the trellis), yet costs
  +107% x86 (a Viterbi with per-block allocation and f32 template work) and its quality is
  mixed (crowd -0.24 dB); AV2's TCQ found the final-only form loses its gain (trials need the
  dependent levels). The VVenC oracle puts it at -2.1% on top of RDOQ: ALF had the larger payoff.


## vvc-affine2 (2026-11-10): affine planning, batched sub-block MC, gates (affine stays off)

Worktree `~/nanocodec-data/worktrees/vvc-affine2`, target `targets/vvc-affine2`,
binaries and tools in `~/nanocodec-data/work/vvc-affine2/` (`bins/`; `tools/ident2.sh A
"ARGS" B "ARGS"` stream md5 of two configurations, `tools/minibd.py` fixed-QP mini-BD
(PSNR-YUV, own decoder; diagnostic), plus the vvc-quality4 tools).

- **Landed (exact)**: `Dsp::predict_sub_blocks` (nc-dsp; one checked batch of
  sub-blocks with their own offsets and phases, straight to the ISA kernels; checkasm
  `check_sub_blocks.rs` on AVX2, NEON, SIMD128), `inter::predict_sub_blocks` (window
  placement, per-sub-block clamped fallback) serving the affine 4x4 prediction (encoder
  and decoder) and the search's 8x8 coarse prediction; the AMVP fit's translation start
  reuses the vector's prediction. Streams byte-identical; affine conformance passes.
  Host callgrind (crowd QP 36, 7 f, affine 1): affine's cost **+17.4% -> +15.4%**.
  Jetson jperf (CBR 300, 30 f; bc1 / pan): affine 1 -1.7% / -2.75% instructions,
  -0.3% / -1.6% cycles; affine 0 -0.01% instructions, cycles ±0.35% (one round, noise).
  On the Jetson affine itself costs +36% / +45% instructions (+32% / +41% cycles) at
  CBR 300, much more than on the host.
- **Planner pricing of affine: no gain** (branch `vvc-affine2-plan`, not landed). The
  planner asked the backend for a 4-parameter model of a square leaf's 8x8 search field
  (`CodecBackend::sub_block_model`, `affine_field.rs`: least squares, gates on corner
  reach and unexplained share) and priced the leaf at the cheaper of the one-vector and
  model distortion; mode decision started its fit from that model. Probes (60 f, CBR 300):
  bc1 / antare / airport / crowd all within 0.01 dB; bc1 fixed QP 37/42 unchanged; the
  fits cost +0.8% instructions. Diagnostics (bc1, 30 f): fits pass on 5211 16x16, 228 32x32
  and 414 64x64 nodes, and the model beats the vector on 28 / 7 / 55 of them. A whole-sample
  8x8 field cannot see the sub-sample zoom affine codes. Coarser partitions do not unlock
  affine either: with `planner.lambda_scale` 8 affine gains about -2% on bc1 (vs -1.5%).
  **The "larger CUs are never planned" diagnosis is wrong.**
- **Where affine stands** (fixed-QP mini-BD vs affine 0, 60 f, QP 32/37/42, PSNR-YUV):
  full -0.90% (bc1 -1.4, antare -1.5, airport **+1.9**, crowd -2.1, static -1.0, pan -1.1),
  merge only -0.53% (about +9% instructions), the flags alone +0.21% (airport +0.9%: at
  47-137 kbps, `merge_subblock_flag` on every skip CU is visible). Even ungated (gates 0,
  8 iterations, 6-parameter) bc1 gains only -1.5%. Final choice at QP 37 on bc1: affine
  merge 7.3% of the area, AMVP 1.1%, off-grid merges 6.7%. The VVenC oracle's -8.4% on
  bc1 is against a QT-only base that is about 30% more efficient than ours at fixed QP, with
  exhaustive RDO; our post-hoc search reaches about a fifth of it.
- **Gates tried, not kept** (callgrind as above): `affine_iterations` 2 -0.3 points;
  stopping the fit on a gain below 5% -1.0 point; accepting a model without luma RD when it
  beats the vector's search cost by 20% -0.3 point; step gain 0.05 plus margin 0.2 together
  give -0.85% quality at +14.4% (vs -0.90% at +15.4%). The cost is spread over the search
  (`model_satd` ~45%, `luma_rd` ~28%, the rest final MC and lists), so no single gate pays.
- **Not done**: 6-parameter fit / affine AMVR (step 4: the earlier steps did not pay), J_real screen (with quality -0.5..-0.9%
  at +14% CPU, k 0.1 gives J_real of about +0.5%: not worth a TRAIN run).
- **Next, if affine is picked up again**: the remaining gap is the search, not the planner.
  Price affine merge inside the engine's candidate ranking (merged models as candidates with
  their own prediction), so skip/merge decisions see them; and look for the content VVenC
  wins on (its per-CU stats would need a tracing build).

## vvc-quality4 (2026-11-10): affine motion (landed off)

Worktree `~/nanocodec-data/worktrees/vvc-quality4`, target
`targets/vvc-quality4`, binaries and logs in `~/nanocodec-data/work/vvc-quality4/`
(`bins/`, `s1.log` screen; `tools/rt.sh` encode + recon/ours/VVdeC/FFmpeg md5,
`tools/ident.sh A B` stream md5 on four clips, `tools/cgq.sh` fixed-QP
callgrind, `tools/probe.py`, `tools/gate.py` / `gate2.py` (gate statistics
from a temporary, uncommitted `NC_AFFINE_DIAG` print)).

- **What** (`vvc.affine`, default 0; 1 = 4-parameter, 2 = also 6-parameter):
  `sps_affine_enabled_flag`, five sub-block merge candidates, no affine
  AMVR, no PROF. `affine.rs` (model -> 4x4 sub-block vectors at 1/16, the
  §8.5.5.9 bandwidth fallback, sub-block MC: 6-tap luma, chroma at the mean
  of the TL/BR luma vectors at 1/32), `affine_candidates.rs` (sub-block merge
  list: inherited incl. the CTU-row line-buffer case, constructed models
  0/4/5, zero; affine AMVP list), syntax in `syntax.rs` /
  `decoder_syntax.rs` (`merge_subblock_flag`/`idx`, `inter_affine_flag`,
  `cu_affine_type_flag`, CP MVDs relative to the first).
- **Motion now at 1/16 internally** (`motion::Mv16`; AMVR shifts 2/4/6):
  the grid keeps the four 4x4 sub-block vectors per 8x8 cell plus the CU's
  affine model. Regular merge candidates can be 1/16 (from affine
  neighbours): `inter.rs` predicts them with the VVC 16-phase luma / 32-phase
  chroma tables (`nc_dsp::Filter::VvcLuma`, `VvcAffineLuma`, `VvcChroma`;
  SIMD via a generic `SeparableTaps` family shared with HEVC, checkasm
  covered); on the quarter grid it still uses the HEVC kernels. The engine
  is offered only quarter-grid candidates.
- **Deblocking**: per-4-line luma strengths (`motion::Edge`), affine CU
  sides cap the long filter at 5, internal 8-grid sub-block edges with reach
  2/3 (`filter::sub_block_edge`); nc-dsp's scalar luma filter gained reaches
  2 and 5 (`vvc_deblock_luma_segment`; SIMD edge kernel unchanged, 3/7 only).
- **Our decoder (for Astra)**: `decoder.rs` SPS search over the affine
  variants (the affine flags move the VUI start), `decoder_syntax::block`
  now takes the grid (affine lists). The general decoder (`decoder_blocks/`)
  is untouched. Builds for wasm.
- **Gates**: `affine_motion_matches_standard_decoders` (rotating/zooming
  texture, CTU 32/64, affine 1/2): VVdeC + FFmpeg + ours bit-exact; CBR round
  trips bodycam_bc1 / crowd: MATCH, including 1/16 regular merges. Default
  streams byte-identical (VVC and HEVC).
- **Encoder** (`backend/motion_choice.rs`): after the engine's vector, try
  off-grid regular merges, sub-block merge candidates and a Gauss-Newton fit
  (`affine_search.rs`, 4-param, from the vector and the best merge), ranked
  by SATD + √λ·bits on 8x8 coarse predictions, confirmed by full luma RD.
  Gates `vvc.affine_merge_gate` 0.1 / `vvc.affine_amvp_gate` 0.4 (vector
  SATD per sample over √λ) and `motion_varies`.
- **Result: not adopted.** Staged TRAIN (k 0.1, dCPU 0 = quality only):
  proxy-4 +0.1%, proxy-6 **-0.5%** (full -0.7 / low -0.3), AMBIGUOUS.
  Cost (callgrind, crowd QP 36, 7 f): +17% total (~+25-30% P); merge only
  (`vvc.affine_amvp` 0) +9%; COST_CLIPS tune cost of an earlier, less gated
  build +101% P. At k 0.1 it does not pay. Probes (60 f, CBR 300): antare
  +0.17 dB, bc1 +0.06, crowd +0.05, airport/boyfriend neutral.
- **Why small** (vs the VVenC oracle's -3.9%, bodycam -8.5%): affine is only
  a post-hoc alternative on the engine's leaves; the partition planner never
  sees it, so the larger CUs affine would allow are never planned. Next, if
  picked up: price affine merge in `inter_leaf_cost` / the planner's leaf
  cost; a batched nc-dsp sub-block kernel (the 4x4 MC and its per-call
  overhead are ~60% of the remaining cost); 6-parameter fit; affine AMVR.
## web-vvc (2026-11-10): VVC in the browser build and demo

Worktree `~/nanocodec-data/worktrees/web-vvc`, evidence `~/nanocodec-data/work/web-vvc/`.
nc-web now depends on nc-vvc: `BrowserEncoder('vvc', ...)` (Default, or `presets/vvc/fast.toml`
for Fast; 32x32 leaves as the CLI) and `BrowserDecoder('vvc')`. Details and numbers:
[browser-demo.md](browser-demo.md#vvc-2026-11-10-web-vvc).

**Touched in nc-vvc (for Astra and the encoder agents): `decoder.rs` only**, API exposure:
- `Decoder::decode_shown` / `shown` (as the other codecs, a5248940 / 532d6e21): the shown
  picture is the decoder's own `reference` through the SPS conformance window, valid until the
  next decode; a failed decode shows nothing (`shown` flag). `decode` and `push_nal` copy it out
  (`output`), replacing the old `crop`.
- Picture recycling: a replaced reference goes to a `PictureRecycler` and `decode_slice` takes
  its next reconstruction from it (`Picture::new` before), so P pictures reuse the picture
  before last with stale samples. Safe because every coded sample is reconstructed before it
  is read and borders are extended before use; checked by the new
  `roundtrip::shown_pictures_equal_decoded_ones` (66x34, key every 6), the 7 ignored
  conformance tests (VVdeC + FFmpeg) and the 12 parity streams below.
- The general (non-canonical) path's `decode_general` result is dropped with `.map(drop)`:
  it still always fails before reconstruction. When it produces a picture, route it into
  `reference` / `shown` like the canonical path does.

## vvc-quality3 (2026-11-11 early morning): intra sub-partitions (ISP)

Worktree `~/nanocodec-data/worktrees/vvc-quality3`, target
`targets/vvc-quality3`, frozen binaries and logs in
`~/nanocodec-data/work/vvc-quality3/` (`bins/`, `*.log`; `tools/rt.sh BIN
CLIP W H FRAMES ARGS`: encode, then recon / ours / VVdeC / FFmpeg md5;
`tools/cost.py`, `tools/screen.sh`; Jetson `work/vvc-quality3/timing.sh`).

- **What** (`vvc.isp`, default 0; `isp.rs`, nc-dsp `vvc_isp_predict`):
  `sps_isp_enabled_flag` 1; 16x16 and 32x32 intra CUs may code luma as four
  strips (`intra_subpartitions_split_flag` 0) or columns, each predicted in
  the CU's direction from the one before (§8.4.5.1). References: the CU's
  own unfiltered ones for the first; later ones read the previous
  sub-partition's last row/column, repeated past the CU, and the CU's other
  edge from their offset (VVdeC `initIntraPatternChTypeISP`). The new scalar
  predictor does rectangular planar/DC/PDPC, the cubic filter for every
  fractional direction and no reference smoothing; ISP CUs are square, so
  no wide-angle remapping. Syntax: ISP flags before the MPM flag, the
  planar flag's context 0, `tu_y_coded_flag` contexts 2 + previous flag,
  the last flag inferred when no earlier one is set (so a CU whose
  sub-partitions all quantise to zero, e.g. after the trellis, falls back
  to the whole CU), chroma flags and residuals with the last TU. 8x8 CUs
  signal the flag but never split (2-wide transforms; MIN_PART_LOG2).
- **Deblocking**: the grid records a 16x16 ISP CU whole with its
  sub-partition transform size; `filter.rs` filters the edges between
  4-sample sub-partitions itself (luma only, intra strength), and any edge
  beside a transform block 4 across takes the one-sample weak filter
  (`nc_dsp::vvc_deblock_luma` at reach [1, 1], §8.8.3.3: no strong, no p1/q1);
  edges between sub-partitions carry no chroma edge.
- **Our decoder (for Astra)**: `decoder.rs` accepts `sps_isp_enabled_flag`
  (SPS compared both ways), `decoder_syntax::isp_units`,
  `SliceDecoder::reconstruct_isp`; rejects ISP on CUs other than 16x16 /
  32x32. The general decoder (`decoder_blocks/`) still rejects ISP streams;
  `intra::mode` gained an `isp` argument (false there).
- **Gates**: `cargo test -p nc-vvc --test conformance -- --ignored` (new
  `intra_sub_partitions_match_standard_decoders`), a temporary forced-ISP
  build over all 67 directions at CTU 32/64, QP 22/37/45, and CBR round
  trips (static/bodycam/crowd/lowlight 105/300 kbps): VVdeC + FFmpeg + ours
  match the reconstruction. Default streams byte-identical.
- **Search** (`backend::choose_isp`): after `intra::choose`, ISP in the best
  direction (`vvc.isp_modes` 2: also the runner-up), both splits, full RD
  (sub-partitions quantised and reconstructed in turn, no trellis, as
  `choose`), kept when cheaper than the whole CU plus its ISP flag.
  `vvc.isp_inter` (default 0) also searches P-picture intra CUs.
- **CPU**: x86 tune cost (COST_CLIPS, intra period 300), key only: +0.64%
  (key +26.6%, P -0.2%); with `vvc.isp_inter` 1: +11.0% (P +10.6%: the
  rectangular transforms are scalar or square-embedded, see below). Jetson
  user time (CBR 300, 150 f, crowd / bodycam): key only +0.3% / +0.2%
  (noise level), `isp_inter` +9.4% / +10.2%. 32x32 only (first version):
  key +10%, quality about half.
- **Quality** (staged J_real TRAIN, k 0.1): 32x32 only: proxy-4 -0.5%,
  proxy-6 -0.2% (static -0.5%). 16 and 32, key only (`bins/isp5`):
  proxy-4 -0.7%, proxy-6 -0.4% (static_cam22 -1.1/-1.3%, crowd -0.3/-0.6,
  bodycam worst-1% Y -6.7%), TRAIN **BETTER, J_real -0.5%** (full -0.4%,
  low -0.7%; PSNR-YUV -0.3, NEG -0.5, MS-SSIM -0.4, worst-1% Y -0.5;
  static -1.7% / -2.6%, static_otw_homes432 -2.9% / -4.3%, lowlight
  -0.5%, texture +0.1%), 7/18 clips worse on J full (all within +0.3%),
  no guard, periodic-key pulse within noise. VAL (`isp5-val.log`, 11
  natural clips, full gate): **BETTER, J_real -0.3%** (full -0.3%, low
  -0.4%; static -1.5% / -1.7%, crowd -0.4%, lowlight -0.3%, bodycam -0.2%,
  pan +0.9% / +0.8%; worst-1% NEG -1.1%), no guard, periodic-key pulse
  +0.03 dB. Long GOP (`longgop-isp5.log`, 900 f, one key, CBR 300, Y by
  thirds): pan_bdd 33.02/28.12/31.35 vs 33.04/28.13/31.36, chirla
  36.81/38.46/37.93 vs 36.98/38.50/37.97 (its key is cheaper and a
  little softer; the gap closes, no drift). **Adopted in Default**
  (`DEFAULT_PARAMS` `vvc.isp` 1; VVC Fast keeps 0, not screened at k 0.6).
- Where ISP wins (diagnostic, one key at CBR 300): 15-20% of the tried
  16/32 CUs (static_cam22 302 of 1497, horizontal and vertical alike;
  homes432 mostly horizontal), saving 2-4% of those CUs' RD cost.
- **`vvc.isp_inter` 1** (P-picture intra CUs too), quality only vs the
  adopted key-only ISP (`isp5i-q.log`): proxy-4 J_real -0.9% AMBIGUOUS,
  proxy-6 +0.1% (full +0.0%, low +0.2%): nothing for +10% CPU; stopped.
  `vvc.isp_modes` 2 (also the runner-up direction) is implemented, not
  screened.
- **Next** (ISP): 8x8 CUs (2-sample sub-partitions predicted 4 wide,
  §8.4.5.1 `predRegDiffFromTB`; 27% of static_cam22's key area is 8x8),
  implicit MTS for ISP (DST-7 needs `sps_mts_enabled_flag` and its
  transforms), a faster rectangular transform (SIMD) for cheaper P intra.
- **Dependent quantisation** (`vvc.dep_quant`, default 0; `dep_quant.rs`,
  7297a54c): the §7.3.11.11 state machine in `coeff::walk` (state sets of
  `sig_coeff_flag` contexts, `ZeroPos`, no sign hiding), reconstruction at
  2k / 2k − sgn(k) scaled at QP + 1 (`recon::add_dependent`,
  `VvcQuantizer::rect_dependent`), `sps_dep_quant_enabled_flag` (the slice
  header's bit is `sh_dep_quant_used_flag` instead of the sign hiding
  flag, same value). Encoder: a four-state Viterbi over the reverse scan
  that also chooses the last position, candidates zero and the two levels
  around each quantiser's value, rate from the nearest Q0 levels' template
  (no per-survivor template, no group flags, no bin budget); λ multiples
  `vvc.dep_quant_lambda_scale` / `_chroma_scale` (0.25) / `_key_scale`
  (0.5). Our decoder decodes it (for Astra: `decoder.rs` SPS search over
  the tool flags, `Contexts::with_dependent_quantization`); VVdeC + FFmpeg +
  ours bit-exact (`dependent_quantization_matches_standard_decoders`, QP
  12/27/42, CTU 32/64). **Not adopted**: probes (60 f, CBR 300, YUV PSNR
  at the achieved rate) static_cam22 +0.05 dB at -2% rate with chroma
  scale 0 (luma +0.07), crowd_mot17_09 -0.24 dB (chroma -0.3, luma -0.2);
  x86 tune cost +107% (P +111%: a Viterbi per coded block, and at fixed QP
  36 many more nonzero levels). Next, if picked up: the exact rate model
  (each survivor's own template, as `VVenC` `DepQuant`'s per-state context
  tracking), the mode decision's estimates at the dependent quantiser, and
  a cheap path for blocks the plain quantiser codes with one or two levels.
- **Board at 025a6184** (VAL natural vs HEVC Default, page
  `reports/realboard-2026-11-10-0732.md`): **J_real about -4.6%** (full
  -4.2, low -5.0; PSNR-YUV -3.5, NEG -6.4, MS-SSIM -2.8, VMAF v1 -6.1;
  worst-1% Y -9.3, NEG -8.1); pan -10.8/-11.2, crowd -6.0/-7.1, static
  -2.8/-4.2 (was -1.8/-2.4), bodycam -2.1/-2.0, lowlight +0.6/-0.7
  (lowlight MS-SSIM +4.8%, PSNR-YUV +1.4% still the weakest terms). Was
  -4.3% at 87ae906c.
- **Tried**: the rectangular inverse DCT as a separable scalar product
  instead of the zero-padded square (exact, fewer multiplies) cost more x86
  instructions than the AVX2 square kernels: dropped. A SIMD rectangular
  inverse/forward DCT is what would make `vvc.isp_inter` (and MTT) cheap.

## VVC Fast (2026-11-10 night): P-frame intra outside intra-dense pictures, VVC Fast

Worktree `~/nanocodec-data/worktrees/vvc-fast`, frozen binaries and logs in
`~/nanocodec-data/work/vvc-fast/` (`bins/`, `logs/`), tools in
`work/vvc-fast/tools/` (`perframe.py` per-frame PSNR-Y / NEG / bits of two
configurations on a clip's CBR ladder; `diagsum.py` / `diagrule.py` read the
P-intra diagnostic log described below; `costbatch.py` tune instruction cost
of many configurations; `levers.sh` proxy-4 quality of single levers;
`longgop.sh`). Jetson: `work/vvc-fast/timing.sh` (user time, CBR 300, 150 f)
and jperf wrappers in `work/vvc-fast/w/`.

**Why `vvc.coarse_inter_intra` failed on bodycam_antare_0815.** Per frame
(150 f, CBR 105/211/422): the worst P frames are f54-f59 (worst-1% NEG at 105
kbps 11.15 -> 8.22, f56 NEG 16.98 -> 8.22 with Y only -0.4 dB). A temporary
diagnostic (never committed: `NC_DIAG` printed, for each P-frame intra CU, the
ranked, the core+MPM and the exhaustive choice and their RD costs) showed that
the coarse set's RD cost is 3.7-5.7% above the ranked search's on every CU
size alike (16: 3.7/5.1%, 32: 4.1/5.7%; it picks another mode on only 10-15%
of CUs, so those lose ~35%), and that the frames that lose are coded mostly
intra: f47 84%, f48 92%, f53-f55 75-99%, f58 62% of the picture (fast motion
defeats the motion search). On crowd_mot17_09 and bodycam_bc1 (300 kbps) the
per-CU loss is similar (3.7% / 2.1%) but no P picture is more than ~10-20%
intra, so the intra CUs carry little of each frame. No CU-size or neighbour
rule separates them (keeping 16x16 or intra-neighbour CUs ranked keeps 50-80%
of the work on crowd/bc1); the picture's intra share does.

**Landed: the intra-dense gate** (`nc-vvc/src/inter_intra.rs`,
`vvc.coarse_intra_dense_share` 0.3): a P-frame intra CU uses the cheap search
unless the intra CUs so far cover more than 30% of the CTUs coded so far (at
least one CTU row) or covered more than 30% of the previous P picture; then
the ranked search. On antare the worst frames get the ranked search on 92-100%
of their intra area; on crowd/bc1 it fires on ~1% / ~4% of the intra area,
and on the COST_CLIPS not at all (x86 cost identical to the ungated lever).
With it, **`vvc.coarse_inter_intra` is on by default**:
- first base b0cb1e27, staged TRAIN J_real, k 0.1 (`logs/screen-dense30.log`): proxy-4 J_real
  +0.5% AMBIGUOUS, proxy-6 -0.5% AMBIGUOUS (antare worst-1% NEG +4.3%, was
  +14.7%; class-balanced +1.0), TRAIN **BETTER, J_real -0.4%** (full +0.1 /
  low -0.1; PSNR-YUV -0.0, NEG +0.1, MS-SSIM +0.1, worst-1% Y +0.2, NEG +0.1;
  x86 dCPU -4.0% only), no guard, periodic-key pulse +0.02 dB;
- VAL (`logs/screen-dense30-val.log`): val-proxy-5 AMBIGUOUS, all 11 natural
  clips **BETTER, J_real -0.6%** (full +0.1 / low +0.1, dCPU -6.8%
  weighted), no guard;
- long GOP (single key, full gate: VVdeC + FFmpeg + ours, Y by thirds):
  pan_bdd 900 f 32.94/28.06/31.27 vs 32.93/28.09/31.28, chirla 900 f
  36.53/38.32/37.65 vs 36.58/38.26/37.62, antare 250 f at 105 kbps
  34.41/33.71/31.72 vs 34.41/33.78/31.73: no drift;
- **re-screened on the jointly tuned Default (7acc741f)**, binary
  `bins/c3` vs the same with `vvc.coarse_inter_intra=0`
  (`logs/screen-c3.log`): proxy-4 +0.1% / proxy-6 -0.8% AMBIGUOUS (antare
  worst-1% NEG +2.3%), TRAIN **BETTER, J_real -0.5%** (full +0.2 / low
  +0.1, worst-1% Y +0.2, NEG +0.4), no guard, pulse +0.02 dB; x86 tune
  cost -3.8%, Jetson user time crowd 4.19 -> 3.85 s, bodycam 5.13 -> 4.66
  s: **VVC/HEVC Default 1.86x / 1.76x -> 1.71x / 1.60x** (HEVC 2.26 /
  2.91 s). VAL on this base (`logs/screen-c3-val.log`): val-proxy-5
  -0.7% AMBIGUOUS, all 11 natural clips **BETTER, J_real -0.6%** (full +0.2
  / low +0.1), no guard. Long GOP (`logs/longgop-c3.log`, full gate):
  pan_bdd 33.00/28.09/31.37 vs 33.00/28.09/31.36, chirla 36.43/38.21/37.55
  vs 36.38/38.17/37.58, antare 34.52/33.84/31.73 vs 34.50/33.79/31.72;
- CPU (first base b0cb1e27): x86 tune cost -3.95% (P -4.1%); Jetson jperf 40 f cycles -8.3% /
  -6.4% (crowd / bc1); Jetson user time 150 f CBR 300: crowd 4.14 -> 3.79 s,
  bodycam 5.14 -> 4.58 s, so **VVC/HEVC Default 1.83x / 1.77x -> 1.68x /
  1.58x**.

### VVC Fast (`presets/vvc/fast.toml`)

Registered in the CLI (`--codec vvc --preset fast`), the J_real board
(`rows.py`: row VVC Fast vs `nanocodec-hevc@fast`) and the BD-vs-speed
chart. The browser build embeds the same file as its VVC Fast (web-vvc,
2026-11-10).

New Fast levers (landed, default off): `vvc.inter_intra_dc_only` (HEVC
Fast's DC-only P intra, under the intra-dense gate) and
`vvc.sao_skip_unchanged` (ee49edaa).

Single levers vs Default (`logs/lev-*.log`: proxy-4 clips, 60 f, not
staged, k 0.6, no dCPU) and their CPU (Jetson jperf 40 f cycles, crowd /
bc1; x86 tune cost per frame):

| Lever | J full / low | Jetson | x86 | Fast |
|---|---|---|---|---|
| `vvc.inter_intra_dc_only` 1 | -0.2 / -0.7 | -21% / -18% | -10.6% (vs old Default) | yes |
| `vvc.sao_skip_unchanged` 1 | -0.4 / -1.0 | (user time -4.4% / -1.0%) | -1.4% | yes |
| `vvc.fast_forward` 1 | -0.2 / -0.2 | -3.9% / -3.7% | -1.7% | yes |
| `vvc.pre_transform_zero_scale` 2 | -0.3 / -0.7 | -3.8% / -2.3% | -1.4% | yes |
| `vvc.rd_candidates` 4 (key) | -0.5 / -0.8 | -2.2% / -1.1% | key -12% | yes |
| `vvc.chroma_search` 0 | -0.1 / -0.3 | -5.6% / -3.4% | -1.5% (key -8%) | yes |
| `decision.codec_subpel_seed_lambdas` 0.05 | +0.0 / -0.2 | -0.8% / -0.4% | -0.5% | yes |
| `decision.refine_cheap_vector` 0 | -0.0 / -0.7 | -2.8% / -2.7% | -5.1% | no: with bias, pan guard |
| HEVC Fast's sub-pel biases 1.1 | +0.3 / -0.4 (pan_jaad_0117 +1.3) | -1.2% / -1.5% | -2.0% | no: with rcv0, pan guard |
| `vvc.angular_candidates` 1, step 8 (key) | +0.5 / +0.4 | -3.2% / -2.0% | key -12% | no |
| `planner.depth_removal_min_quantizer` 0 | **+4.4 / +1.4**, crowd/pan guards | -0.9% / -1.8% | -5.4% | no |
| `planner.intra_min_log2` 4 (on FC) | **+3.9 / +3.4**, static +10.9 | | key -19% | no |
| `decision.codec_fullpel_probe` 0, `subpel_quarter_needs_half_move` 1 | | +0.5% / +1.9%, 0% | | no CPU gain on ARM |

Bundles (staged J_real TRAIN, k 0.6, vs Default on `bins/c5`):
- the old-base F1 (all of the above incl. depth removal 0): proxy-4 quality
  +9.4%, WORSE (class guards): depth removal 0 was the culprit;
- FC (Fast levers incl. rcv0 + biases): proxy-4 BETTER (quality +2.1%),
  proxy-6 pan quality +4.2% (pan_jaad_0223 +5.8%, guard): stopped;
- **FD = the preset** (no rcv0 / biases; `logs/screen-FD-all.log`, every
  stage): proxy-4 BETTER, proxy-6 BETTER (quality +1.1%), TRAIN **BETTER,
  J_real -15.4%** (quality full +0.8% / low +0.9%; PSNR-YUV +1.3, NEG +0.4,
  MS-SSIM +0.7, worst-1% Y +0.6, NEG +0.3; worst class crowd +1.6 / +2.0),
  no guard, periodic-key pulse -0.03 dB; dCPU -27% weighted. VAL
  (`logs/screen-FD-val.log`): val-proxy-5 **BETTER, J_real -14.5%**
  (quality full +1.0% / low +1.3%, worst-1% Y +1.6%, NEG -0.9%), no guard,
  pulse +0.03 dB. Long GOP (`logs/longgop-FD.log`, full gate, Y by thirds,
  Fast vs Default): pan_bdd 32.95/28.05/31.34 vs 33.00/28.09/31.37, chirla
  36.37/38.29/37.74 vs 36.43/38.21/37.55, antare 34.49/33.75/31.66 vs
  34.52/33.84/31.73: no drift.
- **Board row** (d0dc83ab, VAL natural 150 f, full gate, page
  `reports/realboard-2026-11-10-0407.md`): VVC Fast vs HEVC Fast **J_real
  about -9.0%** (quality full -8.8% / low -9.1%; PSNR-YUV -8.4, NEG -11.2,
  MS-SSIM -7.0, worst-1% Y -15.3, NEG -13.9; bodycam -4.3 / crowd -9.9 /
  lowlight -10.1 / pan -13.8 / static -6.0), 1/11 clips worse on J-full,
  flicker -0.02 dB, periodic-key pulse -0.36 dB balanced (3/5 worse,
  crowd +0.36). So VVC Fast beats HEVC Fast in every class, at ~1.8x its
  CPU.
- **Second Fast round** (coordinator: refinement off, SAO class reuse,
  deblocking; the key-frame search went to the engine-partition agent).
  Both on top of VVC Fast, staged TRAIN at k 0.6 (`logs/screen-rcv0.log`,
  `logs/screen-sao4.log`):
  - `decision.refine_cheap_vector` 0: proxy-6 **BETTER**, J_real -1.5% at
    dCPU -3.5% (quality +0.6% / +0.6%; pan +1.7%, pan_jaad_0223 +2.7%),
    pulse -0.01 dB; Jetson jperf 40 f cycles -4.3% / -5.0%. So the
    biases, not the refinement, lost pan in FC.
  - **`vvc.sao_search_interval`** (new, 32a4c639; default 1, exact): HEVC's
    class reuse. Between search pictures (key and every Nth P by POC) each
    CTU gathers statistics only for its reused luma/chroma class (3 of 12
    statistics calls) and re-derives offsets; merges only within those
    classes; classes committed in `commit_frame`; all-skip CTUs keep their
    last classes. Interval 4 on VVC Fast: proxy-6 **BETTER**, J_real -2.0%
    (quality +0.2% / -0.1%), pulse -0.00 dB; x86 -3.5%, Jetson cycles
    -3.0% / -4.2%.
  - Both together (F2) vs VVC Fast: Jetson user time 150 f CBR 300 crowd
    2.92 -> 2.69 s, bodycam 3.60 -> 3.26 s (VVC Fast itself is slower on
    this head than at d0dc83ab: 2.81 / 3.46 s); **1.71x / 1.51x HEVC Fast**
    (1.57 / 2.16 s); x86 150 f callgrind 11.89 / 14.76 G vs VVC Fast
    13.06 / 16.81 G, **1.87x / 1.68x HEVC Fast** (6.37 / 8.81 G). Weighted
    2:1 about **1.66x** (was 1.79x). VAL (`logs/screen-F2-val.log`, all
    natural clips): **BETTER, J_real -4.3%** (quality full +1.0% / low
    +0.5%, worst class bodycam +1.8%), no guard, pulse +0.02 dB. Long GOP
    (`logs/longgop-F2.log`, full gate, Y by thirds, F2 vs VVC Fast):
    pan_bdd 32.87/28.01/31.24 vs 32.95/28.05/31.34, chirla
    36.42/38.13/37.68 vs 36.37/38.29/37.74, antare 34.47/33.73/31.64 vs
    34.49/33.75/31.66: no drift. **Both are in VVC Fast now.**
- **Deblocking, where the 9.7M goes** (x86 VVC Fast crowd 300 kbps, one P
  frame, `cg/fast`): `filter::apply` self 3.5M (the TU walk,
  `deblocking_edge` lookups and the chroma gather/store), 4068 luma calls
  of `vvc_deblock_luma_edge` at ~1400 instructions per 8-line edge (5.7M,
  with `decide` 0.4M: the loads/transposes of p7..q7 when either side is
  long, six lane terms stored to arrays, and blends), 5508 chroma calls
  (1.8M). Ideas, none landed: chroma in place like luma (the
  gather/store is most of the 3.5M self), decide from lines 0 and 3 before
  loading the other six lines (most edges at Fast QPs filter nothing: the
  kernel already returns early, but after the full load/transposes), and
  the per-index `checked_add_signed` bounds checks in `inplace::index`
  (one up-front range check would do). Each is an nc-dsp kernel change
  with checkasm and Jetson confirmation.
- **Deblocking candidates, measured** (coordinator's three):
  - one up-front bounds check in the in-place luma edge (`inplace::
    checked_origin`; indices from the first line's p7 by plain arithmetic
    instead of a `checked_add_signed` + `expect` per load/store): exact
    (checkasm AVX2 + NEON, 24/24 identity), x86 luma edge -8.7%; Jetson
    jperf 40 f VVC Fast instructions -0.68% / -0.87%, cycles -0.29% /
    -0.79%; Default -0.40% / -0.54% instructions. Landed.
  - an early decision from lines 0/3 before the full load: **not worth
    it**. A diagnostic count (150 f, CBR 300, crowd / bodycam, Default and
    Fast) found only 2-3% of luma edge calls where both segments filter
    nothing (e.g. VVC Fast crowd 14.5k of 500k calls); 60-80% take the long
    filter. Skipping the load for them saves at most ~0.1%.
  - chroma in place: line-level profile (`CARGO_PROFILE_RELEASE_DEBUG=
    line-tables-only`, 12 f crowd VVC Fast): the gather/store in
    `filter.rs` is only ~0.5M per frame; the chroma kernel itself ~1.9M per
    frame (81.5k calls of 2 lines at ~285 instructions). An in-place kernel
    of all 4 chroma lines of an edge on lanes (one call instead of two, no
    gather) might save ~1-1.5M per P frame (~1.5%). Not done.
  - The luma kernel (~1400 instructions per 8-line edge, most edges long)
    is now the bulk: the long filter's 16-position transposes and blends.
- Next for VVC Fast: the engine-partition agent's key-frame levers
  (de6f1841, default 0; "Key-frame CPU"): `vvc.rd_proxy_margin` 200 +
  `planner.intra_flat_stop` 4 (key BD-YUV +0.23%, key instructions -12.4%)
  or margin 200 + `vvc.angular_candidates` 2 (+0.35% / -14.6%). Keys are
  ~8% of a 150-frame Fast encode, so expect ~-1% CPU; screen on top of
  VVC Fast at k 0.6 (TRAIN staged, then VAL, long GOP). Not screened yet.
  Measured on VVC Fast (engine-partition agent, x86, QP 36, 720p): Fast
  already has `rd_candidates` 4, so margin 200 + flat-stop 4 cuts a key by
  only 6.6% (crowd) / 3.7% (pan): about -0.3% of a 150-frame encode, at
  key-only BD-YUV +0.15% (30 TRAIN clips, Fast as anchor). The stronger
  flat-stop 6 + margin 100 + `angular_candidates` 2: key -18.5% / -12.2%,
  about -0.9% of the encode, at key BD-YUV +0.59%. At k 0.6 both come out
  about neutral (Default's VAL turned key BD +0.23% into J_real +0.2%), so
  they were not screened; better to spend the time on the P frames.
- MTT (engine-partition agent, edf8f325) is parked: its scalar rectangular
  forward DCT (`codec_txfm/vvc_forward.rs`, plus a 4 KB zero fill per
  call) is most of `vvc.mtt` 1's +16-26%.

CPU, rate-matched (CBR 300 kbps, 150 f, crowd_mot17_09 / bodycam_bc1):

| | Jetson user s | x86 callgrind G | vs HEVC Fast (Jetson / x86) |
|---|---|---|---|
| HEVC Fast | 1.56 / 2.16 | 6.37 / 8.81 | 1 |
| HEVC Default | 2.26 / 2.91 | 9.87 / 12.85 | |
| VVC Default (c5) | 3.85 / 4.62 | 17.95 / 22.40 | 2.47x / 2.14x; 2.82x / 2.54x |
| **VVC Fast (FD)** | **2.81 / 3.46** | **13.05 / 16.78** | **1.80x / 1.60x; 2.05x / 1.91x** |
| FC (+ rcv0, biases; pan guard) | 2.58 / 3.14 | 11.96 / 15.17 | 1.66x / 1.45x; 1.88x / 1.72x |

Weighted 2:1, VVC Fast is **~1.79x HEVC Fast** (target 1.3x) and VVC
Default ~2.5x; Default/Fast 1.37x (Jetson) / 1.36x (x86). The parameter
levers stop here. Where a Fast P frame still differs from HEVC Fast's (x86,
crowd 300 kbps, per P frame, F1 bundle 75M vs HEVC Fast 45M): deblocking
`filter::apply` 9.7M vs ~2.2M, SAO statistics 9.2M vs ~2.6M (HEVC also
reuses SAO classes between search frames), quantise/store/add 20M vs ~15M,
CABAC replay `end_frame` 3.7M vs 1.8M; key frames 1.35G vs 0.33G (VVC's
angular search and transform planner; `planner.intra_min_log2` 4 and
`vvc.angular_candidates` 1 lose quality on static). The 1.3x needs
structural work: a cheaper deblocking pass (chroma in place, decisions
shared across the 4-line segments), SAO class reuse as a Fast lever (it
cost static_cam22 3.1% in Default), and a cheaper key-frame search.


## vvc-cpu3 (2026-11-09/10 night): exact CPU cuts at CTU 64

Worktree `~/nanocodec-data/worktrees/vvc-cpu3`, target `targets/vvc-cpu3`,
logs and per-frame profiles `work/vvc/cpu3/`. Tools in `work/vvc/tools/`:
`ident.sh A B [frames]` (byte identity, 6 clips x CBR 300 / QP 37 intra 8 x
CTU 32/64; `EXTRA="--param ..."`, `CODEC=hevc`), `cg.sh` with `CG_DUMP=1`
(one callgrind dump per frame) and `pframe.sh PREFIX.cg FIRST LAST [self]`
(mean per-frame profile; dump 1 = key, 2..11 = P). Jetson: instruction and
cycle counts with `tools/dev/jperf.py` (copied to `~/nanocodec-data/work/jperf.py`
there), 40 f CBR 300, under `jetson-timed.sh`.

Landed (all exact: streams byte-identical, trellis on and off, VVdeC +
FFmpeg + ours conformance):

| Commit | Change | Crowd x86 P / key |
|---|---|---|
| dfd837af | quantiser scratch owned by the backend (`recon::QuantScratch`), no zeroed stack arrays / Vec per TU | P -1.4% |
| 6f258f43 | exact forward skips proven-zero column groups (`recon::EXACT_FORWARD`; trellis keeps the fully exact forward) | P -1.4%, key -1.6% |
| ac14ac98 | `Dsp::vvc_quantize_from`; all-zero blocks stop at the nonzero count | P -1.9% (with 2d01049d), Jetson -0.8% cycles |
| 2d01049d | intra reference availability once per grid cell | key -1.1% |
| f583db47 | in-place luma deblocking loads/stores p3..q3 only between short sides | Jetson -0.3..-0.4% cycles |
| c22385da | coefficient walk on a padded level grid (`coeff::Levels`), last position from the last coded group, inverse scan table, `coeff::emit` without collecting levels | P -2.3%, key -6.2% (Jetson with f583db47: -2.6% / -2.9% cycles) |
| 1111d807 | intra references built per availability run, filtered edges only where used | P -2.0%, key -8.6% |

Crowd x86 per frame now P 125.5M / key 1428M (HEVC Default: 67M / 480M).

Jetson VVC/HEVC (vvc-timing.sh, user time): at 5a5beb59 (CTU 64 default)
crowd 4.45 / 2.28 = **1.95x**, bodycam 5.93 / 2.93 = **2.02x**; at c22385da
crowd 4.31 / 2.25 = **1.92x**, bodycam 5.74 / 2.90 = **1.98x**; at 1111d807
(also others' landings since; VVC streams changed, 195.2 / 196.4 kB)
crowd 4.17 / 2.27 = **1.84x**, bodycam 5.17 / 2.93 = **1.77x**.

Tried and dropped:

- Fused 4-class SAO statistics kernel (`vvc-cpu3-sao-fused` branch, generic
  lanes + NEON byte kernel, exact): at CTU 64 x86 SAO stats 9.2M -> 8.4M but
  Jetson -0.25% instructions, +0.04% cycles (32 accumulators spill). Not
  landed. Fusing boundary CTBs too was worse on x86.
- Approximate P-frame intra levers, dCPU (tune cost, 3 clips) at CTU 64:
  `vvc.coarse_inter_intra` 1 -3.7%, `vvc.inter_rd_candidates` 4 -2.3%,
  `vvc.inter_angular_candidates` 2 -1.3%, `vvc.inter_angular_step` 8 -0.4%,
  `vvc.fast_forward` 1 -1.4%, `vvc.pre_transform_zero_scale` 2 -1.5%. At
  k 0.1 each buys at most ~0.4% J; none screened (Fast-preset material).

**P-frame intra at HEVC Default's breadth** (coordinator, 2026-11-10;
`vvc.coarse_inter_intra` 1: core modes + MPMs, no proxy sweep): dCPU x86
tune cost -3.7% (P -3.9%), Jetson jperf 40 f -8.6% / -6.5% cycles (crowd /
bodycam). Staged TRAIN screen at k 0.1 on 10483fac (`cpu3/screen-coarse.log`):
proxy-4 J_real -0.5% AMBIGUOUS; proxy-6 J_real -0.0% (full +0.3, low +0.4),
**WORSE: guard bd_worst_vmaf_neg +3.61 > +2.00**, all from
bodycam_antare_0815 (worst-1% NEG +14.7%, worst-1% Y +7.4%; J +1.3%),
the same clip that tripped it at CTU 32. Long GOP (900 f single key, 300
kbps, full gate, Y by thirds): pan_bdd 32.86/27.86/31.17 vs 32.88/27.87/31.19,
chirla 36.62/38.20/37.80 vs 36.60/38.11/37.63: no drift. Not adopted; a
Fast-preset lever. A Default variant would have to keep the sweep where
bodycam_antare's worst frames need it (its intra CUs in fast-motion P
frames), e.g. by CU size or by how strongly the engine preferred intra.

Where VVC still differs from HEVC per crowd P frame (x86, before the last
commit): P-frame intra search ~29M (proxy sweep ~12M, full RD ~14M, chroma
~4M; HEVC Default uses core+MPM only), SAO statistics 9M vs ~5M (HEVC reuses
classes every 4th frame), deblocking 9.6M vs ~3M, engine decision 26M vs
20M, inter forward transforms (HEVC Default uses staged rows and zero scale
2). Key frame: angular predictions ~270M self, coefficient pricing ~140M,
recon add/inverse ~100M.

Next (exact): intra prediction straight into the reconstruction (no Vec
per TU, no row copies in `recon::store`; backend.rs); the key planner's
`intra_leaf_cost` (16k calls) reuses source references across its DC leaf
costs; chroma deblocking in place. The 1.3x target needs Fast-type levers
or structural changes (P-frame intra search shape), not exact cuts.
## vvc-quality2 (2026-11-10 night): trellis in Default

Worktree `~/nanocodec-data/worktrees/vvc-quality2`, target
`targets/vvc-quality2`, frozen binaries `targets/vvc-q2-*`, logs and tools
in `work/vvc-quality2/` (`tools/probe.py` now takes `NEG=1` for VMAF NEG /
MS-SSIM / VMAF v1 and prints frames 1-3 with `SPLIT=1`;
`tools/pdiff_self.py A.cg B.cg FIRST LAST` diffs per-frame callgrind dumps
by self cost; Jetson `work/vvc-quality2/timing.sh` = VVC Fast's).

- **Diagnosis of the losing classes** (board a717f2a1: static, lowlight,
  bodycam). The VAL losers were static_london_bus (+12%), bodycam_airport
  (+8%), static_otw_homes390 (+5%, NEG +13%), lowlight_pp22_049 / bdd_00ce95b0
  (+4/+3%, MS-SSIM +5/+10%). Key frames are only 6-10% of the bits. Intra
  alone is at parity with HEVC Default (luma equal, YUV -0.1..-0.2 dB at
  matched rate): VVC's intra tools give no advantage yet (no intra MTT, ISP,
  MTS). The P-frame gap at equal luma PSNR was VMAF NEG / detail, and it
  was HEVC Default's trellis: on homes390 at 300 kbps NEG 71.9 vs HEVC 73.7,
  VVC with `quant.trellis=1` 73.9 (SAO off +0.7, CTU 32 +0.8, λ / shave /
  rounding no help). With the trellis the VAL losers are at HEVC parity
  except chroma (U/V 0.3-0.8 dB lower) and london_bus luma.
- **Trellis speed-ups** (27f631a9, exact: VVC trellis on/off, HEVC and AV1
  streams byte-identical): per-size `Place` tables (Decided cell, diagonal)
  instead of dividing by the side per position, a fused forced-zero step
  (`CoeffRateModel::zero_step`, shared trait default unchanged for the other
  codecs), last position from the coded groups. Crowd QP 36 P frame: trellis
  34.2M -> 24.7M; tune cost of the trellis +30.9% -> +23.0%. The rest is
  spread over enter/code_level/record (~100 instructions per position);
  2x more would need a different search.
- **CPU of the trellis**: host tune cost (QP 36) +23.0% (P +23.6%); static
  P frames +51% there (noisy QP 36), but at real-use rates far less: Jetson
  user time CBR 300 150 f crowd +6.4%, bodycam +8.0%. dCPU for J_real
  weighted 2:1 Jetson:host = +12.5%.
- **Adopted: `quant.trellis` 1, chroma 0, `vvc.trellis_key_lambda_scale`
  0.5** (new param: further λ multiple on key pictures). Staged TRAIN k 0.1,
  dCPU +12.5: proxy-6 BETTER, J_real -3.0% (full -4.3 / low -4.3; NEG -5.2,
  worst-1% Y -0.9, NEG -1.5), 0/6 clips worse, periodic pulse +0.12 dB.
  VAL (11 clips): BETTER, J_real -2.4% (full -3.7 / low -3.6; PSNR-YUV -3.4,
  NEG -5.0, MS-SSIM -2.8, worst-1% Y -1.1, NEG -3.6; static -6.4/-6.1,
  bodycam -3.7/-3.7, lowlight -3.0/-2.9), 0/11 worse on J full, no guard,
  periodic pulse -0.04 dB. Long GOP (900 f, one key, 300 kbps, Y by thirds): pan_bdd
  +0.04/+0.04/-0.01 dB, chirla +0.55/+0.29/+0.36 dB: no drift.
  Variants: key λ 1 (the HEVC setting): TRAIN quality -2.35% (J_real +0.7%
  at the old +30.9% host cost), VAL proxy-5 worst-1% Y +2.6 (guard): a
  trellised key saves 5-15% of its bits at 0.2-0.4 dB less luma, rate
  control leaves that unspent, and frames 1-3 (copies of the key) become the
  worst frames. No key trellis: static_cam22 +6.2% J low at proxy-4 (the
  key's noise then costs every P frame). `vvc.trellis_min_levels` (trellis
  only blocks with >= 6 dead-zone levels; not landed): Jetson +4.3% but
  quality -0.8% only at proxy-4: cost is in the dense blocks.
- **Board at 87ae906c** (VAL natural vs HEVC Default, page
  `reports/realboard-2026-11-10-0446.md`): **J_real -4.3%** (full -3.9, low
  -4.6; PSNR-YUV -3.3, NEG -5.9, MS-SSIM -2.4, VMAF v1 -5.3; worst-1% Y
  -8.8, NEG -7.3; periodic pulse -0.16 dB); pan -10.7/-11.9, crowd
  -5.7/-6.7, static -1.8/-2.4, bodycam -1.9/-1.8, lowlight +0.7/-0.4
  (lowlight MS-SSIM +5.0%, PSNR-YUV +1.5% are the weakest terms). Was
  -0.75% at a717f2a1. Fast row: -9.0% vs HEVC Fast.
- **Not adopted**: chroma QP offset -2 on the trellis Default (proxy-6
  J_real 0.0%: PSNR-YUV -3.4%, NEG +1.7%, MS-SSIM +1.3%, again a trade);
  chroma trellis (`quant.trellis_chroma` 0.25, +0.5% cost: proxy-6 -0.1%,
  neutral). Lowlight MS-SSIM (+5% vs HEVC at the board) did not move with
  SAO luma off, CTU 32, planner λ 1-2, mode λ 1 or inter rounding 110
  (lowlight_bdd_00ce95b0, 300 kbps: VVC beats HEVC on Y / NEG / VMAF but
  MS-SSIM 0.9630 vs 0.9662): open.
- **Rectangular TBs** (05a83477): the trellis prices them too (MTT leaves);
  Default streams unchanged.
- **ALF** (coordinator, after the ALF-SIMD agent): +23.6% host P / +22..51%
  Jetson cycles for ~-2.9% quality: stays off in Default. Cheaper search
  knobs (a6fa4dd1, default off / unchanged): `vvc.alf_skip_unchanged`
  (all-skip P CTBs off, no classification or statistics) and
  `vvc.alf_stats_row_step`. On the trellis Default: `vvc.alf` 1 host +18.9%,
  Jetson user time CBR 300 +29% crowd / +22% bodycam; with skip host +15.1%,
  Jetson +14.6% / +16.3%; with skip and row step 4 host +12.1%. Staged
  J_real (k 0.1): skip, dCPU 15.1: proxy-4 quality -2.95%, proxy-6 -1.8%
  (J_real -0.3%); skip + row 4, dCPU 12.5: proxy-4 -2.45%, proxy-6 -1.25%
  (J_real 0.0%; Jetson +12.0% / +12.7%). At 150-frame real-use rates the
  fixed sets buy too little:
  not adopted. Signalled (APS) filters are what VVenC's -5.7% rests on.

Next steps: chroma on the VAL losers (U/V 0.3-0.8 dB under HEVC at equal
rate; the chroma QP offset -2 trade looks better now that the trellis frees
luma bits; a key-only slice chroma QP offset is another form), intra tools
for static (ISP oracle -8.4% static, MTS -2.4%; intra-slice MTT is the
engine-rect agent's), a cheaper ALF, DepQuant (-2.1% oracle; on top of the
trellis it replaces SDH), affine for bodycam (-8.5% oracle).

## Key-frame CPU (engine-partition agent, 2026-11-10 morning): levers, nothing adopted

Worktree `~/nanocodec-data/worktrees/vvc-key`, tools in
`~/nanocodec-data/work/vvc-key/` (`cg/cgk.sh`: callgrind of one key frame;
`kbd/kbd.py`: key-only BD, 30 TRAIN clips x 4 QPs, one intra frame each;
`scr.sh`, `pk.sh`). x86 instructions, one 720p key at QP 36: VVC Default
1.38G (crowd_pp22_027) / 1.92G (pan_jaad_0117); HEVC Default 0.92G; HEVC
Fast 0.30G. A P frame is ~0.14G (crowd), so a key costs ~10 P frames.

- **Where it goes** (crowd): direction search 50% (SATD shortlist with its
  ~30 predictions per leaf 18%, full RD of 7 directions per leaf 29%), key
  planner 36% (DC leaf cost, transform+quantise+price, at 64/32/16/8),
  chroma search 7%, `References::new` 6%.
- **Exact cuts: none worth having.** Coefficient-domain distortion
  instead of inverse transform+add in the planner and the direction RD
  (Parseval; within 1.5% from 8x8 up): -0.5% even with an integer
  accumulator (the inverse is not the cost). Reusing shortlist predictions
  in the RD: about 2% at most (horizontal modes are predicted transposed).
  Not landed.
- **Approximate levers** (key-only BD-YUV vs key instructions, crowd):
  `vvc.angular_step` 8: -3%; `vvc.angular_candidates` 2: +0.16% / -6.4%,
  1: +0.65% / -13%; `vvc.rd_candidates` 5: +0.19% / -7.2%, 3: +1.49% /
  -16%, 1: -24%; `planner.intra_min_log2` 4: +7.5% / -16%;
  `planner.intra_plan` 1 costs more (+20%). New this round (default 0):
  - `vvc.rd_proxy_margin` (‰): full RD only for shortlisted directions
    whose SATD proxy is within the margin of the cheapest. 200: +0.17% /
    -9.1% (pan -7.8%); 100: +0.63% / -13.4%. The best point per CPU.
  - `planner.intra_flat_stop` (λ per 8x8; removed 2026-12-03, never shipped): a key-plan node whose leaf is
    this cheap is not split further. 4: +0.03% / -3.4% (pan -1.5%); 6:
    +0.22% / -7.4%; 8: +0.45% / -9.4%.
  - Combined: margin 200 + flat-stop 4: +0.23% / -12.4%; margin 200 +
    `angular_candidates` 2: +0.35% / -14.6%.
- **Default screen: margin 200 + flat-stop 4, rejected.** dCPU of a real-use
  encode is only -0.6% (one key per 150 frames). TRAIN staged k 0.1:
  proxy-4 +0.1%, proxy-6 -0.1%, train BETTER -0.3%, periodic-key pulse
  +0.02 dB; VAL WORSE: J_real +0.2% (full +0.2%, low +0.4%), 9/11 clips
  worse. At k 0.1 a key cut pays only if it is nearly free: the key's
  share of a real-use encode is ~3-6%.
- **Next:** these are Fast-preset levers (k 0.6, short key periods, peak
  latency). For Default the key search needs faster kernels, not fewer
  decisions: the angular predictions of the SATD shortlist (`nc_dsp::vvc_intra`,
  ~0.3G) and the planner's quantise-and-price per node.

## Multi-type tree (engine-rect agent, 2026-11-10): `vvc.mtt`

Worktree `~/nanocodec-data/worktrees/engine-rect`, logs/scripts in
`~/nanocodec-data/work/engine-rect/` (`rt.sh`: one-clip round trip
recon/ours/VVdeC/FFmpeg md5; `cost.py`; `ident.sh`). Engine side:
`docs/handoff/engine.md` "Rectangular partitions".

- **What** (default `vvc.mtt` 0 = previous streams): 1 signals
  `sps_max_mtt_hierarchy_depth_inter_slice` 1 with
  `sps_log2_diff_max_bt_min_qt_inter_slice` = CTU − MinQt and
  `..._max_tt_...` 0 (`MaxTtSizeY` = `MinQtSizeY` rules ternary out); 2 also
  ternary up to the CTU. Intra slices keep MTT depth 0. One level only:
  shape leaves never split again (no `split_cu_flag`). Rectangular CUs are
  **inter only** (no wide-angle intra), at least 8 a side (no §7.3.11.4
  mode constraints arise), never across the picture edge (the encoder
  splits edge nodes by quadtree; `split_qt_flag` 1 is coded there when a
  boundary binary split is also allowed).
- **Syntax** (`coding_tree.rs`, shared by encoder and our decoder):
  allowed splits (§6.4.1-6.4.3, as Astra's `decoder_blocks/tree.rs`),
  `split_cu_flag` ctxSetIdx from the allowed-split count (so enabling MTT
  changes square nodes' contexts too, and 8x8 nodes now code
  `split_cu_flag` 0), `split_qt_flag`, `mtt_split_cu_vertical_flag`,
  `mtt_split_cu_binary_flag` contexts and VVdeC's I/P init tables.
  `Contexts::split` became `Contexts::tree`.
- **Residual**: rectangular TBs 4..32 a side: scans per (w, h)
  (`scan::rect_*`), `coeff::code_rect/emit_rect` (last-position prefix per
  axis), `VvcQuantizer::rect` (§8.7.3 rectNonTs scaling) and
  `Dsp::vvc_forward_dct` (encoder) / `vvc_inverse_dct` (existing, used for
  rectangles only). Implicit TU split of 64x32/32x64/64x16/16x64 into halves.
  The trellis covers rectangular TBs too (vvc-quality2: per-shape scan
  places, group grid, last-position prefix per axis; its rate model matches
  `coeff::code_rect` for all 16 shapes, unit test).
- **Motion grid**: cells keep the CU and TU rectangles: merge/AMVP
  neighbours at A1 (x−1, y+h−1), B1 (x+w−1, y−1), B0 (x+w, y−1), A0
  (x−1, y+h); split contexts read neighbour width/height and quadtree depth;
  deblocking edges at TU origins, filter lengths from the side across the
  edge.
- **Decoder changes (for Astra, own-stream fast path only):** `decoder.rs`
  parses the SPS inter MTT fields (`parse_partitioning`, only our
  `Partitioning::of_mode` configurations accepted) and walks the coding tree
  through `coding_tree::code` (`SliceDecoder::node`); rejects shapes across
  the edge, leaves below 8 and rectangular intra CUs.
  `decoder_syntax::block` takes the CU block. The general decoder
  (`decoder_blocks/`) is untouched.
- **Gates**: `cargo test -p nc-vvc --test conformance -- --ignored` passes
  (new `multi_type_tree_matches_standard_decoders`: mtt 1/2 x CTU 32/64,
  planned and random shapes, partial CTUs; VVdeC + FFmpeg + ours). `rt.sh`
  on crowd/pan 360p/720p and `debug.random_decisions` seeds: all match.
  Note: VVdeC writes garbage to `-o /dev/stdout`; use a file.

- **MinCbSizeY 8** whenever `vvc.mtt` > 0 (no 8x8 `split_cu_flag`, no
  ternary into 4-sample CUs); mode 0 keeps 4.
- **Screens (not adopted; default 0)**. x86 instructions per frame
  (COST_CLIPS, intra period 300) vs mtt 0: mtt 1 with "any vector
  difference" gate +49.5%, mtt 2 +64%; gate 1 sample +30.7%, 2 samples
  +12.0%, 2 samples + `rect_min_log2` 4 +5.4%. Quality (real-use J_real,
  proxy-4 clips 60 f, k 0.1, vs mtt 0; sigma ~1.3%): gate 2 +1.2% (all 4
  clips worse, worst-1% NEG guard), gate 2 + `planner.leaf_bits` 4 +2.7%,
  gate 16 (almost no shapes) -0.6% / +0.5% (two runs), gate 1 + bias 1600
  +0.1%, gate 1 + bias 2000 +0.1%, gate 2 + bias 1300 +1.1% (static guard).
  Fixed-QP diagnostics (crowd_pp22_027, static_cam22, pan_jaad_0117, 60 f):
  shapes save bits at matched QP (-1..-3.7%) but lose more PSNR
  (-0.03..-0.14 dB); `planner.rect_against_leaf` 0 (shapes only instead of
  quad splits) +1.75% PSNR-YUV BD. static_cam22 is worse in every
  configuration (+0.4..+3.5%).
- **Cost model round (engine-rect2 agent, 2026-11-10 early morning)**.
  Fixed-QP diagnostics (cqp screen, the three clips above, 60 f, PSNR-YUV /
  VMAF v1 BD; tools `work/engine-rect2/{cq.sh,cq2.sh,scr.sh,rt.sh}`):
  - MTT syntax with no shape at all (`planner.rect_min_log2` 6) is already
    +0.29% / +0.65% vs mtt 0: the planner prices the extra
    `split_qt_flag` (at `planner.lambda_scale` 4) and splits less. Key
    frames are unchanged. static_cam22 at QP 36: -0.2% bits, -0.007 dB.
  - Leaf areas (QP 36, 30 f, mtt 1, variance planner): shapes are mostly
    16x8/8x16 and 32x16/16x32 (pan: 30% of the area); 64x32 is 1-3%.
    Shapes only at 64x64 nodes (`rect_min_log2` 5): +0.85%. Shapes of
    16 or more (`rect_min_log2` 4) with RD veto: +0.21%. The gains are in
    the small shapes.
  - RD pricing at the leaf's *whole-sample* vector: 64x64 nodes only
    +0.24% vs the no-shape tree; every size +0.01% (crowd -1.1%, pan
    +1.4%). Pan splits fractional motion into two whole-sample halves.
  - At *sub-sample refined* vectors (`decision::refined_vector`): every
    size, every shape RD-priced: -1.13% / -1.36% vs no-shape, -0.86% /
    -0.74% vs mtt 0, all clips better, static too; but +81% (crowd) /
    +138% (pan) x86 instructions.
  - **`planner.rect_rd` 1** (the variance model proposes, the coded cost
    confirms): -0.97% / -0.62% vs mtt 0 (crowd -2.2%, pan 0.0%, static
    -0.7%); instructions vs mtt 0 (QP 36, 13 f): crowd +32%, pan +70%
    (mtt 1 alone: +16% / +26%, mostly coding the extra rectangular CUs:
    the rectangular forward DCT is a scalar matrix product,
    `codec_txfm/vvc_forward.rs`). With gate 2: -0.12% / +0.13%.
  - Real use (staged TRAIN, k 0.1, quality only): proxy-4 J_real -0.5%,
    proxy-6 -0.2% (full -0.7%, low +0.2%; PSNR -1.0%, NEG -1.3%;
    crowd -2.1%, pan -1.1%, static -0.2%, bodycam +0.7%); stopped before
    the full stage (CPU rules it out at k 0.1, ~+40-70%). All four
    conformance round trips (mtt 1/2, CTU 32/64, CBR) match VVdeC, FFmpeg
    and ours.
- **Parked (coordinator decision, 2026-11-10)**: about -1% BD for
  +32-70% CPU does not fit VVC's CPU budget (VVenC's ~-9% comes from full
  RD we cannot afford). Since then the trellis is on in Default (87ae906c)
  and prices rectangular TBs too (05a83477): a re-screen of
  `vvc.mtt=1 planner.rect_rd=1` on top of them is the first thing to run
  if MTT is picked up again.
- **Next** (MTT stays off): the CPU is the blocker. Levers: a butterfly or
  SIMD rectangular forward DCT (it costs mtt 1 itself +10-15%), the coded
  cost only against leaf square plans (a split plan prices four children),
  cheaper confirmation (SATD of the refined residual instead of
  quantise-and-price). Low rates gain nothing yet (J-low +0.2%): the MTT
  syntax overhead (+0.3%) matters most there.


## vvc-quality (2026-11-09 night): SAO merges, chroma, AMVR, tuned Default, oracle

Worktree `~/nanocodec-data/worktrees/vvc-quality`, target
`targets/vvc-quality`, frozen binaries `targets/vvc-q-*`, logs and tools in
`work/vvc-quality/` (`tools/probe.py` adds `PULSE=1`: periodic-key pulse
per key, `SPLIT=1`: key / P means; `tools/longgop.sh`, `tools/screen.sh`,
`tools/queue.sh` + `queue.txt` (screens one at a time), `tools/cgq.sh`,
`tools/tune.sh` / `tune4.sh` (real-use TPE slices), `oracle/` (VVenC tool
oracle: `oracle.sh NAME [vvencFFapp args]`, `bd.py`)).

Adopted tonight, in order (each staged J_real, k 0.1, all guards, long GOP):
SAO merges (-1.4%), chroma QP offset 0 (-0.9%), periodic keys at 0.7 boost
(pulse -0.81 dB), AMVR (-2.5%, proxy-6), tuned Default point (-3.6%,
TRAIN). At 150 kbps VVC now beats HEVC Default on PSNR-YUV on static_cam22
(+0.18 dB), crowd_mot17_09 (+0.18), bodycam_bc1 (+0.14) and ties on
lowlight_bdd (-0.04): luma +0.2..+0.44 dB, chroma still 0.3-1.2 dB lower.

**Board at a717f2a1** (VAL natural, vs HEVC Default, page
`reports/realboard-2026-11-10-0117.md`): **J_real -0.75%** (full -0.3, low
-1.2; PSNR-YUV -0.1, NEG -1.0, MS-SSIM +0.2, VMAF v1 -1.7; worst-1% Y -8.5,
NEG -5.2; flicker -0.03 dB; periodic pulse -0.28 dB); pan -7.6/-7.9,
crowd -4.1/-5.7, bodycam +2.0/+1.9, lowlight +3.6/+2.3, static +4.8/+3.5.
(+16.0% at 2a44c10e; CTU 64 is the CTU64 agent's.)

Chroma QP offset -2 on the new Default (probes at 150 kbps: YUV
+0.08..+0.18 dB, luma -0.08..-0.13 dB): J_real proxy-6 -0.6% (PSNR-YUV
-3.9%, NEG +1.3%, MS-SSIM +1.1%, worst-1% Y +1.2%, luma metrics worse on
5-6/6 clips): a luma-for-chroma trade within noise; stopped, not adopted.

Next steps (largest first): rectangular partitions (engine-partition
agent; oracle -9..-13%), ALF (ALF-SIMD agent; fixed sets -2.9% quality at
proxy-4 once cheap; APS filters would add more), a second TPE round around
the new Default (`vvc-quality-rt4`, started), then affine (oracle -3.9%,
needs 1/16-sample MC), ISP (-3.7%, needs rectangular TBs), DepQuant (-2.1%,
needs a 4-state trellis), SBT/MTS (need DST-7/DCT-8). Not worth it here:
CCLM, joint CbCr, six merge candidates, MMVD, TMVP (all within ±0.3%),
the trellis (+26% P instructions for ~1-1.5%; key frames only: no gain).

- **Board at 2a44c10e** (VAL natural, vs HEVC Default, page
  `reports/realboard-2026-11-09-2116.md`): **J_real +16.0%** (full +16.8,
  low +15.1); PSNR-YUV +26.3%, NEG +8.2%, MS-SSIM +15.9%; bodycam +25%,
  lowlight +23%, static +15%, pan +11%, crowd +5%; periodic pulse +0.28 dB.
  At 150 kbps luma PSNR equals HEVC's (bodycam_bc1 26.45 vs 26.32,
  static_cam22 23.61 vs 23.58) and chroma is 2-4 dB lower: VVC's chroma
  table (HEVC map of QP+3) is ~5 QP coarser than HEVC Default's (QP-3).
- **SAO merges** (adopted): `sao::decide` weighs the left/up CTU's
  parameters (their squared-error change on this CTU's statistics plus λ
  times 1/2 flag bits) against the CTU's own best; `sao::code` merges
  whenever the parameters equal a neighbour's (encoder and our decoder:
  `code(io, c, params, left, up)`). Statistics per CTU come from
  `ctu_statistics` (the CPU agent's fused kernel replaces its body).
  Staged TRAIN, k 0.1, dCPU 0 (callgrind: no change): **BETTER, J_real
  -1.4%** (full -1.5 / low -1.3; PSNR-YUV -2.1, NEG -0.3, MS-SSIM -2.0,
  worst-1% Y -1.9), 3/18 clips worse (max +0.5%), no guard. Long GOP (900 f
  single key, 300 kbps, Y by thirds): pan_bdd 32.61/27.57/30.84 vs
  32.46/27.46/30.73, chirla 36.16/37.90/37.39 vs 36.15/37.91/37.34: no drift.
  VVdeC + FFmpeg + ours: conformance suite and full-gate probes bit-exact.
- **AMVR** (adopted, 1e1f6648): integer and four-sample MVDs
  (`amvr_flag`, `amvr_precision_idx`; half-sample, which switches the
  interpolation filter, is not used). AMVP predictors rounded per
  precision before pruning (`motion::Amvr`, `Predictors::amvp[precision]`);
  `syntax::amvp_coding` picks the cheapest (precision, predictor) for
  encode_block and the engine's `mode_bits`, so whole-sample vectors cost
  fewer bins and the engine's refinement settles on them where that pays.
  Staged J_real, k 0.1, dCPU +0.3%: **BETTER at proxy-6, J_real -2.5%**
  (full -2.3 / low -2.8; PSNR-YUV -1.7, NEG -2.2, MS-SSIM -3.0, worst-1% Y
  -1.3, NEG -1.9), 0/6 clips worse (bodycam_antare -5.9/-7.3%), periodic
  pulse 0.00 dB. Long GOP (900 f, one key, 300 kbps, Y by thirds): pan_bdd
  32.93/28.09/31.28 vs 32.88/27.87/31.19, chirla 36.58/38.26/37.62 vs
  36.60/38.11/37.63: no drift. VVdeC + FFmpeg + ours bit-exact
  (conformance suite, full-gate CBR probes).
- **MMVD** (branch `vvc-mmvd`, not landed; VVdeC + FFmpeg bit-exact):
  `merge_data` with `mmvd_merge_flag` / `mmvd_cand_flag` / distance /
  direction; an inter vector one axis step (power of two quarter samples)
  from merge candidate 0 or 1 is coded as MMVD where cheaper than AMVP;
  `vvc.mmvd_candidates` offers the nearest MMVD vectors to the engine.
  Probes (CBR 300, 60 f, 0/4/8 candidates): neutral (within ±0.04 dB);
  J_real proxy-6 (pricing only, 0 candidates): +0.3%. Not adopted.
- **Real-use TPE study** `vvc-quality-rt3` (`work/vvc-quality/tools/tune.sh`:
  60 f, rungs 0 and 3, crowd_mot17_09 / bodycam_bc1 / static_cam22 /
  pan_jaad_0117 / lowlight_bdd_00c497ae / crowd_mot20_02, 31 trials on the
  CTU-64 build before AMVR): the front's quality points share
  `decision.lambda_scale` ~0.75-0.8, `planner.lambda_scale` ~3.5-4,
  `vvc.chroma_inter_rounding` ~170-190; the rounded trial 27 (λ 0.8,
  planner λ 4, chroma inter 170, inter 133, intra 196, SAO luma λ 1.4,
  shave 9, depth removal 0.8) screened at proxy-4: J_real -2.7%, pulse
  +0.08 dB. **Adopted** (VVC `DEFAULT_PARAMS`): TRAIN BETTER, J_real
  -3.6% (full -3.4 / low -4.0; PSNR-YUV -4.8, NEG -3.9, MS-SSIM -1.4,
  worst-1% Y -1.8, NEG -3.7), 1/18 worse (crowd_mot17_09 +0.8%), no guard,
  pulse -0.02 dB, dCPU +0.4%; long GOP pan_bdd +0.07/0.00/+0.08 dB, chirla
  -0.20/-0.09/-0.04 dB (YUV -0.06): no drift. Pitfall: a tune seed trial equal to
  the defaults races the anchor's identical points in the realuse cache
  (FileNotFoundError on the rate log); seed only non-default points.
- **ALF** is now the ALF-SIMD agent's (nc-dsp kernels; `alf.rs` is theirs
  until they report).
- **VVenC tool oracle** (`work/vvc-quality/oracle/`, VVenC built for
  analysis only, never linked): low-delay P, one reference, QT-only 64 CTUs
  with SAO + SDH + RDOQ as the base, crowd09 / bodycam_bc1 / static_cam22,
  QP 37/42, 60 f, two-point BD on PSNR-YUV vs the base: MTT depth 1 -8.9%,
  depth 2 -13.0% (now the engine-partition agent's), ALF (with CC-ALF)
  -5.7%, affine -3.9% (bodycam -8.5), ISP -3.7%, AMVR -3.6%, DepQuant
  -2.1%, SBT -1.7%, MMVD -1.3%, MTS -1.0%, dual tree -0.6%, MRL -0.5%,
  LFNST -0.4%, TMVP -0.3%, joint CbCr -0.1%, CCLM 0.0%, six merge
  candidates 0.0%, implicit MTS +0.3%.
- **ALF, fixed filter sets** (`alf.rs`, `vvc.alf`, off by default; VVdeC +
  FFmpeg bit-exact): luma classification, 7x7 diamond, virtual boundary,
  per-CTB fixed set chosen from tap-sum statistics. Probes (CBR 300, 60 f):
  Y +0.04..+0.12 dB. Scalar it cost +134% host P instructions; with the
  nc-dsp ALF kernels (b0966b15; `docs/handoff/simd-kernels.md` "VVC ALF
  kernels", streams unchanged) +23.6% host P (COST_CLIPS), +2.6% key;
  Jetson encode cycles +22% crowd, +51% bodycam_airport (statistics ~20%
  of bodycam cycles, filtering ~12%); our decoder +37% / +67% Jetson
  cycles on ALF streams (it classifies only enabled CTBs: `decoder.rs`
  passes its decisions to `alf::Analysis::new`). Signalled (APS) filters
  would add the rest of VVenC's -5.7%.
- **Chroma QP offset 0** (adopted; was +3): staged TRAIN BETTER, J_real
  -0.9% (PSNR-YUV -5.6%, NEG +1.6%, MS-SSIM +1.5%, **worst-1% Y +1.3%**,
  worst-1% NEG +1.5%, guard 2), no guard, pulse -0.05 dB; long GOP no drift.
  -3 (HEVC Default's) failed proxy-6 on the worst-1% guards (Y +4.1%, NEG
  +4.3%; bodycam/crowd), as for the previous agent. A bodycam_bc1 300 kbps
  probe with CTU 64: offset -3 gives U/V 41.2/43.2 dB (HEVC 41.3/43.0) at
  luma 28.08 dB (HEVC 27.90): VVC's chroma gap is the QP split, not tools.
- **Merge list of six** (branch `vvc-merge6`, not landed): spatial,
  history, pairwise average (eighth-sample averages keep their slot but
  are never coded: `MergeCandidate` None), zero; truncated-unary
  `merge_idx`. Staged TRAIN: quality -0.3% (bodycam/crowd -1.0%, pan
  +0.5%, texture +0.4%) at dCPU +3.2% (engine evaluates every candidate):
  J_real +0.0%, WORSE. Dedup of repeated vectors in `mv_candidates`
  saves only 0.2%. A 3-4 entry list might pay; not screened.
- **CCLM** (branch `vvc-cclm`, not landed): INTRA_LT/L/T_CCLM (§8.4.5.2.14,
  from VVenC) in our encoder and decoder, VVdeC + FFmpeg bit-exact (the
  conformance suite and full-gate probes); the chroma direction is chosen
  after the CU's luma is reconstructed. dCPU +0.6% after downsampling once
  per unit (+2.4% first version). Probes: U +0.1..+0.4 dB at equal rate,
  but J_real proxy-6 +0.25% quality (static +0.5/+1.4%): not adopted.
  `vvc.chroma_rd_candidates` (SAD proxy before full RD) saves almost
  nothing: chroma RD is not where key-frame time goes.
- **`Context::bits` from a 256-entry table** (exact): log2f was 2.6% of a
  QP-36 encode (P -2%, key -4.6% instructions).
- **Trellis** (`trellis.rs`, `quant.trellis`, off): exact rate model of
  `coeff::code` (static contexts) on the shared trellis, one survivor (the
  template can reach any earlier-coded group, so decided levels live in a
  padded raster buffer). Winner only (`encode_block`). `vvc.trellis_round_up`
  0 keeps candidates at or below the dead-zone level. CPU at QP 36
  (tune.COST_CLIPS): +29% (round up) / +26% (not) per P frame: too costly
  for what it buys so far; see the screen results below.
- **`rate.periodic_key_boost_scale`** (engine param, `RateModel` default 1,
  every other codec unchanged); **VVC 0.7 adopted** (coordinator's pulse
  item): 150 kbps, key every 60: lowlight_bdd_00c497ae pulse HEVC +5.24 /
  VVC +6.22 dB (0.7: +4.91), bodycam_bc1 +1.36 / +1.73 (0.7: +0.67).
  J_real, 6 TRAIN clips (one per class), 150 f, k 0.1: main pass identical,
  periodic-key pulse -0.81 dB (NEUTRAL by the rule; adopted as AV2's
  `rate.key_level_offset` 3: costs ~0.1-0.2 dB on 2 s key periods only).

## Ownership (two VVC encoder agents, from 2026-11-09 evening)

- **CPU agent (worktree `vvc-next2`)**: deblocking (`nc-vvc/src/filter.rs`,
  `nc-dsp/src/vvc_deblock/`), SAO statistics and decision speed
  (`sao::decide`, `nc-dsp/src/sao/`), block coding speed (`recon.rs`
  quantise/store paths, `backend.rs::encode_block`), the proxy-4
  confirmation screens, Jetson timing.
- **Quality agent**: the VVC trellis (`coeff.rs`, a new trellis module on
  the shared nc-encoder core), SAO merge syntax (`sao::code` and the
  decoder's SAO parse), chroma, board re-runs.
- Shared files (`backend.rs`, `sao.rs`): small, separate hunks; say here
  before restructuring one. Decoder changes go through Astra.

## 64×64 CTU (2026-11-09, worktree `vvc-ctu64`)

`vvc.ctu_size` 32|64 (registered param), **default 64** since slice 2,
with `planner.depth_removal_min_quantizer` 0.86 in VVC's `DEFAULT_PARAMS`
(see "Results").
Encoder and our decoder both support it; Astra's general decoder
(`decoder_blocks/`, `decoder_headers/`) was not changed beyond its two
encoder-header tests (now built from `headers::Geometry`, and the SPS test
covers both CTU sizes and checks `max_transform_log2` 5).

**Decoder support landed (for Astra; b239d097, own-stream fast path in
`decoder.rs` / `decoder_syntax.rs`):**

- SPS: `sps_log2_ctu_size_minus5` 0 or 1 read and checked
  (`headers::CTU_LOG2_RANGE`), `sps_max_luma_transform_size_64_flag` 0
  when `CtbSizeY` > 32; coded size any multiple of 8 with a right/bottom
  conformance window; canonical SPS/PPS rebuilt from the parsed
  `headers::Geometry` (CTU 32 and 64, old 32-padded streams too).
- CTU loop and SAO per CTB of the stream's size, partial CTBs on the
  right/bottom (`sao::apply(.., ctu)`).
- Coding tree: implicit QT split of nodes across the picture edge (no
  `split_cu_flag`), nodes wholly outside skipped (`SliceDecoder::block`).
- Implicit transform tree of a 64x64 CU: four 32x32 TUs, each with
  `tu_cb/cr_coded_flag` and an explicit `tu_y_coded_flag`, then residuals
  (`decoder_syntax::transform_unit`, layout `transform_tree::place`).
- Reconstruction per TU (`SliceDecoder::reconstruct`): inter predicts the
  whole CU then adds each TU's residual; intra predicts each TU in order
  with the CU's earlier TUs available (`transform_tree::decoded_before`).
- Deblocking on TU edges (TU side and per-TU coded flags in `MotionGrid`),
  CTU-row rules and the above-MPM restriction at the stream's CTU size.
- Not done (general decoder, Astra's): 64-point transforms
  (`sps_max_luma_transform_size_64_flag` 1, §8.7.4 zero-out), CTU 128,
  MTT/boundary BT splits, SAO merges, ALF. Shared modules a general path
  can reuse: `transform_tree.rs`, `headers::Geometry`.

What a 64x64 CTU stream uses (all in our own-stream fast path):

- **SPS** (§7.3.2.4): `sps_log2_ctu_size_minus5` 1, then after the inter
  MTT depth `sps_max_luma_transform_size_64_flag` 0 (present only when
  `CtbSizeY` > 32): `MaxTbSizeY` 32. MinCb 4, MinQt 8, MTT depth 0, no
  dual tree, as before. `headers::Geometry` carries visible size, coded size
  and CTU log2; the decoder rebuilds the canonical SPS/PPS from the parsed
  geometry (so older 32-padded streams still decode).
- **Coded size a multiple of 8** for both CTU sizes (was a multiple of the
  CTU): `pps_pic_width/height` multiples of Max(8, MinCbSizeY) (§7.4.3.4),
  conformance window crops the rest. CTUs crossing the right/bottom edge
  split **implicitly**: a node not wholly inside codes no `split_cu_flag`
  and is split (QT, since MTT is off: §7.3.11.4 / §6.4.1); nodes wholly
  outside are absent. Encoder: `VvcBackend::signals_split`; decoder:
  `SliceDecoder::block`. This changes CTU-32 streams of sizes that are not
  multiples of 32 (720p, 360p): see "Results".
- **Implicit transform tree** (`transform_tree.rs`, §7.3.11.9): a 64x64 CU
  codes four 32x32 luma / 16x16 chroma TUs in z-order without syntax.
  Each TU (§7.3.11.10) has its own `tu_cb_coded_flag`, `tu_cr_coded_flag`
  and an **explicit** `tu_y_coded_flag` (for CUs wider than `MaxTbSizeY`
  it is never inferred, even for inter CUs with both chroma flags 0), then
  its residuals. `cu_coded_flag` (AMVP) covers the whole CU. Levels of a
  plane are stored concatenated TU by TU (`transform_tree::place` /
  `unit_levels`; empty when no TU codes any), so `syntax::Coding` keeps
  its shape. No 64-point transform: the 64-length zero-out (§8.7.4) never
  applies.
- **Intra** 64x64 CUs predict per TU (§8.4.5.1) in TU order; references
  inside the CU are available once their TU is decoded
  (`transform_tree::decoded_before`, §6.4.4), e.g. the third TU's
  above-right is the second TU. MPMs are per CU; the above MPM candidate is
  PLANAR across a CTU row (§8.4.2, now the stream's CTU size). The encoder
  chooses luma and chroma directions on the CU's first TU (whose references
  all lie outside the CU) and codes all four with them.
- **Inter** 64x64 CUs predict the whole CU (luma from the engine's cache),
  then quantise/reconstruct per TU from the prediction's quadrants.
- **Deblocking**: edges are TU edges; `MotionGrid` cells carry the TU side
  (`block_side`, used by the CPU agent's block walk and for the
  long/short length rule) and per-TU coded flags (bS 1 on an internal TU
  edge only if either TU codes coefficients in that plane). The P side at a
  horizontal CTU-row boundary stays short (luma and chroma) at the stream's
  CTU size (`MotionGrid::ctu_size`).
- **SAO**: parameters per CTB of the stream's size (`sao::decide/apply`
  take it; partial CTBs on the right/bottom are clipped). Merge syntax
  unchanged (still never emitted; `sao_merge_left/up` present when the
  left/up CTB exists).
- **CABAC**: no context derivation depends on the CTU size in this subset:
  `split_cu_flag` uses neighbour sizes (ctxSetIdx 0 with MTT off),
  `split_qt_flag` is never coded, coefficient contexts depend on the TB
  size only. HMVP resets per CTU row as before.

Results (staged TRAIN J_real, k 0.1, logs `work/vvc-ctu64/*.log`):

- **Coded size multiple of 8, CTU 32** (slice 1, vs `a7472f59`): proxy-4
  J_real -1.2%, proxy-6 -0.4%, TRAIN **-1.6%** (full -1.6 / low -1.6), no
  guard, periodic-key pulse -0.00 dB: BETTER (`pad8.log`). 720p and 360p
  pictures no longer code 16 padding rows.
- **CTU 64 alone** vs 32 (`ctu64.log`): TRAIN quality -2.2% (full -2.2 /
  low -2.2; PSNR-YUV -4.1%, MS-SSIM -3.4%) but VMAF NEG +0.9% and the
  worst-1% NEG guard tripped (+2.3 > 2): WORSE. crowd_pp22_027,
  lowlight_pp22_004, pan_jaad_0223, static_meva_hospital NEG +4.6..+7.6%.
- **Why (diagnostic `x1-no64leaf.log`, CTU 64 with leaves capped at 32,
  never landed):** the same pattern (-2.0%, guard +2.4), so the 64x64
  leaves are only ~0.2% of it. The rest is the engine's partition planner:
  its motion-analysis statistics (`SbStats`: 8x8 cost spread, quadrant ME
  distortions) are per **64x64** superblock (`nc_analysis::motion::SB`),
  but `Planner::limits` looks them up at `sb.x / sb.size()`, so with 32x32
  CTUs it read the wrong superblock or none: the 32x32 cap and depth
  removal were effectively off for VVC CTU 32 (an engine issue for any
  32-superblock codec; not fixed here). At CTU 64 depth removal acts, which
  gains PSNR but costs detail (NEG).
- **CTU 64 + depth removal at coarse quantizers only**
  (`planner.depth_removal_min_quantizer` 0.86, HEVC Default's;
  `ctu64-dr86.log`) vs CTU 32: proxy-4 J_real -3.2%, proxy-6 -5.1%, TRAIN
  quality **-3.9%** (full -5.0 / low -2.7; PSNR-YUV -6.7%, NEG -2.1%,
  MS-SSIM -6.2%, VMAF v1 -3.7%, worst-1% Y -6.7%, worst-1% NEG -0.5%),
  2/18 clips worse on J-full, no guard; periodic-key pulse **-0.29 dB**;
  first-key -0.25 dB. BETTER: adopted (slice 2).
- **CPU** (CTU 64 + dr 0.86 vs CTU 32): x86 `tools/cost.py` (COST_CLIPS,
  intra period 300) -4.2% (P 189.8M -> 181.9M, key 2282M -> 2172M); Jetson
  (`vvc-ctu64-timing.sh` under jetson-timed.sh, CBR 300 kbps, 150 f, core 3,
  two reps) crowd_mot17_09 4.83 -> 4.65 s (-3.8%), bodycam_bc1 6.57 -> 6.34 s
  (-3.4%); VVC/HEVC 2.09x -> 2.01x and 2.21x -> 2.14x. CTU 64 alone was
  -3.3% / -7.2% on the Jetson (depth removal everywhere is cheaper).
  Weighted 2:1 Jetson:x86 about -3.8%, so J_real about -4.3% at k 0.1.
- **Long GOP** (single key, 900 f, 300 kbps, full gate, Y PSNR by thirds):
  long_pan_bdd_00c12bd0 32.75 / 27.81 / 31.09 vs 32.45 / 27.46 / 30.74 at
  CTU 32 (299.7 kbps both); long_static_chirla_s024c2 36.44 / 38.28 / 37.65
  vs 36.28 / 37.87 / 37.47 (298.4 vs 298.9 kbps): no drift, better
  throughout (`longgop.log`).

Next for 64x64: price all four TUs of a 64x64 intra CU in the direction
search (today the first TU decides); a 64-point transform
(`sps_max_luma_transform_size_64_flag` 1, zero-out of the upper 32
frequencies, §8.7.4) is not needed by the encoder and was not done; the
engine's per-SB statistics lookup for 32-sample superblocks (above).

Gates (all on the CTU-64 build): `cargo test -p nc-vvc --test conformance
-- --ignored` (VVdeC pinned + FFmpeg + ours, now both CTU sizes, sizes
2x2, 32x32, 64x64, 66x34, 128x96, 136x72 at 10 QPs, and the texture
matrix at 66x34 and 200x136 for block sizes 8..64), the 08ceedb8 VVC
conformance tests, and full-gate probes on real clips.

## Decode profile of our streams: for the VVC decoder owner (wasm-perf3, 2026-11-09)

x86 callgrind, our VVC CBR encode of crowd_mot17_09 720p at 1200 kbps (150 frames, the
browser bench clips and settings, streams in `~/nanocodec-data/work/wasm-perf3/vvc/`):
12.0G Ir, against 8.3G for AV2 on the same clip. (Written before VVC joined the browser
build; WASM speed now in wasm-perf.md.)

- **Zeroed allocations, about 8.6 % of decode** (`calloc` 1.03G Ir, plus memset):
  `decoder_syntax::block` allocates zeroed buffers per block (565k calls, 489M Ir), and so
  does an unsymbolised caller (133k calls, 806M Ir inclusive). `recon::add` memsets (223k
  calls, 186M). `Picture::with_borders` per picture (95M). A decoder-owned scratch
  reused across blocks and pictures removes most of this (as 106c3869 / 1fcde77f did for
  AV1 / H.264).
- `coeff::contexts` 609M inclusive (5.1 %): the sig/gt1 context derivation per coefficient.
- Deblocking `filter::apply` 2.94G inclusive (24.6 %): 520M self building the 4-row edge
  copies (CPU agent's side), `vvc_deblock` luma kernel 982M (1.47M calls) plus decision 256M
  and chroma 203M. The nc-dsp kernels are wasm-perf3's from 2026-11-09 night. The CPU agent
  is landing an in-place 8-line luma kernel (`vvc_deblock/inplace.rs`).
- `inter::predict` 1.29G (10.8 %), `sao::apply` 512M, `intra::prediction` 465M.

## vvc-next2 (2026-11-09, fourth session): deblocking, process gap

- **Process gap (a), proxy-4 adoptions**: the full staged TRAIN
  confirmation exists (`gap-a.log`: TRAIN J_real -21.0%, no BD guard); the
  one open item is its periodic-key pulse (+0.84 dB). `rate.key_level_offset`
  3 vs 6 gave byte-identical streams through proxy-6 (`klo3.log`, J 0.0%):
  that floor never binds for VVC, so the pulse needs another lever (key QP
  offset / key budget; quality agent's board will show the current value).
- **Deblocking** (exact): `filter::apply` walks coded blocks
  (`MotionGrid::block_side`, a7472f59, P -0.4%) and filters luma 8 lines
  in place (`Dsp::vvc_deblock_luma_edge`, df5c8263, P -2.5%; checkasm
  AVX2/NEON/SIMD128). The nc-dsp `vvc_deblock` kernels now belong to the
  wasm-perf3 agent; chroma still gathers in `filter::edge`.
- Jetson (vvc-timing.sh) at df5c8263: crowd_mot17_09 4.91 / 2.25 s =
  **2.19x**, bodycam_bc1 6.99 / 2.96 s = **2.36x** HEVC (were 2.39x / 2.62x).
- Crowd P frame now 165M (x86 callgrind): encode_block 76M (quantise 29M,
  P-frame intra luma RD 17.6M + direction proxy 13.7M), SAO ~27M (stats
  17.6M; `code_picture` self 9.9M is the inlined `sao::decide`/`apply`:
  the 8-value offset search per category and class, and the whole-picture
  clone in `sao::apply`), deblocking 13.1M, engine decision 29M.
- Later the same evening: SAO offset search stops at the quadratic
  minimum (ba6d5d6d, exact, P -2.4%); `vvc.fast_forward` (e5bef014,
  HEVC Default's staged 16/32 forward, param default 0): P -2.2%, proxy-6
  J full +0.5%, J_real +0.2%, AMBIGUOUS, stopped before TRAIN (a Fast
  lever). An exact intra-RD rate bound (skip the inverse transform when
  lambda x bits already exceeds the best) saved only 0.04%: dropped.
- Jetson at ff43987b (vvc-timing.sh, 2 reps): crowd_mot17_09 4.94 / 2.29 s
  = **2.16x**, bodycam_bc1 6.96 / 2.98 s = **2.34x** HEVC (CTU 32; the
  CTU64 agent measured CTU 64 a further -3.4% / -5.8%).
- **Quantisation, for the successor** (crowd P frame, x86, 28.9M inclusive
  in `recon::quantize`): forward DCT32 11.5M + DCT16 5.2M (exact
  `hevc_forward_unless_zero`; the staged one is `vvc.fast_forward`,
  AMBIGUOUS), quantize self 4.2M (SAD bound, residual, CodedGroups,
  shave/SDH walk), level Vecs (`calloc` ~3.6M per frame: `quantize`
  returns a `Vec<i32>` per plane per leaf, `intra::prediction` and the
  inter prediction allocate too). Exact ideas: fixed-size level buffers
  owned by the backend (no per-leaf allocation), chroma planes skipped by
  the luma-scaled SAD bound before the residual, a 32x32 forward that
  computes only the 16x16 low-frequency quadrant when the bound proves
  the rest zero. Time every change on the Jetson (calloc/memset effects
  differ there).
- Next (CPU): fused 4-class SAO statistics in the quality agent's
  `sao::ctu_statistics` seam (once landed); a closed-form offset search
  and no picture clone in SAO; P-frame intra RD cost (exact: skip the
  inverse transform for candidates whose bits alone exceed the best cost).

## vvc-next2 (2026-11-09, third session): intra CPU

Same worktree/targets; frozen binaries `targets/vvc-n2-c9..c13`, logs
`work/vvc/n2/` (`cost-*.log`, `key34.log`, `rd43.log`, `gates-c13.log`).
Per-frame costs below are `tools/cost.py` (tune.instruction_cost, COST_CLIPS,
intra period 300).

Landed (6fe2e9c5 and after):

- **Angular kernel** (exact, checkasm AVX2/NEON/SIMD128 ok): PDPC side
  samples gathered only for the <= 12 PDPC columns (was a 32-entry closure
  per row), i16 lanes (16 on AVX2 from 16x16), and
  `Dsp::vvc_intra_predict_oriented`: horizontal directions may stay
  transposed and the SATD proxy compares them with the transposed source.
  Key frame 4.23G -> 3.27G, P -3.5%.
- **P-frame intra search** `vvc.inter_angular_candidates` 3 /
  `vvc.inter_angular_step` 4 (was 8/2): staged TRAIN J_real -0.6% at
  P -7.6%, pulse 0.00 dB; long GOP no drift.
- **Key-frame intra search** `vvc.angular_candidates` 3 / `vvc.angular_step`
  4: key -32%, TRAIN J full +0.1%, J_real -0.2%, pulse -0.03 dB.
- `vvc.rd_candidates` / `vvc.inter_rd_candidates` (the latter removed 2026-12-02, param purge round 2; 0 = every
  shortlisted direction): full RD only for the cheapest N by the proxy,
  core modes included. Bundle 4 (key) / 3 (P) was WORSE: proxy-6 J full
  +0.9%, worst-1% NEG guard +3.4 (bodycam_antare_0815 worst-1% NEG +12%,
  as for `vvc.coarse_inter_intra`: its P-frame intra CUs need full RD over
  every shortlisted direction). Key-only 4 (key -12%, dCPU -1.3%):
  proxy-4 J full -0.9%, proxy-6 J full +0.5% / J_real +0.3%, AMBIGUOUS,
  no guard; stopped before TRAIN (a Fast-preset lever, not Default).
- Merge/AMVP lists without allocation (exact): P -2.4%.

Now (c13): P 207.9M, key 2325M (from P 238.6M, key 4230M at c8).
Jetson (vvc-timing.sh, CBR 300, 150 f, user time, rate within 0.4%):
crowd_mot17_09 5.40 / 2.26 s = **2.39x**, bodycam_bc1 7.65 / 2.92 s =
**2.62x** HEVC (was 3.00x / 3.55x). Gates:
VVdeC + FFmpeg + ours bit-exact on c13 CBR streams (4 clips x 150/600 kbps,
one at intra period 30).

Where a crowd P frame goes vs HEVC Default (callgrind, crowd_mot17_09
300 kbps, per P frame): VVC 174M vs HEVC 67M. encode_block 77M vs 25M
(3-plane quantise/forward transforms 29M, P-frame intra RD+proxy ~31M),
SAO decision ~21M vs ~4.5M (HEVC: 64x64 CTBs and class reuse every 4th
frame; VVC: 32x32 CTUs, 12 stats calls per CTU, ~1300 instructions each),
deblocking 17.6M vs 2.3M (VVC luma kernel ~760 instructions per 4-line
segment, ~9000 segments per frame, plus scalar gather/store), engine
decision 32M vs 20M.

Next: CTU 64 (SAO calls and partition/SAO syntax overhead; needs implicit
32x32 TU split syntax and decoder support: coordinate with Astra), a
deblocking pass that filters in place on the plane (no gather/store) and a
cheaper luma decision, a fused 4-class SAO statistics kernel, then the
VVC trellis and SAO merges for quality.

## vvc-next2 (2026-11-09, second session)

Worktree `~/nanocodec-data/worktrees/vvc-next2`, targets `targets/vvc-next2*`,
frozen binaries `targets/vvc-n2-c<N>/`, logs `work/vvc/n2/`. Tools in
`work/vvc/tools/` (new: `cost.py A B [--a-param/--b-param k=v]`, the
tune.COST_CLIPS instruction cost per frame at intra period 300 and dCPU).

**Decoder-side note for the VVC decoder agent (Astra):** 161f6e5c turned on
sign data hiding (§7.3.11.11): SPS `sps_sign_data_hiding_enabled_flag` 1,
every slice `sh_sign_data_hiding_used_flag` 1 (after the SAO flags). The
shared coefficient walk (`coeff::code` -> `coeff::signs`) infers the first
significant level's sign of a group whose nonzero scan span is > 3 from
the parity of the group's level sum; `decoder.rs` skips 3 slice-header
flags instead of 2. VVdeC + FFmpeg + ours bit-exact on the conformance
suite and on full-gate CBR streams.

### Process gaps closed (head 51fc282e = 4c0e7952 code)

- **(a) Earlier proxy-4 adoptions together** (`gap-a.log`): head vs the same
  build with the rate model (QP <= 51), dead zones (rounding 256), SAO
  statistics every row, three-plane intra RD + full key planner and the
  exhaustive direction sweep put back (diagnostic anchor branch
  `vvc-next2-revert`, never landed). Full staged TRAIN, k 0.1: quality
  **-21.0%** (full -20.6 / low -21.3), all 12 scored clips better, 14
  compliance wins / 0 losses (6 clips lose all anchor rungs to its QP-51
  overshoot), no BD guard; dCPU -27.0% (P -25%, key -47%) -> J_real -23.7%.
  But the periodic-key pulse is **+0.84 dB (guard)**: lowlight_bdd_00c497ae
  +1.68, static_cam22 +1.16, bodycam_antare_0815 +0.44, texture +0.09: our
  periodic keys now stand further above the P frames before them (also on
  the board vs HEVC: +0.38 dB, bodycam +1.41). Open lever: `rate.key_level_offset`
  (AV2 adopted 3). Long GOP (900 f single key, 300 kbps, Y by thirds):
  pan_bdd 32.47/27.43/30.69 vs 30.76/26.27/27.28 (anchor overshoots to
  319 kbps); chirla 36.09/37.83/37.27 vs 35.11/36.52/36.06 at equal rate: no
  drift.
- **(b) Decoder gates on head:** conformance suite (5 tests) and 9 full-gate
  CBR streams (4 clips x 150/600 kbps + 1 at intra period 30) bit-exact in
  VVdeC, FFmpeg and ours.
- **(c) Jetson at head** (vvc-timing.sh, CBR 300, 150 f, rate within 0.3%):
  crowd_mot17_09 6.73 / 2.24 s = **3.00x**, bodycam_bc1 10.44 / 2.94 s =
  **3.55x** HEVC (was 3.4-4.1x at 0c19d3be).

### Landed: SDH, shave, chroma λ (161f6e5c, eebfb296, 5a775a36, a7780822)

- Sign data hiding with HM's parity fix, priced by squared error plus
  λ x approximate bins (`recon::hide_signs`); `vvc.shave_gap` 8 (HEVC's
  trailing ±1 shave); chroma intra RD and chroma SAO at λ scaled by the
  squared chroma/luma step (`Quantizers::chroma_lambda`; alone it moved
  probes by < 0.05 dB: in VVC chroma error is not priced at the luma λ
  anywhere that matters, as the engine's inter decisions are luma only and
  residuals are coded without RD).
- Bundle vs head, staged TRAIN, k 0.1: proxy-6 **BETTER, J_real -1.8%**
  (full -1.8 / low -1.8; PSNR-YUV -1.4, NEG -2.6, MS-SSIM -1.5, worst-1%
  NEG -2.8), every clip better, no guard, periodic pulse -0.03 dB. dCPU
  +3.3% after eebfb296 (the group-mask walk; +6.0% before). Long GOP (as
  above): pan_bdd 32.46/27.48/30.73 (YUV 32.74 vs 32.69), chirla
  36.23/37.94/37.39 (YUV 39.08 vs 38.96): no drift.
- `vvc.angular_step` / `vvc.inter_angular_candidates` / `vvc.inter_angular_step`:
  params only (defaults reproduce the old search). Per P frame the intra
  direction search of intra CUs is ~40% of encode_block (crowd 300 kbps).

## vvc-next: rate control, quality and CPU (2026-11-09)

Worktree `~/nanocodec-data/worktrees/vvc-next` (branch `vvc-next`), target
`~/nanocodec-data/targets/vvc-next`; frozen binaries `targets/vvc-c<N>/`.
Diagnostic tools (no YUV written): `~/nanocodec-data/work/vvc/tools/`
(`probe.py` one streamed point via `nceval.point.run_point`; `cg.sh`
callgrind of one CBR encode; `pdiff.py` per-P-frame profile from a 20-frame
minus a 1-frame profile). Jetson: `~/nanocodec-data/work/vvc-timing.sh` on
the Jetson (HEVC vs VVC, CBR 300 kbps, 150 f, crowd_mot17_09 + bodycam_bc1)
under `jetson-timed.sh`.

### Rate control and the n/a periodic-key term

- **QP range** (`ab697094`): VVC used the shared `RateModel::QP` whose
  largest quantizer is 51, so CBR could not go coarser (VVC 8-bit allows
  63): pan_jaad_0101 at 150 kbps coded 2.8x its target at QP 51. VVC now has
  its own `RATE_MODEL` (0..63, HEVC's first-key lookahead 0.5). The step
  model (2^(q/6)) is HEVC's, so no other calibration was needed: at
  300 kbps VVC and HEVC land within 1% of each other's rate. Screen
  (proxy-4): BETTER, compliance wins 4 / losses 0, overrun frames 7 vs 28.
- **Periodic-key term** (`13638f4b`, eval): FFmpeg 7.1's VVC decoder leaves
  frames untyped (`key_frame` 0, `pict_type` ?), so J_real saw no VVC key
  frames: periodic pulse n/a, first-key pulse 0 (the board's -4.59 dB), keys
  counted in worst-1% and flicker. `framestats.probe_frames` now takes an
  untyped frame's type from its packet's key flag.

### Quality levers (each J_real staged TRAIN screen, vs the previous build)

| Change | Commit | Result |
|---|---|---|
| HEVC dead zones (intra 171, inter 128 /512) instead of nearest rounding | `42dc0b44` | proxy-4 BETTER, J_real -17.0% |
| SPS chroma QP table: HEVC 4:2:0 map of QP + offset (`chroma_qp.rs`) | `593a1bd9` | offset -3 WORSE (guards), 0 WORSE, **+3 BETTER** (full TRAIN J_real -1.2%, `67ec679c`) |
| Two merge candidates (spatial + history + zero, `merge_idx`) | `e90d5889` | probes -1.3..-2.4% bits at equal PSNR (screened with the bundle below) |

The chroma table cannot map a QP above itself (§7.4.3.4: the start point
maps to itself), so `vvc.chroma_qp_offset` is folded into HEVC's map and
clipped at the identity (6). Chroma finer than +3 trips the worst-1% luma
guards: at our QPs chroma bits come straight from luma.

### CPU (x86 callgrind, pan_jaad_0101 300 kbps; Jetson user time)

Baseline (`772bc055`-equivalent, with the fixes above): key frame 6.57G
instructions vs HEVC 0.50G; P frame 247M vs HEVC 80M. Jetson 150 f:
VVC/HEVC 5.3x (crowd) / 5.8x (bodycam).

Exact (byte-identical) cuts: fixed-size coefficient contexts, proven-zero
transforms skipped (`hevc_forward_unless_zero` with
`VvcQuantizer::largest_zero_coefficient`), stack scratch sized per block,
deblocking on the 8-sample edge grid with row-wise gathers, predictors cached
for `mode_bits`, no per-group allocations in the coefficient walk, empty
level vectors for all-zero blocks. Non-exact: SAO statistics every 4th row
(`vvc.sao_stats_row_step` 4, HEVC Default's), luma-only direction RD and a
luma DC key-leaf planner cost (as HEVC's `key_leaf_cost`;
`vvc.planner_angular_candidates` removed). SAO class reuse (HEVC's search
interval 4) was tried and reverted: static_cam22 -3.1% J_real for it.

Bundle screen (all non-exact CPU levers, c11 vs the chroma +3 build,
`--dcpu -40 --k 0.1`): proxy-4 J_real -2.8% (quality J full +1.7%, low
+0.8%), no guard, periodic pulse -0.10 dB: BETTER. Long GOP (single key,
900 f, 300 kbps, Y PSNR by thirds): long_pan_bdd_00c12bd0 VVC 32.49 / 27.43
/ 30.71 vs HEVC 32.50 / 27.72 / 30.88; long_static_chirla_s024c2 36.16 /
37.81 / 37.31 vs 36.81 / 38.36 / 37.82; rate 299.0-299.7 kbps on both: no
drift, a steady offset.

Now: key 4.1G, P ~120M (HEVC 80M); 20 f encodes -40% vs before the CPU work
(pan 11.24G -> 6.72G, static_cam29 13.23G -> 7.76G). Jetson (before the
last two exact cuts): 3.6x (crowd) / 4.2x (bodycam) HEVC.

Where the rest goes (per P frame): encode_block 69M (32x32 forward
transforms of inter leaves 14M, MC of all three planes again although the
engine already predicted luma: HEVC's `CACHE_EXACT_LUMA` is not ported),
engine decision 32M, end_frame CABAC replay 14M, deblocking 12M, SAO
statistics ~15M. Key frames: the 67-direction SATD sweep is ~45% of a key
(`vvc_intra::predict` costs ~6000 instructions per call; the angular kernel
recomputes PDPC weights and side values per row and transposes horizontal
modes with scalar stores), then 12 full RD candidates per leaf.

### Board after landing (0c19d3be)

J_real board, VAL natural 150 f, full gate, vs our HEVC Default (anchors
re-measured with the same binary): **J_real +17.5%** (was +40.7% at
772bc055); J full +18.5%, J low +16.5%; PSNR-YUV +27.6%, VMAF NEG +10.6%,
MS-SSIM +17.4%; worst-1% Y +3.8%; by class bodycam +25.7%, lowlight +26.1%,
static +18.7%, pan +14.6%, crowd +7.4%. Rate-invalid points 0 / 0 (was
8 / 0), overrun frames 34 vs HEVC 95. Periodic-key pulse now measured
(+0.38 dB on 5 clips). Page `~/nanocodec-data/reports/realboard-2026-11-09-1811.md`.
Jetson (CBR 300 kbps, 150 f, user time): VVC/HEVC 3.36x crowd_mot17_09,
4.10x bodycam_bc1 (from 5.3x / 5.8x).

PSNR-YUV is the largest term: chroma. At 150 kbps luma is within about
0.35 dB of HEVC on most clips, chroma 1.3-2.5 dB lower.

### After the landing (vvc-next, not yet landed at the time of writing)

- Exact: the engine's luma prediction reused (`CACHE_EXACT_LUMA`); SAD zero
  bound before any residual work (`vvc.pre_transform_zero_scale`, exact 1
  by default; 2 saved only 1.1% more).
- Coarse-to-fine key-frame direction sweep (every second angular mode, then
  neighbours of the kept ones): key frame 4.11G -> 3.38G.
- `vvc.coarse_inter_intra` (HEVC Default's): P-frame intra CUs try core
  modes and MPMs only: bodycam_bc1 20 f 7.28G -> 6.36G, but proxy-6 tripped
  the worst-1% guards (bodycam_antare_0815 worst-1% NEG +22.7%), so it is
  **off by default** (a Fast lever). Without it, vs 0c19d3be on
  bodycam_antare_0815 / crowd_mot20_02 / static_cam22 (150 f): J full +0.1%,
  no guard, BETTER at k 0.1 with dCPU -12%.
- Together vs 0c19d3be: pan_jaad_0101 20 f 6.72G -> 5.71G, bodycam_bc1
  8.42G -> 6.36G instructions.

### Next steps

1. CPU to <= 1.3x HEVC: cache the engine's exact luma prediction; a
   coarse-to-fine direction sweep (every other angular mode, then +-1) or a
   faster angular kernel; inter-leaf transforms skipped by a residual bound
   (HEVC's `pre_transform_zero_scale`, inexact); CTU 64 (fewer CTU/SAO/split
   overheads, see below).
2. Quality: chroma is now the main gap to HEVC at 150 kbps (luma within
   +-0.35 dB, chroma 1.3-2.5 dB lower: HEVC gives chroma 6-9 QP more). Then
   CTU 64 with implicit 32x32 TUs (coded size a multiple of 8 like HEVC,
   boundary CTUs split implicitly; needs `sps_max_luma_transform_size_64_flag`
   and per-TU cbf syntax), SAO merges (VVC syntax has merge left/up; we never
   emit them), temporal MVP, sign data hiding, and a VVC trellis (contexts use
   the same right/below template as AV1's, but VVC scans 4x4 groups, so the
   state is the current group plus the two neighbouring columns/rows).


Branch: `feature/h266-experimental`, based on `8497d16e`.
Worktree: `~/nanocodec-data/worktrees/h266-experimental`.
Target directory: `~/nanocodec-data/targets/h266-experimental`.
The main checkout is untouched; this branch is not landed.

## Implemented subset

`nc-vvc` is a native Rust `CodecBackend` and matching subset decoder, with no
external encoder dependency and `#![forbid(unsafe_code)]`.
`OWN_PICTURE_PIPELINE` remains false. The shared engine owns frame planning,
partition traversal, motion search, intra/inter selection, padding/cropping,
rate control and recoding. VVC supplies syntax and codec-specific costs through
normal backend callbacks, including transform-based `intra_leaf_cost`.

- Main 10 profile carrying 8-bit 4:2:0; one layer, tile and slice per picture.
- Repeated SPS/PPS on IDRs, embedded picture headers, IDR_N_LP and TRAIL P slices
  in Annex B. One previous-picture reference; periodic/requested keys reset POC.
- Skip, one spatial merge candidate, explicit AMVP/MVD with two predictors,
  intra fallback in P slices, quarter-luma/eighth-chroma motion. Spatial and
  row-reset history predictors; existing shared DSP interpolation kernels.
- 32x32 CTUs with 8/16/32 quadtree coding and transform blocks; shared planner
  uses reconstructed distortion and estimated coefficient/mode bits.
- Planar, DC and all 65 square-block angular directions with reference
  substitution, cubic/Gaussian luma and linear chroma interpolation, PDPC and
  MPM/non-MPM syntax. Chroma selects among derived and four explicit directions
  using shared prediction/transform/SSE kernels. Shared-engine
  candidate ranking considers every direction with SATD/signalling costs;
  transform RD refines the four core modes plus a configurable angular budget.
  References are prepared once per block/plane and prediction uses shared SIMD.
  See [angular handoff](vvc-angular.md) for the search contract and validation.
- Full AC/DC DCT-II residuals, grouped diagonal coefficient scans, adaptive
  Rice escape coding, native QP 0–63 and identity chroma QP. DCT-II uses the
  existing shared HEVC transform kernels: integer matrices and scaling match
  for this square 8-bit subset. QP 0 is not generally lossless.
- Normative short/long deblocking through shared `nc-dsp` scalar/SIMD dispatch, followed
  by four-class edge-offset SAO using shared DSP statistics/application kernels.
- CABAC dual-window probability estimates and I/P context initialization.
  Like HEVC, decisions are recorded, filtering chooses SAO, and final syntax is
  replayed after the picture walk. Planning uses private context snapshots;
  it is an estimate, not full picture-level entropy RDO.
- Even visible dimensions 2–4096 per axis, edge-padded to 32 by the engine and
  restored by SPS conformance cropping. Shared CBR and resolution changes work.
- Colour description/range VUI via shared CICP helpers; fixed-QP key offsets
  follow the HEVC convention (positive means finer keys, disabled under CBR).
- CLI `encode` / `decode --codec vvc` (alias `h266`), default maximum block 32.
  The streamed eval harness registers `nanocodec-vvc` and FFmpeg/VVdeC gates.

Instruction profiling and the exact scan-table optimization are recorded in
[vvc-instructions.md](vvc-instructions.md).

There are no MTT/rectangular blocks or wide-angle remapping,
transform skip, dependent quantization, ALF, SAO band/merge, B pictures, temporal
layers, LTR, intra refresh or HRD timing. Unsupported timing requests fail.
The C API/browser do not expose VVC. The decoder accepts our emitted subset,
not arbitrary VVC. Shared CBR feedback works, but arbitrary rate/frame budgets
are not guaranteed.

## Layout and integration

| File | Responsibility |
| --- | --- |
| `backend.rs` | Shared-engine callbacks and deferred syntax replay |
| `headers.rs` | SPS/PPS, VUI, embedded PH/SH, Annex B framing |
| `contexts.rs`, `cabac.rs`, `decoder_cabac.rs` | Context model and arithmetic coding |
| `syntax.rs`, `decoder_syntax.rs` | CU and transform syntax |
| `coeff.rs`, `coeff_contexts.rs` | Shared encode/decode/cost coefficient walk and tables |
| `motion.rs`, `inter.rs` | Motion/neighbor grid, merge/AMVP, shared DSP interpolation |
| `intra.rs`, `recon.rs` | Intra prediction/refinement and shared DSP transforms |
| `filter.rs`, `nc-dsp/src/vvc_deblock/` | Boundary strengths and deblocking kernels |
| `sao.rs` | Edge-offset choice/syntax, shared DSP SAO calls |
| `decoder.rs` | Bounded parser, reconstruction and reference lifecycle |

The decoder bounds dimensions/QP before allocation and compares headers against
its supported configuration. Extending headers requires extending validation.
Neither the shared engine nor VVC depends on another codec crate. VVC pixel kernels use the existing generic SIMD lane framework with scalar
references and AVX2/NEON/SIMD128 implementations. Quantization, residual addition
and planner SSE reuse existing shared kernels. See [SIMD handoff](vvc-simd.md).

Two important conformance details: VVC history is oldest-first with five stored
entries (AMVP examines up to four), and reconstructed reference stride padding
must be extended before later motion compensation. The partition/texture gate
caught both and now exercises them over multiple rows and changing content.

## Validation

`cargo test -p nc-vvc` covers coefficient escape extremes, sparse/dense blocks,
source-sensitive texture, all supported block sizes, shared engine traversal,
QP extremes, crops, independently decodable IDRs, truncation, unsupported
settings, key-QP clamps, shared CBR and resolution changes.

External conformance compares in-memory bytes with encoder reconstruction:

- Engine matrix: 50 streams / 250 pictures, sizes 2x2, 32x32, 64x64, 66x34,
  128x96 and QPs 0,1,2,3,4,5,22,37,51,63.
- Explicit callback coverage: 4 streams / 48 pictures at QP 0/22/37/63,
  fractional/negative vectors, merge and mixed intra/inter over multiple rows.
- Skip chain: 262 pictures, including POC wrap, requested IDR and recovery.
- Texture/partition matrix: 12 streams / 84 pictures, 8/16/32 maximum blocks,
  low/high QPs, changing texture/ramps, cropped geometry and periodic IDRs.
- Colour/key-offset matrix: 6 streams / 18 pictures, default/BT.709/BT.601,
  limited/full range and key offset 9.
- Total: **73 streams / 662 pictures**, matching both FFmpeg 7.1.1 native VVC
  and VVdeC. Engine/motion/texture/colour cases also check the subset decoder;
  a separate integration test covers its long POC chain.

Latest full VVC test log: `~/nanocodec-data/work/h266/all-tools.log`.
`tools/ci/check.sh --quick` passes (workspace format/clippy/tests, host
checkasm, layering and browser WASM smoke); log `work/h266/check-tools.log`.
The complete eval suite passes: 318 tests and 22 subtests; log
`work/h266/eval-tools.log`. Baseline cross-platform clippy, streamed CLI
colour validation and seeded fuzz smoke also passed; details and logs are in
[the SIMD handoff](vvc-simd.md).
Native ARM SIMD correctness checks now pass; see [SIMD handoff](vvc-simd.md).
No wall-clock performance claim.

Run the external gate:

```sh
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/<your-area>"
export NC_VVDEC="$HOME/nanocodec-data/anchors/$(uname -m)/bin/vvdecapp"
export NC_FFMPEG="$HOME/nanocodec-data/anchors/$(uname -m)/bin/ffmpeg-decode"  # >= 8.0, checked
cargo test -p nc-vvc --test conformance -- --ignored --test-threads=1
```

Only temporary compressed streams are written and deleted after decoding.
For measurements use `nceval.point` with the isolated binary and full gates.
The harness takes `vvdecapp` only from the anchors prefix (pinned VVdeC
`d261469`, `tools/anchors/build_anchors.sh vvdec`; x86_64 and aarch64 are
built), never from $PATH; likewise its FFmpeg is the pinned decode-only `ffmpeg-decode`
(n8.0.1, `build_anchors.sh ffmpeg`), and the VVC gate refuses any FFmpeg < 8.0. The scoreboard has a VVC row (bar: our HEVC
Default); see docs/STATUS.md "VVC objectives". The adapter rejects temporal layers above one.

References: VVenC `a455d51e335c97b40eeea7bb90e3ad52b84c6e83` (BSD-3-Clause-Clear;
full attribution in `THIRD_PARTY.md`) and test decoder VVdeC
`d2614690cf13ceee1631dd6d30141755b8a689de`. Both are under
`~/nanocodec-data/work/h266/`; neither is linked by the encoder. No GPL/LGPL
implementation was copied.

## Next steps

1. Follow the [instruction profile](vvc-instructions.md): reduce repeated intra
   reference preparation for key latency and exact SAO/filter traversal work for
   P throughput. Quality benchmarking remains deferred at the user's request.
2. Extend inter candidate/refinement quality and joint inter/intra RD;
   keep shared-engine decision hooks. Angular mode completeness is implemented;
   independent ordinary chroma modes are also implemented. Quality tuning remains
   future work; see [chroma handoff](vvc-chroma.md).
3. Add temporal layers and reference signalling through the shared GOP/reference
   manager, then LTR feedback and intra refresh. Each needs full decoder gates,
   including loss/recovery and operating-point extraction.
4. Add HRD/timing and C/browser API exposure following existing codec APIs.
5. Consider rectangular/MTT partitions, richer transforms and additional loop
   tools after measuring their benefit and shared-framework fit.

### Hot-kernel reference screen

[The VVC per-call reference screen](astra-vvc-hot-reference.md) closes the staged transform, exact column, ALF and shared quantization comparisons without a runtime candidate. It records the reference adapters and the remaining incomplete intra/deblock coverage explicitly.

### Stream timing (2026-11-14, demo-sources)

VVC now accepts every `TimingSignal` like the other codecs: Constant and Variable
write `sps_timing_hrd_params_present_flag` with `general_timing_hrd_parameters()`
(tick = frame-rate denominator, time scale = numerator, no NAL/VCL HRD) and
`ols_timing_hrd_parameters()` for the highest sublayer (`fixed_pic_rate_general_flag`
set for Constant with one tick per picture, clear with
`fixed_pic_rate_within_cvs_flag` clear for Variable), H.266 §7.3.5.1-2. Nominal
streams are unchanged. Our fast-path decoder reads the timing back
(`headers::read_sps_timing`) before comparing the SPS; VVdeC, ffmpeg and ours decode
timed one- and three-layer streams identically, and landing conformance's `timed`
case covers VVC.
