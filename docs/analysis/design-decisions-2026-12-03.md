# Design decisions and their evidence, 2026-12-03

The owner's decisions of the day on the skip test, the input path and the single analysis
path, with the measurement behind each. Quoted lines are the owner's words. Figures are from
the agents' reports of the day; the records and scripts are under
`~/nanocodec-data/scratch/{skip-analysis,early-static2,slowdown-1202,loss-clips,recon-hevc}`.
Where a figure is a fast loop it only ranks; screens are named as screens.

## 1. The skip test

### What it is

- "The 'fast option' is do a skip test first": the test runs **before** the partition plan
  and any mode decision, as one engine mechanism for every codec. The codec supplies its
  skip vector, its prediction at a vector, its rate estimate and its skip syntax.
- It is a test **at the codec's skip vector**. A test at (0,0) only "is not a skip test, it's
  a static background test: a completely different thing"; the static case is the skip test
  when the skip vector is zero.
- It runs on **every 16x16 first**: "then 32x32 skip, 64x64 skip are just when all those pass
  for subblocks with the same vector." Blocks that fail go to the normal path.
- "Most important it's a simple uniform clean design. It's pointless to overfit something
  weird at this stage." One rule, one preset parameter, no codec or frame special case.

### The rule (v1), cheapest level first

`decision.early_skip = m`, the multiple of the codec's dead zone (0 = off; HEVC's pins at 1 keep
their meaning). Built on branch `work/skip-analysis` (a5377117b, not on main: its screens are in
docs/handoff/fast-analysis.md "The skip test measured offline on the whole pool"). Corrected
2026-12-03 afternoon: the error-in-lambdas form first written here
was tried in real encodes and withdrawn (below).

1. **Free reject**, before the skip vector is computed: no analysis match against the picture
   the block predicts from, or the search's own SAD already over 2 of the codec's 4x4 bounds a
   4x4 block (it cannot pass).
