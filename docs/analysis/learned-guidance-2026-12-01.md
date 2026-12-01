# Learned decision guidance for the fast rungs: a skip guide and a refinement gate (2026-12-01)

**Question (owner).** Can a learned predictor, NNUE-style in spirit (cheap inputs, integer
inference, a continuous confidence threshold as the preset's only knob), make the fast presets
much faster at a small quality cost? H.264 veryfast is the example: it needs about 13 % less
CPU for log-equal ladder spacing, and every threshold lever measured on 2026-11-30 cost more
than the rung's front slope (0.35 % J per 1 % CPU; the cheapest was 0.57).

**Answer.** Not yet, and not by much at this rung. Two decisions were taken to an oracle, a
best-possible model and (the first) the encoder:

- **The skip guide** (offer a leaf to the skip test before mode decision when a fitted tree
  expects the decision to end in the same skip). The prize is real: 38.5 % of H.264 veryfast's
  inter leaves run the whole decision and end as the P_Skip the test would have accepted. But
  in the encoder the guide did not save CPU: +3.4 % instructions at confidence 0.97 falling to
  +0.4 % at 0.8, for +0.30 % to +2.65 % PSNR-YUV BD. It fails the front at every threshold.
- **A learned sub-pel refinement gate.** 61 % of refinements do not move the winner, but the
  best model orders them only about 20 % better than the existing λ-scaled gate, whose
  threshold levers measured 0.57 to 1.56 on 11-30. Not built.

Everything was free: the PC (2 timing cores, callgrind) and the build box. No paid screen was
run, so nothing here is adoption evidence. Quality is PSNR-YUV BD only (no VMAF, no MS-SSIM),
CPU is x86 only (no Jetson, no c8g), and only H.264 veryfast was measured: H.264 faster and a
second codec's fast rung, which the brief asked for, were not reached.

Code: branch `learned-guidance-1201` (probe commits, not landed; the mechanism is
`decision.skip_guide` in `crates/nc-encoder/src/skip_guide.rs` with a generated tree, off at 0
and byte-identical when off). Scripts: that branch's `probe/`.

## 1. What had been tried (inventory, read before building)

About 35 learned attempts since 2026-11-16 (ledger: learned, nn, oracle, distill, mlp, network,
tree; `learned-decisions`, `learned-estimator`, `distill-fast` of 2026-11-22). Thirty of them
guided the RD partition search at medium and slow in HEVC, AV1 and VVC. By cause of failure:

| cause | attempts |
|---|---|
| No prize, or the signal is not in the inputs | zero-trial cost-ratio network (needs 2-5 % error, has 10-11 %), raw-pixel CNNs, planner estimate correction at deployable size, key value network, second-reference gate (57 % of gain at 25 % of search time; bar 80 %), per-clip / per-window / per-superblock controllers |
| Inference or input-gathering cost | wide value gate (+12 % instructions), NNUE R/D predictor (had to switch on rd_split and cell statistics), learned RD oracle (no-op overhead x1.18-1.20), learned mode oracle (+1752 % CPU) |
| The offline measure did not carry into the encoder | node value network (trial area is not CPU), value network with depth context, flip guide at the fast rungs (+1.7 % J), key-trial gate (key gain is tenths of a % of a stream), int8 motion-effort gate |
| Measurement | stop network and zero-gate network (prize the size of the trial noise), int8 motion-effort gate (12 clips, wall-clock ratio; never screened properly) |

Nothing had targeted H.264, or a fast rung by SAVING work. `nc-dsp/src/nn` (int8 NNUE kernels)
has no caller in the encoder. Rules taken from this: inputs only from values already in hand;
labels on-policy and in stream terms; CPU measured in the encoder before any quality work; an
oracle first.

**Adaptive tool thresholds** (`threshold_control.rs`) are the engine's online version of the
same idea. At H.264 veryfast only `adapt.refine` applies (the seed gate is 0 so it has no band;
rank and probe do not run), and it measured as a quality lever there on 11-23. It was landed at
that rung (522ed5e23) and is absent from today's `veryfast.toml`: it was re-screened on 11-29 and dropped on its numbers
(coordinator). `adapt.*` is on at AV1 faster/veryfast, HEVC and VVC fast/faster only: a
uniformity gap for the audit.

## 2. The skip guide

### 2.1 The decision, and the oracle

The engine offers a leaf to the backend's skip test (`CodecBackend::try_static_skip`) before
mode decision only where pre-analysis marks it static. The test accepts when the skip
prediction's residual passes the zero-residual SAD bound.

Offering EVERY leaf (22 held-out clips, 88 points): CPU -12.0 %, PSNR-YUV BD +15.1 %, slope
1.27. The test does not prove that skip is the right choice: at veryfast's 2x bound
(`h264.inter_zero_luma_scale` 2) it passes on leaves where the decision finds a better vector
or intra.

On-policy dump (H.264 veryfast as shipped, 50 dev clips, 60 frames, two ladder rates, 5.6 M
inter leaves), share of all inter leaves:

| | all | videocall | pan | crowd | static | drone |
|---|---|---|---|---|---|---|
| static rule: test accepts | 28.6 % | 13.8 | 19.9 | 32.5 | 49.0 | 49.3 |
| static rule: test fails (wasted) | 5.8 % | 0.1 | 0.1 | 2.5 | 16.9 | 27.4 |
| **S1**: not offered, test would pass, decision ends in the same skip | **38.5 %** | 56.6 | 50.1 | 39.9 | 17.1 | 9.4 |
| **D**: not offered, test would pass, decision does better | **6.3 %** | 8.6 | 9.3 | 5.3 | 1.1 | 0.2 |
| not offered, test would fail | 20.7 % | 20.9 | 20.7 | 19.8 | 16.1 | 13.7 |

D is 3.3 points a different vector with no residual, 2.4 intra, 0.6 coded. S1 is the prize
(identical stream, the decision saved); D is the whole quality loss of offering everything.
BD cost per leaked D leaf was about constant from the most confident leaks to all of them
(+0.30 % at about 2 % of D, +0.84 at about 6 %, +15.1 at 100 %), so there is no sign that the
confident leaks are the cheap ones.

### 2.2 Models (28 train clips, 22 held-out clips of other families)

| model | AUC | S1 against D where the test passes | S1 recall at 2 / 5 / 10 % of D leaked |
|---|---|---|---|
| boosted trees, 18 integer inputs (ceiling) | 0.930 | 0.830 | 34 / 48 / 59 % |
| the same with 6 more inputs (round 2) | 0.932 | 0.835 | 35 / 48 / 59 % |
| depth-8 tree, 197 leaves (deployed) | 0.906-0.910 | 0.79-0.80 | - / 38 / 50 % |

Inputs, all integers the engine holds when the leaf is decided: the zero-vector SAD of its 8x8
cells (max, mean) and the motion search's whole and split SADs, each over the quantiser step;
cell texture (mean, min); step; noise; skip vector length; search-to-skip vector distance;
search vector length; static cells; how the left, above, above-right and above-left leaves and
the co-located leaf and its neighbours were coded. The zero-vector max SAD over the step
carries most of it, then skip length, texture, search SAD and the left and above outcomes.

Round 2 (the owner's and coordinator's candidates that are free to compute): per-axis
search-to-skip distance, skip-to-predicted-vector distance, the outcome two frames back, the
cells' minimum SAD, intra among the neighbours and the co-located leaf. Each alone moved the
recall at 5 % leak by 0.0 to 0.3 points; all together 47.7 to 48.4 %. At 5 % leak the model
already rejects the different-vector D leaves (2.5 % of them leak); intra (8.3 %) and coded
(10 %) leak most, and none of these inputs sees them.

### 2.3 In the encoder

Engine inputs equal the training inputs on 57,177 leaves of a check clip; off is byte-identical.
22 held-out clips, 88 points, PSNR-YUV BD; instructions by callgrind on one clip per class
(8 clips, 16 frames):

| confidence at least | BD | instructions |
|---|---|---|
| 0.97 | +0.30 % (se 0.12) | +3.4 % |
| 0.93-0.95 | +0.34 % | +3.2 % |
| 0.90 | +0.84 % (se 0.24) | +2.1 % |
| 0.85 | +1.57 % (se 0.47) | +0.9 % |
| 0.80 | +2.65 % (se 0.78) | +0.4 % |

PC user time on the two timing cores agrees in sign (+4.0, +4.3, +2.5, +0.1 %). By class at
0.85: crowd -3.4 % instructions, videocall -1.4, texture -1.1; bodycam, pan, lowlight +2.8 to
+3.7; drone and static +1.4 to +1.8.

Quality landed where the offline leak predicted. CPU did not, for three measured reasons:

1. **The decision on a would-be-skip leaf is cheap.** Skipping 9,607 decisions on a videocall
   clip removed about 20 M instructions: about 2,100 a leaf, against 3,600-3,800 for the
   average decision and about 10,400 for the average macroblock. The existing
   `skip_no_refine` gate already stops refinement on 52 % of the leaves whose ranking the skip
   vector wins. A perfect guide is therefore worth about 8 % of the encode, not the 13 % wanted.
2. **The guide costs about 700 instructions on every leaf it looks at** (two thirds of all
   leaves), 3.0-3.5 % of the encode, in three implementations (eager inputs 562 + 215, cheaper
   arithmetic, then inputs computed only on the tree's path: 71 an input, 134 for the four
   cells' statistics, 237 for the walk). A 16x16 leaf at this rung leaves no room for a model
   of this size; the code needs to be a few compares on two or three loads.
3. **Recall.** At a leak worth +0.3 % BD the tree takes about a quarter of S1.

Under CBR part of any saving is also respent (bits saved on leaked leaves lower the quantiser).

### 2.4 What would change the verdict

- **Train and judge on the corrected static settings.** The lead-1 finding (coordinator,
  2026-12-01): veryfast with faster's zero-residual group (`h264.inter_zero_luma_scale` 1.25,
  `static_skip_chroma_scale` 1, `decision.static_zero_vector` 0) recovers 6.6 % J on videocall
  for +0.4 % CPU. On that base the same dump gives S1 30.7 %, D 3.0 % (no coded D left; D over
  S1+D falls from 14.1 % to 8.9 %), the same recall at a given share of D (48 % at 5 %), and so
  about half the quality cost for a given recall. It also raises the static rule's failed tests
  from 5.8 % to 12.7 % of leaves (drone 54 %, static 35 %).
- **The second role: declining the static rule's tests.** On the corrected base a depth-8 tree
  avoids 57 % of the failing tests while declining 2 % of the passing ones (AUC 0.95; drone 72 %,
  static 79 %). A wrong decline costs CPU only (the leaf is decided and still ends in skip). At
  about 1,300 instructions a test this is about 1 % of the encode overall and 3-5 % on
  still-camera and drone content, if the guide itself is cheap.
- **Overhead under about 100 instructions a leaf**: generated code rather than a table walk, at
  most four or five inputs, a fixed path for the 2x2-cell leaf, and a one-load prefilter (a
  skipped left, above or co-located leaf). With that, and the corrected base, the arithmetic
  is about 2-4 % CPU for +0.3-0.5 % BD, slope 0.1-0.2. That is an estimate, not a measurement.
- **A per-clip operating point** through the threshold controller: every decline that is then
  decided shows whether it was S1, so the evidence is free. The offline tree gives the ranking,
  the controller the threshold.
- Inputs that see the intra and coded D leaves need pixels (a DC or Hadamard test of the skip
  residual, an intra SATD), which is the cost the guide exists to avoid; a cheap alternative
  check after the test (direction 3) saves little at this rung because the ranking of three
  candidates is most of a would-be-skip leaf's 2,100 instructions.

## 3. A learned sub-pel refinement gate

Dump inside the decision (2.6 M decided leaves): the skip vector wins the ranking on 85 % of
them; `skip_no_refine` stops 52 % of those; 37 % of decided leaves run refinement above its
gate, and 39 % of those refinements move the winner, gaining 15 % of the block's cost on
average. Refinement and the exact re-rank are about 12 % of the encode on a videocall clip, so
a perfect "will not move" predictor is worth about 4.5 % at no loss.

Held out, share of refinement's gain lost when the lowest-ranked share of refinements is skipped:

| skipped | value model (boosted trees, ranking costs, vectors, texture, λ) | winner distortion over λ (today's gate's order) |
|---|---|---|
| 30 % | 1.4 % | 1.4 % |
| 50 % | 3.1 % | 3.9 % |
| 60 % | 5.0 % | 6.3 % |
| 70 % | 8.2 % | 9.8 % |

The classifier's AUC is 0.83. The best model is about 20 % better than the hand order, whose
levers cost 0.57 (`skip_no_refine_lambdas` 0.5) to 1.56 (`subpel_skip_variance` 48) on 11-30.
A fifth off those slopes does not reach 0.35. Not built. The same paired evidence could make
the skip-refine gate a threshold-controller tool (an online per-clip threshold); not tried.

## 4. Second round (2026-12-01, later): cheap guide, the decline role, the corrected base

Asked for by the coordinator after the first write-up. All free again (PC callgrind, 8 clips,
16 frames; PSNR-YUV BD on the 22 held-out clips, 88 points). "Corrected base" is veryfast with
faster's zero-residual group (`h264.inter_zero_luma_scale` 1.25, `h264.static_skip_chroma_scale`
1, `decision.static_zero_vector` 0), set by parameters: it had not landed when this was measured.

