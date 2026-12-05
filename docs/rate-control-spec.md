# Rate control: what stable, reasonable behaviour is

The yardstick for our real-time CBR rate control, checked by `tools/dev/rc_stability.py`
(definitions in `eval/nceval/rcspec/`). Owner, 2026-12-05: "no wild swings, no huge misses on
frames, it needs to be basically stable. If it's not this is a bug"; "we don't need to be better
than average really: I am mainly concerned about huge unnoticed errors".

**Priority: no gross error passes unnoticed.** Two tiers:

- **Gross (G), hard pass/fail.** An error no competent CBR encoder makes on the same input: a
  frame many times its forecast or allowance, a chunk several times its neighbours with no
  content change, a multi-dB quality collapse, a visible pulse, a limit cycle, a stream far off
  its rate, a structure switch that derails the level, a buffer overrun.
- **Evenness (E), "no worse than typical": a permissive outlier screen.** Distribution
  statistics of a run beside the same statistics of four reference encoders run under the
  benchmark's CBR conditions on the same clips and rates (x264 veryfast zerolatency, openh264,
  SVT-AV1 M12 RTC, libvpx VP9 cpu9; argv from `nceval.fairness.command`). Each reference's value
  is shown; a run is flagged E when it is worse than the reference median by more than the
  stated absolute tolerance. References are flat low-delay encoders: they are an external
  spend/quality baseline, not ground truth for a layered controller's roles or forecasts, and a
  cross-codec comparison is context only.

**Alerting is separate from fitness.** Every raw event past a gross threshold is an incident
row in the report, with its raw numbers, even where an exemption below means it does not fail.
Every statistic states its coverage (frames, chunks, windows judged) and an explicit
"insufficient evidence" result when nothing qualifies; nothing passes by having no data.

Thresholds marked *(cal.)* are calibrated against the references ("Basis"); until then they are
provisional. Thresholds are frozen on the calibration clips before the acceptance run scores.

## Definitions

- **Conditions:** the benchmark's (`nceval.fairness.own_conditions("cbr")`): 1 s buffer, starting
  full, peak = target, `--strict-buffer`. `T` target bit/s, `F` frame rate, `d = T/F` drain per
  frame, `B = T` bits of buffer. The test codes a constant frame rate with no timestamps: input
  frame i is presented at i/F, so coded order, input order and presentation time coincide.
