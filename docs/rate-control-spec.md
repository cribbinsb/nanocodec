# Rate control: what stable, reasonable behaviour is

The yardstick for our real-time CBR rate control. Every requirement below is checked by
`tools/dev/rc_stability.py` from the encoder's `--rate-log` and `--sse-log` and from the source
frames; the checker's own definitions live in `eval/nceval/rcspec.py`. Owner's brief
(2026-12-05): "no wild swings, no huge misses on frames, it needs to be basically stable. If it's
not this is a bug"; "we don't need to be better than average really: I am mainly concerned about
huge unnoticed errors".

**Two tiers.**
- **Gross (G):** hard pass/fail. A gross error is one no competent CBR encoder makes on the same
  input: a frame many times its prediction or allowance, a chunk several times its neighbours
  with no content change, a multi-dB quality collapse, a limit cycle, a stream far off its rate,
  a structure switch that derails the level, a buffer overrun. None may pass unnoticed.
- **Evenness (E):** "no worse than typical". A distribution over a run (per clip, codec, preset,
  structure), compared with the reference encoders run under the benchmark's own CBR conditions
  on the same clips and rates (x264 veryfast zerolatency, openh264, SVT-AV1 M12 RTC, libvpx VP9
  cpu9; `nceval.fairness.command`). A run fails E when it is worse than the worst reference on
  the same clip and rate by the stated margin.

Thresholds marked *(cal.)* are set from the reference calibration in "Basis" below; until that
table is filled they are provisional first-principles values.

## Definitions

- **Conditions:** the benchmark's CBR conditions (`nceval.fairness.own_conditions("cbr")`): 1 s
  buffer starting full, peak = target, `--strict-buffer`. `T` target bit/s, `F` frame rate,
  `d = T/F` the drain per frame, `B = T` bits the buffer capacity.
- **Chunk:** four coded frames on the encoder's chunk grid: frames `k+4j .. k+4j+3` after key `k`
  (`chunk.rs`). A **key chunk** contains a key. A chunk's **bits** are the sum of its frames'
  bits; its **quality** is PSNR-Y of the chunk's summed luma SSE (`--sse-log`), so a chunk's value
  is cadence-neutral.
- **Prediction** `p_f`: the `predicted_bits` column, the controller's forecast of frame `f` at
  the quantizer it chose, including any planned boost (key, first-key refinement, high-quality
  cadence frame). A boost the prediction leaves out counts as a miss: the log must state the plan.
- **Miss** `m_f = ln(b_f / max(p_f, d/4))`, and for undershoots also `max(b_f, d/4)` in the
  numerator: frames below a quarter drain on both sides are not misses (static skips).
- **Role:** key; or inter with (temporal layer, chunk start or not). Flat streams have two inter
  roles (chunk-start frame, others), L1T2 two, L1T3 three.
- **Content evidence (measured by the checker from the source, never from the encoder's own
  hints):** on the 4:1-subsampled luma, `a_f` = mean |Y_f - Y_{f-1}| (motion/change activity)
  and `h_f` = the L1 distance of the 32-bin luma histograms of f and f-1.
  - **Cut** at frame f: `h_f > 0.5` or (`a_f > 4 * median(a over the previous 8 frames)` and
    `a_f > 6`).
  - **Flash** at f: |mean luma(f) - mean luma(f-1)| > 12.
  - **Content change** at chunk j: a cut or flash in chunk j, or chunk activity
    `A_j = mean a_f` outside `[A_ref / 1.6, 1.6 * A_ref]` with `A_ref` the median of the previous
    four chunks' `A`, or any of these in chunk j-1 (one chunk to react).
  - **Steady chunk:** not a key chunk, not the first second after the first key (R8 covers it),
    and no content change.
- **QP unit:** one H.264/HEVC/VVC QP; five AV1/VP9/AV2 q-indices (the CLI's own equivalence:
  `--max-qp-step` 4 QP = 20 indices).
- **Reference median** `M_j` for chunk j: the median bits of the last eight steady chunks
  (two seconds at 16 fps and above) before j.

## Requirements

Each: definition, threshold, measurement, legitimate exceptions.