### 4.1 The offer role, rebuilt cheap, on the corrected base: still fails

Greedy input selection on the corrected base: the cells' largest zero-vector SAD over the step,
then how the left, above and above-left leaves were coded. Those four give 42.9 % of S1 at 5 %
of D with a depth-8 tree, more than all 18 inputs on this base (38-40 %); further inputs add
nothing. The guide was rebuilt on them: a depth-6 tree as generated nested compares (62 leaves,
`probe/gen.py`), one outcome grid with a border instead of three, no search or vector inputs.

| confidence at least | offline: S1 caught / D leaked | BD | instructions |
|---|---|---|---|
| 0.85 | 21 % / 1.5 % | +0.11 % (se 0.06) | +2.28 % |
| 0.80 | 31 % / 2.5 % | +0.14 % (se 0.09) | +1.94 % |
| 0.70 | 55 % / 9.0 % | +0.51 % (se 0.19) | +0.88 % |

Quality cost per unit of recall did halve on the corrected base, as section 2.4 expected. CPU
still did not come: the guide costs about 2.2 % of the encode (the classes where it offers
nothing: +1.9 to +3.1 %). Per call, by callgrind: 229 instructions for the inputs and the tree
(12,073 calls on the profiled clip), 168 + 85 of `memset` to record an outcome, about 100 a
leaf of glue in the leaf coder. The under-100 target was not met.

