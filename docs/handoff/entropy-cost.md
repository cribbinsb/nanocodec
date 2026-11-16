# Encoder entropy path against the reference encoders (closed)

2026-11-14. Question: how far is the whole entropy path (syntax walk, context
derivation, coefficient coding, rate estimation for mode decision) from the
best permissive reference encoders? Gate A measured it for HEVC, AV1 and VVC.
AV1's coefficient pricing passed the 2% bar and was ported (Gate B), but the
port did not lower Jetson cycles. It is shelved; nothing runtime landed.

## Gate A: cost per coded bit

Setup: three chart clips (lowlight_city_night, crowd_mot17_09, bodycam_bc1),
720p, 150 f, CBR 600 kbit/s, intra period 300.
- Jetson: perf `cycles:u` self shares, core 3, under `jetson-timed.sh`. Our
  shares come from the astra-entropy baselines (cd97f35f, see
  `astra-encoder-cdf.md`).
- References: profiled fresh. Every encoder landed at 600-626 kbit/s.
- x86: callgrind at 60 f (ours) or 150 f (references).

Categories:
- a: final bitstream write.
- b: rate estimation for RDO.
- c: context and bookkeeping symbols not inlined into a or b.
- Not counted: RDOQ trellis search (AV1 `trellis_quantize`, 4.3%).

Jetson, cycles per coded bit (share of the whole encoder):

| encoder | Mcyc/frame | a | b | c |
|---|---:|---:|---:|---:|
| ours HEVC Default | 33.4 | 52 (3.2%) | 99 (5.9%) | 39 (2.3%) |
| kvazaar 2.3.2 ultrafast | 144 | 288 (4.1%) | 123 (1.8%) | 45 (0.6%) |
| ours AV1 Default | 37.9 | 77 (4.1%) | 130 (6.8%) | ~0 (inlined) |
| SVT-AV1 M12 `--rtc` | 23.9 | 70 (6.0%) | 12.5 (1.1%) | 0 |
| libaom rt `--cpu-used=10` | 73.6 | 174 (4.8%) | 823 (22.8%) | 28 |

In libaom's (b), 16-23% of cycles are `av1_cost_tokens_from_cdf`: its cost
tables are refreshed per superblock.

Per symbol and per call (x86 callgrind):

| item | ours | reference |
|---|---:|---:|
| AV1 arithmetic coder, Ir per symbol | 50 (`write_interval`) | SVT 38, libaom 49 |
| AV1 exact coefficient pricing, Ir per scan position | ~90 (`CoeffCdfs::cost`; 78 in the loop) | libaom ~40 all-in (11-instruction loop + ~7 SIMD `nz_map` contexts + 3.5 `txb_init_levels`) |
| HEVC final write, Ir per coded bit | ~110 | kvazaar 149 |
| HEVC residual estimate, Ir per call | 1074 (14.8 positions) | kvazaar `get_coeff_cost` 3635 |
| VVC coefficient pricing walk, Ir per call | 5.6-6.8 K | VVenC `residual_coding` 3.3-4.1 K |
| VVC bin, Ir per regular bin | 75 (`CabacWriter::encode_bin`) | VVenC `BitEstimator` 50 |

Syntax walks per block (60 f):
- AV1: `CoeffCdfs::cost` runs 1.3-2.6 times per written transform block.
  Priced blocks average eob 19-32; written blocks average 4-11.
- HEVC: 2.0-2.3 residual-estimate walks per final write, plus about 576 K
  trellis `RateModel` entries.

### Verdicts

- **AV1 Default.**
  - SVT's (b) is 10x smaller per bit because M12 `--rtc` prices no
    coefficients (`rate_est_level` 0: the EOB-linear estimate, no CDF
    updates in mode decision). That is an algorithm choice. Ours is
    `av1.coeff_rate_linear`, on in AV1 Faster and rejected for Default
    (+0.7% BD for -0.7% CPU, `av1-faster.md`).
  - Like for like, exact pricing at libaom's cost per coefficient was worth
    about 2.2% of Jetson cycles (lowlight 3.6%, crowd 1.7%, bodycam 0.9%).
    This passed the gate.
  - (a) is within 0.4% of SVT.