### R1 Buffer (G)
- **Over:** replaying every frame's bits through the 1 s bucket at `T`, starting full
  (`nceval.cbr_stats.replay_buffer`), the peak never exceeds 1.0 buffer. Threshold 0 overruns.
  No exceptions (owner, 2026-11-25, final).
- **Under:** undershoot is allowed (the target is a ceiling). It is a gross error only when a
  moving stream starves: the encoder-side occupancy is zero for more than 1 s continuously while
  every chunk in that second has `A_j` above the static level (`A_j >= 1.0`) and mean chunk
  quality is below 40 dB. Exception: the quantizer at its maximum (nothing left to spend on).

### R2 Long-run rate (G, with an E part)
- Achieved rate over each complete key period, or over the whole run when it is one period,
  as a fraction of `T`.
- **Over (G):** at most 1.02 (the 1 % debit margin plus a first key's loan not fully repaid in a
  short window; `rate.key_repay_seconds` 5 s).
- **Under (G):** at least 0.90 on moving content. **Under (E):** at least 0.95 and no further
  under target than the worst reference *(cal.)*.
- **Legitimate undershoot (exempt from both lower bounds):** static content, defined by the
  source: median `A_j < 1.0`; or quality already high: mean PSNR-Y >= 45 dB; or the quantizer at
  the codec's minimum on at least half the frames. Static content still has to refine: R6's
  collapse rule applies.

### R3 Frame forecast accuracy
- **Per-frame cap (G):** `|m_f| <= ln 4` (actual within 4x of prediction either way) on every
  frame, keys included. Exceptions: a frame with a cut or flash in it or in the frame before;
  the first frame of each role after a cut. The first frame of a role after the first key is
  **not** exempt: the first T0 of L1T3 has a cold model, but a forecast from the other roles at a
  known level must land within 4x (main without first-key refinement: 1.57x; Astra
  2026-12-05).