It was not chased further, because the saving itself is too small: at 0.70 the guide removes
about 1.3 % of the encode (crowd -3.2 % net, videocall -0.8 %) for +0.51 % BD. With FREE
inference that is a slope of about 0.4 against the rung's 0.35; at 0.80 about 0.3 % saved for
+0.14 %. No inference cost makes those pass. The offer role is closed at H.264 veryfast.

Cost-weighted labels were not fitted. The dump for them exists (the skip vector's ranking cost
beside the decision's, `PAIR=1` in `probe/lg.py`), but weights only change which D leaves leak;
they cannot raise the 1.3 % ceiling above.

### 4.2 The decline role is a one-compare rule: `decision.static_skip_texture`

Which static-rule tests fail is carried by one ratio: the leaf's mean 8x8 cell texture (summed
squared deviation) over the squared quantiser step. Pre-analysis calls a cell static against a
noise-aware bound on the source; the test asks that the residual against the reconstruction
quantises to nothing, and texture finer than the step rarely does. Offline on the corrected
base (34 % of leaves are tested, 35 % of those tests fail):

| decline when texture > k step² | failing tests avoided | passing tests declined |
|---|---|---|
| k 2 | 77 % | 9.9 % |
| k 4 | 68 % | 5.7 % |
| k 8 | 56 % | 3.0 % |
| depth-8 tree, 18 inputs | 57 % | 1.8 % |