- **HEVC Default.** We already beat kvazaar per bit and per call. SVT-level
  rate cost would need less RDO, not faster code. Closed.
- **VVC Default.** The pricing walk is 1.1-2.5% of Jetson cycles (mean
  1.7%), `last_significant` 0.85%, last-position bits about 0.4%. Halving
  them all would gain about 1.3%, below the bar. Closed. The kernel request
  in `vvc.md` stands for whoever takes it.
- **H.264.** Gate A not run. The Jetson Default shares are in the
  astra-entropy profile: `write_coded` 2.6%, `TrellisQuantizer::quantize`
  0.4-5.1%, the `BitCounter` residual walk 1.0-2.1%.
- **AV2.** It already walks on precomputed `ScanPosition` tables
  (`coeff/levels.rs`). The AV1 result below gave no reason to port the rest.

## Gate B: AV1 coefficient walk port (shelved)

Branch `feature/entropy-cost`. Every step is exact (streams identical on
Default, Fast and Faster, 3 clips, 30 f; `cost_equals_the_written_symbols`).

- 0054d5bf: the walk reads const per-scan-position map indices and
  `nz_map_ctx_offset` tables. The DC is peeled off. A second level plane is
  pre-saturated at 3, so the base sum needs no clamps. Contexts go through a
  16-entry table. The level map is scratch inside `CoeffCdfs`, cleared
  behind each walk instead of 1.2 KB zeroed per call.
- 3dbdfeba: arithmetic contexts again. The table's bounds check had
  stopped the trellis `RateModel::zero_step` from inlining: trellis
  cycles went from 8.3% to 10.6%.
- db777ffc: the interior of the cost loop is branch-free (record every
  level, sign bit as `level != 0`).

x86 callgrind, whole encode, 60 f, change vs c4dc47c5 at 0054d5bf
(bodycam / crowd / lowlight):

| preset | bodycam | crowd | lowlight |
|---|---:|---:|---:|
| AV1 Default | -0.83% | -1.11% | -2.35% |
| AV1 Fast | -0.34% | -0.59% | -1.14% |

`CoeffCdfs::cost` fell from 78 to 52 instructions per coefficient.

Jetson, jperf, 150 f, minimum of 3 interleaved rounds, AV1 Default
(lowlight / crowd / bodycam):

| build | cycles | instructions |
|---|---|---|
| 0054d5bf | +1.91 / +1.01 / +1.37% | +1.26 / +0.33 / +0.57% |
| 3dbdfeba | +1.24 / +0.48 / -0.18% | -1.12 / -0.49 / -0.27% |
| db777ffc | +0.39 / +0.53 / +0.63% | +0.50 / +0.03 / -0.06% |

AV1 Fast at 0054d5bf: cycles +0.4 to +0.8%.

Why it does not pay on the A78:
- At 3dbdfeba the function ran about 13% fewer instructions, yet its cycle
  share stayed at 5.4-5.5%.
- At db777ffc the branch-free loop cut the function's mispredicts by about
  two thirds (`br_mis_pred_retired` samples 111 -> 37 in 60 f). Its cycles
  still did not fall, and the whole encode stayed slower.
- `CoeffCdfs::cost` is not among the top L1 refill sources.
- The extra cycles spread over other symbols (trellis, memcpy, MC kernels):
  the binary layout and the larger `CoeffCdfs` moved them. The A78 already
  hid the removed instructions.

A further try would need different evidence first, such as compact
per-frame cost tables in libaom's layout instead of per-CDF lazy caches.
That is a restructure of `FrameCdfs`, not a walk change. No variant was
timed without new evidence.

## Gate C: prefilled level map (2026-11-16, `feature/av1-lowlight`, not landed)

