# Rate control: what stable behaviour is

Owner, 2026-12-05: "no wild swings, no huge misses on frames, it needs to be basically stable.
If it's not this is a bug"; "I am mainly concerned about huge unnoticed errors". Checked by
`tools/dev/rc_stability.py` (checks in `eval/nceval/rc_stability.py`) on real dev clips under
the benchmark's CBR conditions (1 s buffer starting full, peak = target, `--strict-buffer`).
The plugged controllers' picture-size model is refitted offline from captured per-picture data
with `tools/dev/rc_size_model_fit.py` (`gen` captures dev-clip runs, `fit` compares model forms by
held-out forecast error; re-run it after encoder changes that move picture sizes).

**Terms.** `T` target, `d = T/F` the channel's bits per frame (a *drain*); where the target changes mid-stream (`--rate-change`; the declared hard case drops the target to about 1/8 for one second with a key at its start, and reports the frames it takes spend to recover). In that case bits queued before the target drop still drain first and the bits coded since are judged against their own 1 s buffer behind them: a frame over capacity only by the inherited queue is listed EXCUSED and counted (C1); chunks inside the dip are the stimulus and C6 does not judge them, but judges every chunk from the restore frame on against the pre-dip level. Across a target change C5, C8 and the recovery measure compare spend as a share of what the channel carried, in exact arithmetic (so a requested rate change is not itself a swing; at a constant target the comparison stays the plain one in bits), and a rise in the target ends the inherited-queue exemption; C6 and the recovery measure resume at the first whole chunk after the restore (up to 3 frames later) every check uses each frame's own target, drain and 1 s buffer. A *chunk* is four
coded frames from a key (`crates/nc-encoder/src/chunk.rs`). A *source change* is a scene cut,
flash or activity shift that the checker measures from the input frames itself (luma histogram
distance > 0.5, mean-luma jump > 12, frame difference > 4x its recent median, or chunk activity
outside 1/1.6..1.6x the previous chunks'); it is never taken from the encoder. A source change
excuses a violation in its own chunk and the next one only. **Every violation is listed**, the
excused ones marked EXCUSED; any other one fails the run.

| # | Requirement (gross: a failure is a bug) | Threshold |
|---|---|---|
| C1 | The buffer never overruns (replay of the frame sizes, `nceval.cbr_stats.replay_buffer`). | 0 frames; never excused |
| C2 | Whole-stream rate within a band of the target. The upper bound is judged over the whole run (at least 5 s) less the outstanding loan of any key whose 5 s loan horizon (`rate.key_repay_seconds`) does not fit in the run: that key's bits above one drain, less what the frames after it have already repaid (their net underspend), never below zero; the frames after it still count. Undershoot is allowed only where static content is fully resolved: static by the source measure and at >= 45 dB PSNR-Y or at the finest step (`rate.max_quality_qp`); elsewhere it counts. | 0.85-1.01 T |
| C3 | A frame's first coding against the forecast it was made with (`predicted_bits`; planned boosts such as keys, refinement and the cadence's HQ frame must be in it). A re-coded frame is scored on its first attempt (`first_coding_bits` against `forecast_first_bits` where the build logs it; a re-coded frame without that forecast, as on main, is INCOMPLETE: listed, and it fails a run of our encoder, since the discarded first coding cannot be measured). Floors at d/4 on both sides. | within 4x either way |
| C4 | No non-key frame bigger than 10 drains (its ratio to the key is listed). A planned refinement on static content is excused (and listed) only when the encoder flags it (`planned_refinement`), the source is static by the checker's own measure in two complete chunks (its own and the one before; for a burst in the key's chunk, where the first-key refinement sits by design, its own and the one after; fewer than two chunks, no excuse), its first coding is within 4x of its forecast, and the buffer never overran; without the column, no excuse. | 10 d |
| C5 | Bits per chunk against the median of the chunks of the 2 s before it (since the last source change; at least three; differences under 2 d ignored). An upward swing caused by a planned refinement is excused (and listed): each of the chunk's frames that passes C4's cross-check counts as an ordinary frame (a quarter of the trailing median) and the rest of the chunk must still be within 8x; a planned deep refinement of a still scene is by design a one-off chunk swing, and it repays itself. A downward swing is never excused this way. | within 8x either way |
| C6 | Chunk quality (pooled luma SSE) against the best of the four chunks before it. | <= 6 dB drop |
| C7 | No pulsing: the key-frame pulse measure `nceval.jreal.periodic_pulse` (the frame's PSNR-Y over the median of up to 8 frames before it) applied to every chunk's first frame (T0 / cadence HQ frame); the mean of the jumps' magnitudes, so better and worse starts cannot cancel. | <= 2.5 dB |
| C8 | After a periodic key or a structure switch, chunk bits back within [M/2, 2M] of the 2 s median before it, for four chunks in a row starting within 4 chunks; a later source change ends the observation but never undoes a missed deadline; and at most 3 codings per frame. | 4 chunks; 3 codings |

**Not required:** constant bits per frame or chunk (spend follows content); equal quality per
frame or layer (the split between layers is free, only the visible pulse C7 is bounded);
spending the whole target on resolved static content; beating the reference encoders.

**Owner decisions (2026-12-05):** static undershoot is allowed only when fully resolved (C2);
the layer split is free, the pulse is bounded like the key pulse (C7); flat, L1T2, L1T3 and
adaptive structures must each pass on their own; the rate differences between them are
reported (5 % is far off).

**Basis.** Round numbers checked against three reference encoders (x264 veryfast zerolatency,
libvpx VP9 cpu9, SVT-AV1 M12 RTC; the benchmark's commands, `nceval.fairness`) on eight dev
clips, two rungs (300 and 800 kbps at 720p30, scaled), 300 frames, keys every 150
(`rc_stability.py run --tier calibrate --references`). Ours is main 6aafa3184, H.264 medium,
four structures, same clips and rates.

| Raw measure, median / max over runs | x264 | libvpx | SVT-AV1 | ours (main) | Limit |
|---|---|---|---|---|---|
| rate / T | 0.99 / 1.08 | 1.06 / 1.28 | 1.02 / 1.03 | 0.99 / 1.04 | 0.85-1.01 |
| first coding / forecast (either way) | N/A | N/A | N/A | 4.14 / 30.6 | 4 |
| largest non-key frame, drains | 1.9 / 5.1 | 2.8 / 16.9 | 4.2 / 13.7 | 4.7 / 17.4 | 10 |
| chunk / trailing median (either way) | 1.0 / 5.7 | 1.5 / 3.3 | 1.0 / 6.0 | 1.6 / 9.8 | 8 |
| chunk quality drop, dB | 2.7 / 5.0 | 2.7 / 4.7 | 2.8 / 12.7 | 3.6 / 8.7 | 6 |
| chunk-start pulse magnitude, dB | 0.33 / 0.82 | 0.35 / 0.88 | 1.39 / 2.18 | 1.10 / 2.89 | 2.5 |

Runs failing each check (FAIL or INCOMPLETE), of 15 per reference and 60 of ours:

| Encoder | C1 | C2 | C3 | C4 | C5 | C6 | C7 | C8 |
|---|---|---|---|---|---|---|---|---|
| x264 | 0 | 4 | N/A | 0 | 0 | 0 | 0 | 0 |
| libvpx | 8 | 13 | N/A | 2 | 0 | 0 | 0 | 0 |
| SVT-AV1 | 0 | 9 | N/A | 1 | 0 | 2 | 0 | 1 |
| ours (main) | 0 | 0 | 28: 27 with a measured 4x miss, 1 only INCOMPLETE (83 re-coded frames unmeasurable in 17 runs) | 13 | 5 | 9 | 3 | 4 |

**The rate band and the references.** Under the benchmark's own commands the references
overshoot the target over these 10 s windows (libvpx median 1.06, worst 1.28; x264 worst 1.08;
SVT-AV1 worst 1.03), so C2's upper limit of 1.01 is not something they meet: it is our own
policy (the target is a ceiling, `rate.debit`), not a property of competent CBR encoders. C2 is
informative for the references; for ours it is kept at 1.01 from 5 s on (ours: worst 1.04, on a
4.3 s clip inside the loan horizon). The libvpx and SVT-AV1 C4 cases follow their own tiny keys
on a static clip.

**Structures.** Each structure is judged on its own; the rate spread between flat, L1T2, L1T3
and adaptive on the same clip, codec and rate is reported (calibration: median 0.011 T, worst
0.054 T).