- **Bits:** a frame's bits are its access unit's bytes x 8 as the encoder emits them (the rate
  log's `bytes`, every header included); the checker reconciles their sum with the stream
  file's size less the container's framing (IVF: 32 + 12 per frame; Annex-B: none) and fails the
  run on a mismatch. A held frame counts with its (all-skip) bits; a dropped frame with 0 bits.
- **Buffer replay** (`nceval.cbr_stats.replay_buffer`, the benchmark's): encoder-side occupancy
  starts at 0 (the decoder buffer full); for each frame, add its bits, compare with `B`, then
  drain `d`, floored at 0. Example, `T` = 300 kbps, `F` = 30, `B` = 300,000, `d` = 10,000: a
  250,000-bit key leaves 250,000 (0.83 B, legal), then 240,000 after the drain; a 70,000-bit
  next frame peaks at 310,000: an overrun. A rate change applies from its frame on to `T`, `d`
  and `B` (the new values drain that frame).
- **Quality:** luma SSE of every displayed picture against the source (`--sse-log`, which writes
  the shown picture, so a held frame is scored as the repeat it is). A window's quality is
  PSNR-Y of its pooled SSE over its pooled sample count; zero SSE is capped at 100 dB. The
  encoder's SSE is cross-checked once per codec against an independent decode of the stream
  (ffmpeg) on the quick tier.
- **Two grids.**
  - *Chunks* (cadence diagnostics): four coded frames from each key, `k+4j .. k+4j+3`
    (`crates/nc-encoder/src/chunk.rs`). A trailing chunk under four frames is not judged. A
    *key chunk* holds a key.
  - *Windows* (spend, quality and reference comparisons): the same four-frame spans laid from
    frame 0, ignoring keys, identical for every encoder of a clip. With a constant frame rate a
    window is 4/F seconds of source time.
- **Forecast:** the controller's pre-coding prediction of the frame's bits at the step it chose,
  including any planned boost (key, first-key refinement, high-quality cadence frame): a planned
  boost has its own predicted cost, never a blanket exemption. The forecast is scored against
  the **attempt it priced**: the first coding (`first_coding_bits` where `codings` > 1),
  separately from the kept packet. A missing, negative or non-finite forecast is a trace
  failure.
- **Miss:** `m = ln(max(actual, d/4) / max(forecast, d/4))`, reported with the raw bits, raw ratio
  and excess in drains. Below a quarter drain on both sides there is no miss (static skips).
- **Role:** key; otherwise the frame's (temporal layer, chunk position, chunk parity). Where the
  log carries them (see "Trace fields"), the active structure, effective offset, reference
  distance and model slot refine the role.
- **Content evidence**, measured by the checker from the 8-bit source before any encoding,
  frozen per clip and shared by every arm and encoder:
  - the luma plane point-sampled every 4th sample on both axes (phase 0); per frame f: `a_f` =
    mean |Y_f - Y_{f-1}|; `h_f` = L1 distance between 32-bin luma histograms normalised to
    probability mass (range 0..2); `y_f` = mean luma;
  - **cut** at f: `h_f > 0.5`, or `a_f > 4 x` the median of `a` over the previous 8 frames and
    `a_f > 6`;
  - **flash** at f: `|y_f - y_{f-1}| > 12`;
  - **activity shift** at window w: its mean `a` outside `[1/1.6, 1.6]` x the median of the four
    windows before, unless both are below the static level `a < 1.0`;
  - **content change** at window w: a raw cut, flash or activity shift in w or w-1 (the raw
    predicate, never the extended mask). Exemptions apply to the affected windows only.
  - The report states, per clip, the count of exempt windows and the longest unexempted
    interval; a clip more than 30 % exempt is reported as weak evidence.
  - **Steady:** a window or chunk with no key, no content change, outside the first second.
- **Fully resolved static** (owner, 2026-12-05: static undershoot "is not a bug if it's fully
  resolved"): a window that is static by the source measure (`a < 1.0`) **and** either at or
  above 45 dB PSNR-Y, or coded at the codec's finest permitted step. A static window still below
  that quality and above the finest step is not resolved: bits were available to improve it.
- **QP unit:** one H.264/HEVC/VVC QP; five AV1/VP9/AV2 q-indices (the CLI's `--max-qp-step`
  convention; used only for the slew bound below).

## Requirements

### R1 Buffer (G)
- **Overrun:** peak replay occupancy above 1.0 B on any frame. Threshold 0. No exemption
  (owner, 2026-11-25, final): a cut excuses a forecast, never an overrun.
- **Starvation:** a 1 s span of windows that are all moving (not fully resolved static) whose
  bits total under 0.25 T while their quality is under 40 dB and the step is above the finest.
  Underspend at the finest step is legitimate; at the coarsest it is not.

### R2 Long-run rate (G, E)
- **Over (G):** over the whole run (at least 5 s), achieved rate at most **1.01 T**. Complete
  warm key periods (not the first, at least 5 s, not interrupted) are also held to 1.01 T;
  short or forced periods may spend banked credit and are reported only.
- **Under (G):** over the moving windows only (all windows that are not fully resolved static),
  bits at least **0.90 x** their duration at T. Static windows that are fully resolved are
  excused one by one; one that is not resolved counts as moving. **(E):** at least 0.95, and no
  more than 0.03 T below the reference median.

### R3 Forecast accuracy (G, E)
- **Gross miss (G):** a frame whose first attempt misses its forecast by more than **4x** either
  way (`|m| > ln 4`), keys included. Exempt (still an incident row): a frame in a content-change
  window, and the first frame of each role after a cut. The first frames of a role after the
  first key are not exempt: the cold first T0 of L1T3 must land within 4x (main with first-key
  refinement off: 1.57x; on: 8.82x; Astra 2026-12-05).
- **Cold vs warm:** first and second frames of each role after every key, and the first cycle
  after each structure switch, are reported separately (signed mean miss and
  sum(actual)/sum(forecast)); a cold slot worse than 2x in either direction on average over a
  run is a gross failure (catches a cold slot priced at the average budget: Astra finding 2).
- **Kept packet:** a retried frame's kept packet is scored against the kept attempt's forecast
  where logged; else reported only.
- **Bias (E):** per role over steady frames, median `|m|` at most ln 1.5 and the 90th percentile
  at most ln 2.5, and the signed mean of `m` within ±ln 1.25. References give no forecasts;
  these come from main's healthy roles (median 0.07-0.20, p90 0.2-0.7).
- **Unnoticed:** where the log has the encoder's own misprediction flag (`mispredicted`), a gross
  miss the encoder did not flag is reported as "unnoticed" (a G failure).

### R4 Frame size (G)
- A non-key frame outside a content-change window larger than **0.3 B** (0.3 s of channel at
  any frame rate) or larger than the last key. Every non-key frame over 0.15 B is an incident
  row with its ratio to the key, to its forecast and in drains.
- Basis: Astra's saved traces: L3 frame 8 at 0.32 B, 1.09x the key (fails); L2 frame 4 at 0.19 B,
  0.65x the key (incident). Main's healthy largest inter frames: 0.08-0.24 B *(cal.)*.

### R5 Spend per window (G, E)
- **Gross (G):** a steady window whose bits are above **3x** or below **1/3** of `M`, the median
  of the previous eight steady windows in the same steady stretch (at least three needed; a
  stretch ends at a content change; key windows are skipped, not stretch ends), and differ from
  `M` by more than 2d. Fewer than three earlier windows: not judged (counted in coverage).
- **Evenness (E):** over steady windows, the coefficient of variation and max/median of window
  bits, no more than the reference median + 0.15 (CV) and + 0.5 (max/median) *(cal.)*.

### R6 Quality over time (G, E)
- **Collapse (G):** a steady window more than **2.5 dB** below the best of the previous four
  steady windows of the same stretch (never a key window). A run whose steady quality sits
  under the reference median by more than 3 dB on the same clip and rate is a gross incident
  (catches "poor and stays poor"; same-codec references only, context otherwise).
- **Layer and cadence pulse (G, E)**, the temporal-layer analogue of the key-frame pulse
  (owner, 2026-12-05: "we already have clear pulsing guidelines for I-frames, something
  similar should apply for temporal layers"). The key pulse is `nceval.jreal.periodic_pulse`:
  the key's PSNR-Y minus the median PSNR-Y of up to `PULSE_NEIGHBOURS` (8) non-key frames
  before it, averaged over the later keys. The layer pulse reuses that function unchanged with
  every chunk's first frame (the T0 / high-quality frame) in the role of a key: the jump of each
  steady chunk's first frame over the non-first frames before it, averaged over the stream, and
  separately for even and odd chunks (the period-8 cadence). The sag is the same first frame
  minus its chunk's last frame (`periodic_levels` gives both sides). Limits:
  - G: the layer pulse at most **2.0 dB** and never more than the same stream's periodic-key
    pulse + 0.5 dB *(cal.: competent encoders' key pulse)*;
  - E: no more than the references' pulse on the same grid + `PULSE_WORST_CLIP_DB` (0.5 dB, the
    key-pulse guard's worst-clip tolerance, `nceval.jreal`).
  - The split of bits and quality between layers is otherwise unconstrained (owner): only the
    visible pulse is bounded.
- **Chunk-scale oscillation (G):** over a steady stretch of at least eight windows, the
  alternating component of window quality, `mean |q_w - (q_{w-1} + q_{w+1})/2|`, at most
  **0.75 dB**; E against the references + 0.25 dB.
- **Flicker (E):** `nceval.jreal.window_flicker` on per-frame PSNR-Y, no more than the reference
  median + 0.25 dB.

### R7 Level stability (G)
- **Slew:** the logged pre-offset level (`level_q`) moves by more than **6 QP units** between
  adjacent frames in steady windows (the default `--max-qp-step` is 4).
- **Limit cycle:** on per-window mean level over a steady stretch, four or more successive
  direction reversals, each at least 2 QP units.
- **Phase lock:** within steady chunks of one structure, the spread of the mean level by chunk
  position (0..3) above 2 QP units: the level itself oscillating with the role (Astra finding
  4: the hint applied to every role makes the level move by role).
- **Applied offsets:** where the trace logs the effective offset, the applied step minus the
  level equals the configured role offset ±1 unit on every steady frame (Astra finding 5;
  insufficient evidence until the field exists).
- **Settle:** after a disturbance that keeps the content (a periodic key, a structure switch, a
  rate change), window bits return within `[M/2, 2M]` of the **pre-event** median `M` (frozen,
  scaled by the new/old target on a rate change) within **4 windows** and stay there for four;
  after a cut, within 4 windows of the post-event median of windows 4-11 *and* with quality no
  more than 1 dB under the pre-cut level unless the source's activity rose. An interrupting
  disturbance or a short tail censors the measurement (reported, never a pass).

### R8 Start-up (G)
- First key at most **0.8 B x 1.02** (`rate.key_cap_buffer_first`; 2 % relative for headers).
- No window in the first second below `M/6`, `M` the median of the steady windows of seconds
  1-3 (where they exist; otherwise insufficient evidence), and none more than 4 dB under the
  median quality of those windows.
- Loan repayment: the logged `key_loan_bits` reaches at most 10 % of its peak by 5 s after each
  key (`rate.key_repay_seconds`); the rate at 5 s is reported beside it.

### R9 Structure independence (G, E)
- Same clip, codec, preset and rate, flat / fixed L1T2 / fixed L1T3 / adaptive (and the
  integration build's scheduled alternation): moving-window rates within **5 % of T** of each
  other (G) and within 2 % (E, reported) (coordinator, 2026-12-05).
- **Switches:** at each structure switch inside a stream (adaptive or scheduled), the first
  four windows after it neither exceed R5's band against the pre-switch median nor drop quality
  by more than 1.5 dB against the pre-switch windows, and R7's settle holds (Astra finding 3:
  stale level and slots at a switch). Where the build can schedule them, both directions
  flat<->L1T3 are coded from a common prefix and compared with the unswitched arm.

### R10 Recovery (G)
- After an event frame (first attempt over 2x its forecast, or under 1/4 with forecast >= d),
  against the median `M` of the steady windows before the event, frozen: none of the next eight
  steady windows below `M/2.5` after an overshoot or above `2.5 M` after an undershoot (no
  over-correction), and the next four windows' quality no more than 2 dB under the window before
  the event.

### R11 Determinism and recodes (G)
- The same command twice gives identical stream bytes and identical rate logs apart from the
  wall-clock `encode_us` column (one run per codec).
- `codings` at most 3 on every frame; no more than three consecutive frames with `codings` > 1;
  the share of re-coded frames reported per key period.

## Trace fields wanted from the encoder

Checks marked "insufficient evidence until the field exists" need these `--rate-log` columns
(requested from the rate-control work): per attempt, the pre-attempt forecast and its source
(learned / borrowed / bootstrap / budget fallback) and model slot with observation age; the
active structure and coded ordinal within its cycle; the effective role and cadence offset
after quieting; the reference distance; the learn/skip reason; `mispredicted` (present on
`work/rc-layers`).

## What is NOT required
- Constant bits per frame or window: spend follows content; R5 asks only that an excursion
  coincides with an independently measured content change.
- Equal quality on every frame or layer: the split between layers is free; only the visible
  pulse (R6) is bounded.
- Spending the whole target: the target is a ceiling; fully resolved static content may sit
  well under it.
- Beating the references: E rules ask for "no worse than typical".
- Forecasting a cut: the first frames after a real scene change may miss by any factor within
  the buffer (still an incident row).
- Out of scope here: spatial layers (Astra finding 8 needs a forced spatial retry fixture) and
  absolute quality beyond R6's gross check (the benchmark's job).

## Owner decisions (2026-12-05)
- Static undershoot: allowed only when fully resolved (R2).
- Layers: the per-layer split is free; the visible pulse is bounded like the key pulse (R6).
- Structure parity: 5 % gross, 2 % reported (R9).

## Basis

| Requirement | Ours, main 6aafa3184 | References | Earlier finding caught |
|---|---|---|---|
| R2 rate / T | coordinator's 12-clip H.264 run: 0.936-1.000 | (cal.) | 7 (reported, not gross) |
| R3 first-attempt miss | healthy max 2.7-4.5x; L1T3 first T0 8.8x | none (no forecasts) | 1, 2 (cold/warm split), 6 |
| R4 largest inter / B | healthy 0.08-0.24; L3 frame 8 0.32 | (cal.) | 1 |
| R5 largest steady window / median | healthy 1.5-2.0; broken up to 6.6 | (cal.) | 1, 3 |
| R6 layer pulse | (baseline run) | (cal.) | 4 (via pulse) |
| R7 phase lock / applied offsets | (baseline run) | n/a | 4, 5 (offsets need the trace) |
| R9 switch windows | (baseline run) | n/a | 3 |
