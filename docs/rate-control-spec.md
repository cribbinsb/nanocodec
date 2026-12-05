# Rate control: what stable behaviour is

Owner, 2026-12-05: "no wild swings, no huge misses on frames, it needs to be basically stable.
If it's not this is a bug"; "I am mainly concerned about huge unnoticed errors". Checked by
`tools/dev/rc_stability.py` (checks in `eval/nceval/rc_stability.py`) on real dev clips under
the benchmark's CBR conditions (1 s buffer starting full, peak = target, `--strict-buffer`).

**Terms.** `T` target, `d = T/F` the channel's bits per frame (a *drain*). A *chunk* is four
coded frames from a key (`crates/nc-encoder/src/chunk.rs`). A *source change* is a scene cut,
flash or activity shift that the checker measures from the input frames itself (luma histogram
distance > 0.5, mean-luma jump > 12, frame difference > 4x its recent median, or chunk activity
outside 1/1.6..1.6x the previous chunks'); it is never taken from the encoder. A source change
excuses a violation in its own chunk and the next one only. **Every violation is listed**, the
excused ones marked EXCUSED; any other one fails the run.

| # | Requirement (gross: a failure is a bug) | Threshold |
|---|---|---|
| C1 | The buffer never overruns (replay of the frame sizes, `nceval.cbr_stats.replay_buffer`). | 0 frames; never excused |
| C2 | Whole-stream rate within a band of the target (the upper bound from 5 s on, the first key's loan horizon). Undershoot is allowed only where static content is fully resolved: static by the source measure and at >= 45 dB PSNR-Y or at the finest step (`rate.max_quality_qp`); elsewhere it counts. | 0.85-1.01 T |
| C3 | A frame's first coding against the forecast it was made with (`predicted_bits`; planned boosts such as keys, refinement and the cadence's HQ frame must be in it). A re-coded frame is scored on its first attempt (`first_coding_bits` against `forecast_first_bits` where the build logs it; on main, which lacks it, the kept packet against `predicted_bits`). Floors at d/4 on both sides. | within 4x either way |
| C4 | No non-key frame bigger than 10 drains (its ratio to the key is listed). | 10 d |
| C5 | Bits per chunk against the median of the chunks of the 2 s before it (since the last source change; at least three; differences under 2 d ignored). | within 8x either way |
| C6 | Chunk quality (pooled luma SSE) against the best of the four chunks before it. | <= 6 dB drop |
| C7 | No pulsing: the key-frame pulse measure `nceval.jreal.periodic_pulse` (the frame's PSNR-Y over the median of up to 8 frames before it) applied to every chunk's first frame (T0 / cadence HQ frame), averaged over the stream. | <= 2.5 dB |
| C8 | After a periodic key or a structure switch, chunk bits back within [M/2, 2M] of the 2 s median before it within 4 chunks; and at most 3 codings per frame. | 4 chunks; 3 codings |

**Not required:** constant bits per frame or chunk (spend follows content); equal quality per
frame or layer (the split between layers is free, only the visible pulse C7 is bounded);
spending the whole target on resolved static content; beating the reference encoders.

**Owner decisions (2026-12-05):** static undershoot is allowed only when fully resolved (C2);
the layer split is free, the pulse is bounded like the key pulse (C7); flat, L1T2, L1T3 and
adaptive structures must each pass on their own; the rate differences between them are
reported (5 % is far off).

**Basis.** Round numbers set so that competent CBR encoders pass: three references (x264
veryfast zerolatency, libvpx VP9 cpu9, SVT-AV1 M12 RTC; the benchmark's commands,
`nceval.fairness`) on the same eight dev clips, two rungs (300 and 800 kbps at 720p30, scaled),
300 frames, keys every 150 (`rc_stability.py run --tier calibrate --references`). Ours is main
6aafa3184, H.264 medium, four structures, same clips and rates.

| Raw measure, median / max over runs | x264 | libvpx | SVT-AV1 | ours (main) | Limit |
|---|---|---|---|---|---|
| rate / T | 0.99 / 1.08 | 1.06 / 1.28 | 1.02 / 1.03 | 0.99 / 1.04 | 0.85-1.01 |
| first coding / forecast (either way) | - | - | - | 4.14 / 30.6 | 4 |
| largest non-key frame, drains | 1.9 / 5.1 | 2.8 / 16.9 | 4.2 / 13.7 | 4.7 / 17.4 | 10 |
| chunk / trailing median (either way) | 1.0 / 5.7 | 1.5 / 3.3 | 1.0 / 6.0 | 1.6 / 9.8 | 8 |
| chunk quality drop, dB | 2.7 / 5.0 | 2.7 / 4.7 | 2.8 / 12.7 | 3.6 / 8.7 | 6 |
| chunk-start pulse, dB | -0.0 / 0.2 | -0.1 / 0.1 | 1.3 / 2.2 | 0.8 / 2.9 | 2.5 |

Gross failures, runs failing / runs: x264 passes C3-C8 everywhere (C2: overshoot on 4 of 15);
libvpx fails C1 8/15 and C4 2/15; SVT-AV1 fails C4 1/15, C6 2/15, C8 1/15. Ours (60 runs) fails
C3 28, C4 13, C5 5, C6 9, C7 3, C8 4; C1 and C2 pass. The libvpx and SVT-AV1 C4 cases follow
their own tiny keys on a static clip.