Evidence first: a Jetson PC-sample profile of an all-key AV1 Default encode
(crowd 720p, q180) put `CoeffCdfs::cost` at 19.9 % of samples. Its hottest
samples sat on the loads of the base-CDF cost cache's `valid` byte and on the
context-index arithmetic, and the running sum lived on the stack.

Tried (exact; streams identical, `preset_identity` 72/72): fill the level map
for the whole block before the reverse walk (every context neighbour is later
in scan order), so the walk only reads it, with the map sized to the block and
the sum held in a register; then the last coefficient outside the loop, with
one shared nonzero-level cost.

| build | x86 Ir, lowlight Default CBR 600 20 f | Jetson cycles, crowd Default CBR 600 31 f | Jetson cycles, all-key Default q180 6 f |
|---|---:|---:|---:|
| prefilled walk | +2.6 % (`cost` +17 %) | +0.50 % | +1.77 % |
| + last outside the loop | +0.6 % (`cost` +4.4 %) | +0.71 % | +1.63 % |

The store-to-load chain through the map was not the A78's limit: removing it
added a pass and cost cycles. Patch:
`~/nanocodec-data/work/av1-lowlight/walk/walk-prefill-rejected.patch`.
On the same key profile, `ChromaFromLuma::sse_bounded` (the Default's key CfL
search, scalar) is 8.6 % of Jetson samples and 11 % of x86 key instructions.

## Data

- Jetson, `~/nanocodec-data/work/entropy-cost/`: `refprof.py` (reference
  profiles), `refs/` (perf reports and counters), `bins/` (c4dc47c5,
  0054d5bf, 3dbdfeba, db777ffc), `c-*.perf` (lowlight cycle profiles).
- PC, `~/nanocodec-data/work/entropy-cost/pc/`:
  - `jetson-table.txt` (the table above);
  - `*.calls.txt` (callgrind per-call rows, ours and references);
  - `ir-av1.txt` (x86 whole-encode A/B);
  - the scripts (`cg.py`, `cgparse.py`, `costhist.py`, `jtable.py`,
    `ident.sh`, `irab.sh`, `vvccg.sh`).

## Final writer against SVT-AV1 M10 (2026-11-16, landed)

The coefficient writer and range coder (final bitstream write, not RD
pricing) took about 2x M10's instructions per output byte. x86 callgrind on the
box, WestWindEasy 40 f, AV1 Default qindex 185 (375,185 B) against M10 qp 46
(394,638 B): ours about 1,790 Ir/B (671 M), M10 about 760 (300 M).

Where the 2x was, and what landed (all exact, preset_identity):
- cec603273:
  - range coder in libaom's / SVT's 64-bit-window form (cold flush, u8 output,
    backward carry; was a u16 precarry per byte and a 32-bit window);
  - bool/literal fast path;
  - the deferred stream (per-superblock CDEF or loop restoration) as one flat
    interval log replayed run by run, with the span symbols in one shared log
    and the buffers kept across frames (was a Peekable per interval, a Vec per
    span, and 148 M of replay overhead);
  - level maps sized to the transform (no 1.2 KB memset per 4x4);
  - an eob == 1 DC shortcut (SVT);
  - write() returns the entropy context;
  - CDF adaptation unrolled over N - 1;
  - the same window for AV2's writer.
  - Effect: whole encode -3.5 % x86 (8013.6 -> 7736.1 M). Jetson, jperf,
    crowd 31 f, CBR 600: AV1 Default instructions -1.32 %, cycles -1.74 %;
    AV2 -0.16 % / -0.41 %.
- 8e43e022f: the log marks two-symbol codes, which the replay codes by the
  binary split: -0.12 %.
- After both: about 1,020 Ir/B. The replay is about 37 Ir a symbol (the
  coding work), the record about 12, and the walk with adaptation about
  1,100 Ir a block (M10: 1,705 with coding).

