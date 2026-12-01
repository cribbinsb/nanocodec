# Gemini review of spatial SVC, nc-cli, nc-capi and nc-web: triage (2026-12-01)

This note triages Gemini's review
(`~/.gemini/antigravity-cli/brain/94cc5bac-…/nc_apps_spatial_review.md`). Each
finding was checked against `main` at `e6cb9d12a`. The verdicts are:

- **real**: a defect that can happen.
- **intended**: the behaviour is deliberate or correct.
- **unreachable**: the path cannot be taken.
- **minor**: real, but too small to justify the change.

Each fix has a regression test, named in the table.

## Spatial SVC (nc-encoder `spatial.rs`, `spatial_encode.rs`, `encoder.rs`)

| # | Finding | Verdict | Evidence / fix |
|---|---|---|---|
| A1.1 | `set_resolution` makes the spatial-CBR branch unreachable | **real** | In spatial mode `self.layer` is the active spatial layer, so its controller is always `Some` under CBR and the `else if spatial.rate_config` branch never runs. After a resize the active layer's controller is carried over as if it were single-layer, the parked layers fall back to fixed QP, and `combined_cbr` is lost. The `tu_index` reset is correct for a new coded sequence. Fixed on top of engine-review's `set_resolution` fix (`414d35564`): the spatial case is now checked first and rebuilds every layer's controller and the combined buffer at the new layer sizes. Test: `set_resolution_keeps_spatial_rate_control`. |
| A1.2 | `SpatialSession::set_frame_rate` leaves `CombinedCbrBuffer::nominal_dt` stale | **real** | Untimed units drained at the first rate. Fixed with `CombinedCbrBuffer::set_frame_rate`, called from the session. Test: `combined_buffer_drains_untimed_units_at_the_changed_frame_rate`. |
| A1.3a | A re-code double-counts `step_ref_stats` | **real** | Each coding added its blocks' reference choices. This inflated `--spatial-stats` and fed the inter-layer hit-rate EMA (CBR share planning) with deltas summed over every coding. The fix restores the stats before each re-code; test (AV1 L2T1 under `debug.recode_identity`): `recoded_layers_count_their_reference_choices_once`. **Landed** `f272d19cd` as a correctness fix; it changes streams (free check). |
| A1.3b | `(data, plan)` returned instead of `(data, first)` after an identity trial | **unreachable** | `identity_trial` returns `Some` only when `recode_identity && B::RECODE && random.is_none()`. Under exactly those conditions `recode_plan` returns `Some(plan)` at `codings == 1`, so the loop always runs once more, and `plan` is the real coding. |
| A1.4a | No key-clock restart on a spatial scene cut | **real** | The single-layer path restarts the schedule on a cut (`key_clock.rs`); the spatial path kept the old grid. The fix restarts the clock on a cut in `analyze_and_commit_s0`. **Landed** with A1.3a (`f272d19cd`); it changes streams (free check). |
| A1.4b | `key_clock.coded` never called and `None` passed for timestamped spatial input | **intended for now** | The spatial path never sets `frame_time`, so its schedule counts units, untimed, and does so consistently. It does not desync. A time-based spatial key schedule would be a feature (follow-up). |
| A2.1 | Lower-layer downscale runs before the hold/drop checks | **intended** | The hold check of a unit whose top layer is not due pre-analyses the downscaled `S0` source (`spatial_hold_due`, `layer_id = 0`). Only a dropped unit wastes the downscale, and those are rare. |
| A2.2 | Dead `needs_repair` / `repaired_from` / `non_reference` | **real (cleanup)** | No callers. Removed. Streams are identical. |

## nc-cli