- **Distribution (E):** per role, over steady chunks: median `|m_f| <= ln 1.5` and 90th
  percentile `<= ln 2.5` *(cal.: references give no forecasts; these are first-principles, from
  main's healthy runs: median 0.07-0.20, p90 0.2-0.7)*.
- **Warning visibility:** every frame failing the cap must also be flagged by the encoder's
  own misprediction warning where the build has one (the check reports a cap failure the
  encoder did not flag as "unnoticed").

### R4 Frame size bounds (G)
- No non-key frame larger than **0.5x the last key** or than **8 drains** (`8d`, two chunk
  allowances, 27 % of the buffer). Exceptions: a frame with a cut or flash in it or the frame
  before (it is effectively an intra frame).
- Basis: competent CBR encoders' largest inter frame *(cal.)*; main's healthy runs 2.4-7.2 d;
  main's broken first T0 of fixed L1T3 9-16x prediction and larger than the key.

### R5 Bits per chunk over time
- **Gross (G):** a steady chunk with bits above `3 * M_j` or below `M_j / 3`, ignoring
  differences smaller than `2d` (a chunk's half allowance: noise on static content).
- **Evenness (E):** over steady chunks, the coefficient of variation of chunk bits, and the
  largest steady chunk over the median: no worse than the worst reference on that clip and rate
  times 1.25 *(cal.)*.
- Exceptions: none beyond the content-change rule. A periodic key's chunks are not steady; the
  chunks after it repay its loan and must stay within the gross band (the loan is spread over
  `rate.key_repay_seconds`, so a factor 3 never comes from repayment).

### R6 Quality over time
- **Collapse (G):** a steady chunk whose quality is more than **2.5 dB below** the best of the
  previous four chunks.
- **Evenness (E):** over steady chunks, the mean absolute chunk-to-chunk quality change and the
  1st-percentile chunk quality relative to the median: no worse than the worst reference + 0.3 dB
  *(cal.)*.
- **Pulsing:** the alternating component of the chunk quality series,
  `mean |q_j - (q_{j-1} + q_{j+1})/2|` over steady chunks, at most **0.6 dB** (E; an
  every-other-chunk high-quality frame is intended to show here at under that amplitude).
- **Within a chunk (report only, open question O1):** the layer or cadence swing, the median over
  steady chunks of (best frame PSNR-Y - worst frame PSNR-Y). The intended swing is the configured
  role offsets (L1T3 leaves up to +9 QP over T0, about 3-4 dB at our rates); the checker reports
  it beside the references' within-chunk swing without a verdict.
- Exceptions: content change (a harder scene legitimately costs quality at a fixed rate).

### R7 Level stability
- **Step (G):** between consecutive frames of the same inter role in steady content, the
  pre-offset level (`level_q`) moves at most **6 QP units** (above the default 4-unit
  `--max-qp-step`, so only a broken step fails).
- **Limit cycle (G):** on the series of per-chunk mean `level_q` over steady chunks: four or more
  successive reversals of direction, each step at least 2 QP units, is an oscillation.
- **Settle (G):** after a disturbance (a cut, a periodic key, a structure switch, a
  `--rate-change`), the chunk bits are back within `[M'/1.5, 1.5 M']` of the new steady median
  `M'` (median of chunks 4-11 after the disturbance) within **4 chunks** and stay there for at
  least 4 chunks unless a new content change occurs.

### R8 Start-up (G)
- Intended plan: the first key takes at most `rate.key_cap_buffer_first` (0.8 buffer); its loan
  is repaid within `rate.key_repay_seconds` (5 s).
- Thresholds: first key `<= 0.8 B` (with a 2 % allowance for headers); no inter chunk in the
  first second below `M/6` where `M` is the median chunk of seconds 1-3 (starvation), and none
  of them more than 4 dB below the key's quality; cumulative rate at 5 s (or at the end if
  shorter) at most 1.05 `T` (the loan almost repaid).

### R9 Structure independence (G)
- Same clip, codec, preset and rate in flat, fixed L1T2, fixed L1T3 and the adaptive default
  (and the integration build's scheduled alternation): the achieved rates are within **5 %
  of `T`** of each other (G) and within 2 % (E, open question O2), and the steady median chunk
  bits within 25 % of each other (G).
- A switch between structures within a stream (adaptive or scheduled) is a disturbance for R7's
  settle rule and creates no R5 or R6 gross excursion.

### R10 Recovery (G)
- After an event frame (an over-forecast frame, `m_f > ln 2`, or a starved one, `m_f < -ln 4`
  with `p_f >= d`), the stream must not over-correct: no steady chunk among the next eight below
  `M_j / 2.5` (after an overshoot) or above `2.5 M_j` (after a starved frame), and the quality of
  the next four chunks not more than 2 dB below the chunk before the event.

### R11 Determinism and recodes (G)
- The same command twice gives byte-identical streams and logs (checked on one run per codec).
- `codings` at most 3 on every frame; frames with more than one coding at most 2 % of inter
  frames in a run.

## What is NOT required
- Constant bits per frame or per chunk: chunk bits follow content (R5 asks only that an
  excursion coincides with a content change).
- Equal quality on every frame: layers and the cadence code some frames coarser on purpose
  (R6 bounds only chunk-level swings and reports within-chunk swing).
- Spending the whole target: the target is a ceiling (R2's exemptions); static content may sit
  well under it.
- Beating the references on evenness: E rules ask for "no worse than typical".
- Zero misses at a cut: the first frames after a real scene change may miss by any factor
  within the buffer.

## Open questions for the owner
- O1: the intended within-chunk quality swing of L1T3 (configured +6/+9 QP layers): report only,
  or a bound?
- O2: should flat and layered structures reach the same rate within 2 % (E) or is 5 % (G)
  enough?
- O3: static content: does an undershoot to, say, 40 % of target on a static clip at high
  quality need any lower bound?

## Basis (to be filled by the calibration run)

| Requirement | Ours, main 6aafa3184 | References (x264, openh264, SVT-AV1, libvpx) |
|---|---|---|
| R2 rate / T | coordinator 12-clip H.264 medium run: 0.936-1.000 | (cal.) |
| R3 per-frame miss | healthy max 2.7-4.5x; L1T3 first T0 9-16x | n/a (no forecasts) |
| R4 largest inter / d | healthy 2.4-7.2; broken up to 11.6 | (cal.) |
| R5 largest steady chunk / median | healthy 1.5-2.0; broken up to 6.6 | (cal.) |
| R6 worst chunk drop | 0.2-6.0 dB (content changes not separated) | (cal.) |