2. **The free comparison** (owner: "the skip should only be chosen if the 'already known'
   0-residue RD cost of the best integer pixel is not less ... this is a 'free test'"): the
   candidate's luma SAD must not exceed the analysis search's best whole-sample SAD. **SAD
   only**: a rate term credited to the skip (SAD + sqrt(lambda) x mode bits) was measured in
   real encodes to lose 3-6 % on moving and dark clips, and is withdrawn. Nothing is read where
   the candidate is the search's vector; a candidate further than a sample from it is not
   offered.
3. **The residual quantises to zero at the candidate**: 4x4 SADs within the codec's dead-zone
   bounds accept (H.264's shipped static test keeps what it already accepts); the
   half-resolution Hadamard (`Dsp::half_hadamard_row_peaks`), DC and AC within `m` dead zones,
   decides only what the SADs do not.

The block's views of source and reference are fetched once for every level (exact; it halved
the cost of a declined moving macroblock, which was mostly wrappers re-fetching plane views).

### Evidence (offline replay, 5 clips x 2 rates, every block asked at its skip vector)

Accepted share of area / same-frame J lost:

| Form | H.264 | HEVC | AV1 |
|---|---|---|---|
| Quantises to zero at the skip vector, no comparison | 84.0 / 6.77 % | 67.8 / 2.61 | 59.0 / 2.10 |
| ... with the SAD comparison | 59.7 / 0.497 | 50.7 / 0.441 | 45.1 / 0.362 |
| Error <= 16 lambda, no comparison | 50.5 / 0.147 | 38.6 / 0.693 | 47.2 / 1.680 |
| Error <= 16 lambda, SAD comparison | 36.4 / 0.002 | 29.7 / 0.022 | 35.2 / 0.087 |
| Error <= 16 lambda, comparison with the rate term (withdrawn) | 49.0 / 0.041 | 33.9 / 0.044 | 40.5 / 0.151 |
| No residual test, comparison only | 68.5 / 2.58 | 72.1 / 4.04 | 70.5 / 3.49 |

- The comparison is the largest lever and is free; it does not replace a residual test.
- The wrong accepts are not near-threshold residuals: 94 % of H.264's were coded by the full
  path at **another vector**, residual-free or nearly, for a median 7 bits. "Quantises to zero
  at the skip vector" says the residual is not worth coding there, not that no other vector
  is better.
- (Offline only, superseded by real encodes: with the error bound in place the Hadamard lay on
  the same trade curve as a smaller `k`. The error bound is withdrawn; the Hadamard is v1's
  last level.)
- A SAD screen cannot confine a Hadamard to a small band: the absolute SAD rejects decide
  0.2-1.4 % of area, SAD accepts 6-22 %, and 42-64 % would reach it.
- Block size: in every 64x64 codec 29-54 % of the skip ceiling sits in 32x32 and 16x16 leaves
  (HEVC faster T0: 64.0 % of area skippable, 30.5 points of it below 64x64), which a
  64x64-only offer cannot reach. Owner: "isn't it obvious the benefit is larger for the
  smaller blocks?"
- Frame role: no case for a role switch. In same-frame terms a plain accept costs disposable
  frames more of their own J (H.264 with the comparison: T0 0.22 %, T1 0.48, T2 0.96).

### What was tried and withdrawn

- **The error bound in lambdas** (the skip's squared error within `k` lambda a 16x16, behind
  the comparison; the first v1 above). The offline replay ranked it far ahead of the dead-zone
  test; real encodes (H.264 veryfast fast loops, 12 clips, instructions) said the opposite:
  score k = 4 +0.92, k = 8 +0.26, k = 16 +0.21, k = 32 +0.61, against -1.90 for the dead-zone
  form. 16 lambda a 16x16 accepts residuals that do not quantise to zero.
- **A rate term in the comparison** (SAD + sqrt(lambda) x the codec's mode bits): lost 3-6 %
  J on moving and dark clips in real encodes (H.264 veryfast fast loop dJ +1.86 % against
  +0.12 % SAD-only).
- **Ranking residual tests offline**: the replay's J is in the encoder's own lambda on one
  frame and misranks residual tests. An offline choice needs one real-encode table before it
  is called better.
- **Zero-vector test at a SAD scale of 2** (64x64 unit): failed its screens (HEVC faster dJ
  +1.15 %, dCPU -3.34 %; H.264 veryfast +1.37 / -6.36). Every SAD scale traded on the front's
  own slope.
- **Hadamard band on the 2x2-downscaled residual as the only residual test**: cut the loss
  3-10x against a SAD scale of 2 offline; it is now v1's last level, behind the 4x4 SADs.
- **Offer only at the largest block**: the measured reason the test saved little outside
  HEVC; replaced by the 16x16 grid.
- **Non-base frames only** (AV1 veryfast): screened worse (+0.36) and withdrawn. Owner:
  "restricting to non base frames was a horror bodge"; "you can't 'randomly special case' off
  things without a compelling written reason."
- **openh264's neighbour / co-located skip gate**: true on 94-99 % of our area, so not a
  gate. **Its predicted-SAD accept**: loses 0.15-0.19 % J on still CCTV.
- **A refusal when the skip vector is not zero**: replaced by testing at the skip vector.

### State on main

- `83c0592c6` the engine test (zero and moving candidates, `predict_at` in six codecs);
  `d6fd07695` H.264 fix. Switched on by screen at HEVC faster (`bca073540`: dJ +0.09 %, dCPU
  -2.34 %, score -0.63 [-1.00, -0.31]) and HEVC fast (`0e4b866a7`: +0.15 / -3.20 / -0.65
  [-1.06, -0.29]); HEVC medium, AV1 veryfast, VVC faster, AV2 faster, VP9 veryfast and H.264
  veryfast did not pass in that form. The v1 rule above replaces that form; its H.264 screens
  and pins: docs/handoff/fast-analysis.md, "The skip test on H.264".

### The ladder after v1 (owner's direction; not built)

1. **Accept** (v1): H.264 first ("the easy win should be h264"; "I'm fine if it
   comes out neutral for AV1 at this point").
2. **Sub-sample refinement after acceptance**: "for higher quality modes we can use skip
   decision to bypass all mode decision EXCEPT small refinement around the skip vector".
   After the comparison 83-94 % of the remaining loss is within half a sample of the skip
   vector (quarter-sample in the 64x64 codecs); it pays only above `k` = 16. Whole-sample
   alternatives are already known from the analysis, so only sub-sample positions are
   evaluated.
3. **Refine only where neighbouring predictors disagree** (owner's heuristic): on H.264 it is
   true on 17.4 % of accepted area and holds 59.3 % of what a half-sample refinement recovers.
4. **Other skip / merge candidates** with the same test: 11-31 % of area is coded
   residual-free at a vector other than candidate 0.

### For the 64x64 codecs (accepted for now)

- An inner 16x16 has no real skip vector before its superblock is coded (each codec's
  predictor reads neighbours that do not exist yet). v1 tests every 16x16 of a superblock at
  the **superblock's own skip vector** and confirms each kept block at coding time.
- A superblock with some 16x16s skipped needs the partition planner to accept pinned blocks:
  the one new piece.

### Parked until v1 works

"It doesn't avoid our analysis motion search ... this needs separate work to make the analysis
motion search properly adaptive in a codec-independent way, where it's currently a messed up
patchwork. It might make sense to have the STATIC (0 MV) form of the skip detection run
before / as the first part of the analysis ... lets leave this for AFTER we have a working v1."
The "missed integer" share (3-9 % of the loss) "will be fixed in the optimization of the ME
analysis; for smooth / BG regions we would be better doing a denser search around the smooth
motion and cutting the wide search."

## 2. The input path

- Design (owner): reference the original pixels in place wherever that works; only the block
  in the padding-to-block-size edge case is served from a small copied block, in common code,
  **built on demand and cached** for the frame. "SW prefetch never works, it's not remotely
  portable." "Pipelines are supposed to be done in block chunks passes ... to maximize data
  reuse / predictability."
- What had been built instead: the fetch copied the whole requested area whenever any part
  overhung the input. On a 404-wide clip (coded 408) the frame was copied about 4.2 times per
  frame. Release 0.12.0 measured 1-3.5 % slower than the day before with identical streams
  (c8i HEVC faster +6.0 % CPU); the reference encoders moved under 0.5 %, so it was the build.
  Same binary, file in place against the same file streamed: user cycles +3.7..+9.7 %.
  Instruction part: all of it the fetch copies (+2.77 % at 404x720). Cycle part: first-touch
  cache misses in the first readers of the source (about 11k DRAM fills a frame against a
  12,150-line frame). Not page faults, not dTLB.
- Decisions on the edge block: lead-in of 2 luma / 1 chroma samples for three readers, a
  clamp for the intra estimate, parts for the VVC key planner; block size 64, 128 for VVC,
  chroma at the codec's block size; the motion search keeps reading its overhanging superblock
  row for now (81,920 bytes a frame at 1280x720: the padding case).
- No full-resolution input is retained. Removed: the analyzer's two bordered pictures
  (`7d145e80b`, 3.7 MB per analyzer at 720p), the scaler's and spatial layers' copies
  (`d1a59e58e`), the look-ahead's frame copies (half level instead; approved: "yes,
  obviously"), the "write your frame into our buffer" interface (`source_mut` /
  `encode_written`; "this is a stupid interface"). NV12: one 32-row buffer, converted once
  per band. Proof test `ad28c4a31`: the caller's buffer is overwritten after each call.
- Open: the pass-order table (which pass touches the source when) for the cycle part.

## 3. The single analysis path

- `81c79b7a3`: every codec and preset analyses against the reconstruction; scene questions
  are answered from 2x2-downscaled input levels through `Scene`, residual questions through
  `Residual`; the source path, sampled rows, even-row pre-analysis and the extra pyramid modes
  are deleted. Owner: "We WILL NOT have a random mishmash of old crap left."
- Against released 0.12.0 (fast loop, instructions): 13 of 18 arms better; HEVC faster -1.45
  and AV1 veryfast -1.90 clearly; AV1 slower, the three AV2 rungs and VVC medium worse.
- The losses, by measured cause: H.264 veryfast on two still clips: the first key is one QP
  coarser since the every-4th-row frame sample went (0.12.0 with it off reproduces main byte
  for byte); slow rungs: layer propagation's scene input (gains on the pre-switch build,
  loses on main); ducks: the noise estimate is starved on moving texture (measured on 1 of 59
  frames; sigma stays at 4.9 where 0.12.0 fell to 2.4), which doubles the static limit.
- Limits re-derived on the 29 fit clips: the two compensable limits 0.68 -> 0.40; the
  noisy-still compensable limit 0.2 -> 0.03; the camera-motion limits unchanged at 2.0 and 16.
- Static rule (3.8 M cells): `4 L <= T` false static 14.0 % / missed 0.04 %; `6 L` 4.15 /
  3.95 (unbiased); not changed until the noise estimate is fixed.

- Layer propagation counts what the coded frames carried (landed from work/prop-forecast): the
  forecast of each base cell is the share of it the last period's coded frames carried, chained
  along their coded vectors through the primary reference, the secondary (the cadence base
  itself) and compound halves, each block keeping `1 - residual / intra` of its reference (1 for
  a skip), averaged (memory 0.5) and mapped by one line fitted offline (0.2244 + 0.7055 x,
  `reuse_calibration.py forecast`, re-fit target `propagation-forecast`); strength 0.8 wherever
  the term runs (main's offset scale). It replaces the analysis-cost MB-tree estimate and the
  scene-match pass (1 MB a 720p encoder). One engine record of the coded blocks serves it and
  the reuse term. Binary carries lost on the whole pool (skip-only +4.75 % at AV1 slower,
  any-inter +2.50 %); the offline gate that predicted the pool was agreement with main's
  per-cell offsets, not correlation with realised reuse. Adopted under the shared-mechanism
  allowance (HEVC slow -0.42 [-0.93, +0.11], AV1 slower -0.12 [-0.54, +0.30], c8i, 63 clips
  each; plain rule upper bounds +0.05 / +0.25). Detail: docs/handoff/static-detect.md "Layer
  propagation from the coded frames".

## 4. Working rules restated by the owner today

- "You MAY NOT redesign what you have been told WITHOUT CHECKING WITH ME FIRST."
- "If you think there is a better design, tell me so, you should neither mindlessly agree nor
  silently build something else."
- "ACTUALLY LOOKING at the details of where this is worse, figuring out the decisions it got
  wrong and fixing in an offline test - STOP 'randomly guessing'."
- "Stop inventing new mechanisms for everything, strongly prefer single unified solutions done
  once, centrally, and re-using those statistics. A new or per codec thing needs to have an
  explicit justification."
- "It doesn't need to be perfect we can improve it later."

## 5. The analysis search and the fast skip as one whole (owner's answers, 2026-12-03)

Answers to the open questions of the analysis + skip proposal
(`docs/analysis/analysis-skip-holistic-2026-12-03.md`, draft, under review):

1. **The background-refinement model runs at every codec and every rung**: "yes use the model
   ALWAYS, make the model cheap, getting static right is so important it should pay for
   itself". No rung runs with `reuse.rs`'s state off (H.264 veryfast ships
   `persist.reuse = 0` today); the design states its per-block cost and how it is made cheap,
   and the evidence shows it pays for itself at veryfast.
2. **Search reach against reference distance, radii, recovery depth**: "the answer is the
   same as any other, yes, if it improves the overall score for those settings? We already have
   a way of understanding compute/quality trade off, why not use it?" Every such setting is a
   candidate judged by the rung's score dJ + k x dCPU (k from `eval/configs/front_k.json`),
   offline first, then confirmed; per rung the setting that minimises the score, not a menu.
3. **Recovery for complex blocks**: "I assume b is better but that's something to test": the
   stepping walk as the only recovery (today's hierarchical search deleted) against keeping
   today's search as the last rung, in the closed-loop replay, on the whole pool and on the
   hardest content (bodycam, pan, lowlight, texture, distance-4 frames); the walk wins unless
   it is measurably worse there.
4. **"Fully refined"**: "means it would not be chosen to be improved at the current QP anyway
   (I assume)": one predicate, the refinement decision evaluated at the current frame's
   quantiser (the refinement model would not spend bits on the block now), shared by the static
   check, the skip accept and the refinement path, so they cannot disagree.
5. **One static rule** (coordinator, from the planner-fit agent's measurement): the static
   check is the same rule as the static / zero-vector gate whose normaliser (reference coded
   error, step, noise) the planner-fit agent is proving on the whole pool; the one-path switch
   replaced AV1 medium's rate-relative rule by a rate-blind scene rule and moved the static
   share in opposite directions by content (drone 41 -> 88 %, crowd 19 -> 3 %).