| # | Finding | Verdict | Evidence / fix |
|---|---|---|---|
| B1.1a | `--timestamps` dropped for NV12/YV12 | **real** | Now passed through `encode_raw_at`. Test: `input_format_cli::nv12_honours_timestamps_like_i420` (NV12 = I420 stream with irregular timestamps; untimed differs). |
| B1.1b | A truncated last NV12/YV12 frame is treated as a clean end | **real** | I420 already errors (`yuv::read_frame`), and the packed layouts now do too. Tests: `packed_frames_end_cleanly_and_refuse_a_truncated_last_frame`, `refuses_a_truncated_nv12_frame_and_bad_frame_rates`. |
| B1.2 | `extract` panics on a 0-frame IVF | **real** | The IVF frame count is patched only when there is a header. Test: `an_ivf_stream_of_no_frames_extracts_to_nothing`. |
| B1.3 | `--sse-log` desyncs after `--simulate-loss` | **real** | A lost frame now passes its reference frame (`SseLog::skip`). Test: `sse_log_stays_aligned_after_a_simulated_loss`. |
| B1.4 | AV2 IVF sniffing fails on short pipe reads | **real** | The first four bytes are now read in full and replayed (`read_signature`). Test: `ivf_signature_is_found_across_short_reads`. |
| B1.5 | `u64` overflow in the `rtp` IVF timestamp conversion | **real (edge)** | The conversion is done in u128. A zero rate no longer divides by zero. |
| B1.6a | `mkv` `ms - start` underflows on timestamps that go backwards | **real** | Debug builds panicked; release wrapped and then failed `i16::try_from`. It is now a clear error. |
| B1.6b | 1-byte SPS / extended-OBU slice panics in `codec_config` | **real** | Both are now errors. Test: `truncated_headers_are_errors_not_panics`. |
| B1.6c | mp4 `mvhd`/`tkhd`/`mdhd` duration vs `stts` when the first pts > 0 | **unreachable** | The mux pts is rebased to the first timestamp, and the first coded frame is the key at pts 0. |
| B1.7a | `--filter-stats -` writes a file named `-` | **real** | Now goes through `stdio::create`. |
| B1.7b | `decode --input - --bench N` fails | **real** | Now goes through `stdio::read_all`. |
| B1.8a | `parse_fps` accepts 0, negative, NaN, inf, `30/0` | **real** | All are refused. Test: `refuses_a_truncated_nv12_frame_and_bad_frame_rates`. |
| B1.8b | `parse_encode` ignores unknown flags; `u64 as u32`; params NaN/inf; `--operating-point` AV1-only; `stat --records` late | **minor** | Not changed here (follow-up: one shared flag parser, B2.2). |
| B2.1 | Per-frame allocations in `framing`, `decode`, `mkv`, `rtp`, `md5` | **minor** | The CLI paths are not the benchmark's encode loop. Not changed. |
| B2.2 | Eight ad-hoc flag parsers | **real (structure)** | Follow-up. |

## nc-capi and nc-web

| # | Finding | Verdict | Evidence / fix |
|---|---|---|---|
| C1.1a | `from_raw_parts` without the `isize::MAX` check | **real (hardening)** | Under the documented contract (the buffer covers the length) the bound already holds, but a C caller passing `(size_t)-1` got UB. Every FFI slice now goes through `ffi::slice`, which refuses a byte length past `isize::MAX`; `plane` does the same. Tests: Rust `slices_refuse_lengths_past_isize_max`, C `tests/argument_bounds.c` (in `tools/ci/capi_check.sh`). The test-only `from_raw_parts` calls read the library's own packets. |
| C1.1b | `nc_rtp_receiver_push(NULL, 0)` rejected | **real** | NULL is now allowed for an empty datagram, which gives `NC_ERROR_RTP` (malformed) as before. The header is updated. |
| C1.2 | `Placement::of` overflows 32-bit `usize` and gives odd sizes | **real** | Overflow needs sizes past 65535²; the arithmetic is now u64. An extreme aspect ratio kept 1 (odd) and now keeps 2. Test: `placement_keeps_even_sizes_at_extreme_aspect_and_large_sizes`. |
| C1.3a | 8-bit non-4:2:0 frame sets `frame_shown` with no picture | **real** | `last_shown` now follows `shown()`. |
| C1.3b | A rejected deep window leaves a stale `display_is_deep` | **real** | It is cleared before the deep path. |
| C1.4a | `nc_encoder_flush` leaves the last packet for `nc_rtp_sender_packetize` | **real** | `Session::flush` empties the latest packet. |
| C1.4b | `Sender::packetize` has no codec check | **real** | A session of another codec is now refused (`NC_ERROR_RTP`). |
| C1.5a | `BrowserEncoder::new` silently ignores a negative/NaN `psy_rd` | **real** | Now refused, as in the C API. The malformed messages "between64x64 and1920x1080" are fixed. |
| C1.5b | `std::mem::take` before a fallible check drops a reused buffer | **minor** | Only the error path loses an allocation; the next call re-allocates. Not changed. |
| C2.1 | Full-frame clone of each single-layer RTP unit (both crates) | **real (exact speed-up)** | The unit is now moved (`swap_remove(0)`). |
| C2.2 | Per-frame `Vec` allocations in `nc-capi`/`nc-web` | **minor** | Not changed. |
| C2.3 | `receiver.rs` without `forbid(unsafe_code)`; stale comments | **real (cleanup)** | Forbid added. The header's codec list and "mirrors ffi.rs and ffi_rtp.rs" are fixed. |