Tried and not landed:
- Keeping the coder window in registers through the replay: +3 M.
- A branch-free vectorised CDF adaptation: more instructions than the plain
  loops for 2-4 symbol alphabets.
- `av1.price_snapshot`: mode decision prices with a per-superblock (1) or
  per-frame (2) copy of the CDFs, as SVT's update_cdf_level does.
  - Per frame: quick level J +1.58 % [+0.89, +2.05] (worse; drone guard).
    CPU -0.2 % (Johnny) / -2.7 % (WestWind) at CBR 600, x86. Not on the
    frontier.
  - Per superblock: +12-20 % instructions (copying the whole context per
    superblock).
  - The caches it saves are only about 1-2 % of the encode.
  - Patch kept in `~/nanocodec-data/work/av1-writer/patches/`.

Scripts: `~/nanocodec-data/work/av1-writer/` (`cg_writer.sh`, `cg_cbr.sh`,
`fnsum.py`, `fndiff.py`; public CTC 40-frame clips in `ctc/`).

## VVC coefficient pricing walk (2026-11-16, landed)

The RD pricing walk (`coeff::walk_sized::<BitCost>`, priced through the
shared syntax walk on the encoder's own levels) against VVenC's
`residual_coding` (3.3-4.1 K Ir per call). Box callgrind, VVC Default,
WestWind 40 f, CBR 1500, 164,332 priced blocks; every step exact (stream
291,285 B, hash unchanged; `preset_identity --codecs vvc` 27/27 against a
base built from the rebased head; the `pricing_tests` exactness test).

| commit | change | Ir/call (inclusive) | whole encode |
|---|---|---:|---:|
| start (011bfa1cc) | | 6,325 | 11,079.7 M |
| d01ffb4b1 | last-position groups by table, prefix contexts once per coordinate, coded groups as a u64 mask, no inverse-scan lookup when writing | 5,983 | 11,010.0 M |
| 1bee6c391 | first-pass template on a block-sized byte grid written as levels are priced (was a u16 halo rebuilt from the source per group); Rice reads the source | 5,546 | 10,938.6 M |
| d788a2c33 + b45c551e8 | byte probability (no bounds check on the bit-cost table); grid stride fixed per grid size (one bounds-checked span per template) | 5,296 | 10,833.2 M |
| 8ec7fff1c | Rice passes walk the nonzero list; context adaptation in 32-bit arithmetic | 5,083 | 10,782.7 M |
| d0e53f031 | `ChannelContexts`: one channel's sets borrowed once per block | 5,051 | 10,775.9 M |

In all: walk -20 % per call, whole encode -2.74 % x86 instructions. The
context changes also cut the writer's and every other priced VVC bin.
Jetson, jperf, min of 3 interleaved rounds, VVC Default 31 f CBR 600,
d0e53f031 against it with these six commits reverted (streams identical
on the board): crowd instructions -1.97 %, cycles -0.60 %; lowlight
-2.08 % / -1.21 %.

Tried and not landed:
- Per-group compile-time cell tables (halo index, anti-diagonal) with a
  byte halo: +0.4 % encode (more spills); with the halo's rows written
  once (zero tails by `fill`), +1.5 % (3.3 M memset calls).

Where the 5.05 K goes now (c8 profile, `~/nanocodec-data/work/vvc-pricing/`):
- per call: end of block (shared kernel) ~250, last position ~420;
- per position about 100 Ir on the significance path: grid index and
  template (~25), diagonal class and offsets (~15), context minima (~10),
  the `sp == last` / inferred tests (~10), the bin (bits ~10, adaptation
  ~25, cost store 2);
- next ideas, not tried: peel the last position out of the loop (drops
  its per-position tests), compute the grid index once for the template
  and the `set`, a per-scan-position diagonal-class table.

Scripts: `~/nanocodec-data/work/vvc-pricing/` (`cg.sh` box callgrind with
`--dump-instr`, `cgcalls.py` calls and callees, `cglines.py` by source
line, `cginstr.py` annotated disassembly; `jetson.txt`).