A fitted tree is barely better than the single compare, so the engine got the compare
(branch `static-skip-texture`, one commit on main, off at 0, clippy clean, NOT landed in any
preset). Measured:

| base | k | instructions | by class | BD |
|---|---|---|---|---|
| H.264 veryfast, corrected | 4 | -0.58 % | drone -3.2, static -2.9, bodycam -0.5, others +0.1 to +0.6 | -0.02 % (se 0.01) |
| H.264 veryfast, corrected | 8 | -0.47 % | drone -2.4, static -2.8 | -0.01 % (se 0.01) |
| H.264 faster, as shipped | 4 | -0.40 % | static -2.6, drone -1.3, lowlight +0.7 | 0.00 % (se 0.01) |
| H.264 faster, as shipped | 8 | -0.41 % | static -2.4, drone -1.1 | -0.01 % (se 0.01) |
| H.264 veryfast, as shipped (2x bound) | 8 / 16 | +0.76 % / +0.54 % | the test rarely fails there | not measured |
| HEVC faster | 4 / 8 | +0.07 % / +0.08 % | no effect | not measured |

The rule itself still costs about 0.2 % (k 64, which declines nothing: +0.22 %; +0.5 to +0.6 %
on lowlight and pan, where most leaves are static). The first version cost 0.4 %: the generic
cell loop was auto-vectorised with about 150 instructions of set-up a leaf, found in the
disassembly; a two-cell row path removed half of it.

This is a small, real candidate (score about -0.2 at k 0.35 in instructions) for H.264 faster
now and veryfast once the corrected static settings land. It is not adoption evidence: no
timed encodes, no c8g, no J. It should ride in the same sized screen as those settings.
AV1, VP9, AV2 and VVC were not measured.

## 5. Conclusions

- At H.264 veryfast a macroblock costs about 10,000 instructions and the work a pre-decision
  predictor can remove on a would-be-skip leaf is about 2,100. A per-leaf model has to cost
  well under 100 instructions to matter, which rules out anything like the NNUE kernels and
  most of a depth-8 tree. The earlier attempts failed on the same arithmetic at slower rungs.
- The separable part of the problem is small: 48 % of S1 at 5 % of D with the best model, and
  six more free inputs did not move it.
- The larger, cheaper finding is in the settings: the loose zero-residual bound is what makes
  the skip test unsafe (D), and correcting it is worth more J than any guide.
- That round was run (section 4): the offer role fails even with free inference; the decline
  role reduces to one compare worth about 0.4-0.6 % of instructions. Candidate for a cheap re-screen: the 2026-11-22 int8
  motion-effort gate (branch `archive/feature/gemini-learned`), the one earlier attempt never
  measured properly; it shares these per-block SAD inputs.