## Counts

| Verdict | Count |
|---|---:|
| Real, fixed and landed | 24 |
| Real, fixed, stream-changing, landed as correctness fixes (A1.3a, A1.4a) | 2 |
| Real, deferred (B2.2) | 1 |
| Intended | 2 |
| Unreachable | 2 |
| Minor, not changed | 4 |
| **Total** | **35** |

## Free check (stream-changing fixes)

The stream-changing spatial fixes (A1.3a re-code reference counts, A1.4a scene-cut key
restart) were checked on the build box with no cost beyond the box itself. The check
compared base `e6cb9d12a` with the candidate:

- **Clips:** the five `quick` dev clips (720p; not sealed).
- **Configurations:** AV1 L2T1 fast, AV1 L3T1 fast, VP9 L2T1 fast and AV1 L2T1 medium.
- **Coding:** CBR at 300 and 700 kbps, 150 frames.
- **Metrics:** rate from the stream size, PSNR-YUV (6:1:1) from `--sse-log`.

**Result:** 38 of the 40 streams are identical. Two differ, both at 300 kbps on
`crowd_mot17_09`:

| Clip / config | kbps base → new | PSNR-YUV base → new |
|---|---|---|
| crowd_mot17_09 AV1 L2T1 fast, 300 kbps | 299.0 → 298.9 | 28.175 → 28.149 dB |
| crowd_mot17_09 VP9 L2T1 fast, 300 kbps | 300.5 → 299.8 | 27.699 → 27.694 dB |

Rate accuracy is unchanged. Quality is 0.005 to 0.026 dB lower on the one clip that
changed, which is noise-sized. They were held for a decision, then landed as `f272d19cd`
under the owner's rule that bug fixes land as correctness fixes and a bug is never kept for
score. `preset_identity` against main: 383/387 streams identical; the presets whose
streams change are AV1 `l2-fast` and `l2-medium` and VP9 `l2-fast` and `l2-medium`, each on
crowd_mot17_09 only.

The landed commits leave streams identical except in two cases. A spatial stream resized
mid-stream (`set_resolution`) gets its rate control back. Rate control after
`set_frame_rate` drains at the new rate.

## Follow-ups

- **Retune the spatial reliance constants** (`INITIAL_INTER_LAYER_HIT_RATE`, `INTER_LAYER_HIT_EMA`, `RELIANCE_HIT_RATE_START` / `_SPAN` in `spatial.rs`): they were set while re-codes double-counted the hit-rate inputs (A1.3a).
- `set_rate_control` after `set_frame_rate` builds new controllers, and the spatial combined buffer, at `config.frame_rate`, not at the changed rate. The single-layer path does the same. This belongs to the RC/engine owners.
- A time-based key schedule for timestamped spatial input (A1.4b).
- One shared CLI flag parser that refuses unknown flags (B1.8b, B2.2).
