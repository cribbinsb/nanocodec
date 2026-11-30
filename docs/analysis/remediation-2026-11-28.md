# Remediation list (2026-11-28)

Changes taken out of the default presets because, once priced, they do not improve the
speed–quality front at their rung. None is discarded. Each has its measured cost and a fix
candidate, so it can be fixed and brought back through the gate (CLAUDE.md: improves the
Pareto front, priced on both chips). The ledger records each with the outcome "remediate".
Background: docs/analysis/front-regression-rca-2026-11-28.md.

**The key-frame allowance (+0.3) and why (owner, 2026-11-29).** A change that makes key frames
smaller (a periodic-key or first-key cap) is kept up to a score of +0.3 on both chips, against
the front gate's "below 0", because smaller keys bring benefits these screens do not measure.
Large key frames are generally bad: they add latency and delay at the receiver (a key that
overfills the buffer arrives late, and the frames behind it wait) and reduce error resilience
(a large key is more packets to lose, and while it is lost nothing decodes). The J score sees
none of that, so the allowance prices it.

## High priority: key-frame size repairs (owner, 2026-11-29)

Every rejected key-cap and key-size change is a high-priority repair: find a cap that holds
within the +0.3 allowance on both chips (looser caps, a stillness-dependent lift, a first-key
cap with the loan kept, or the cap with the CPU it saves spent elsewhere), screen it on the
rung's accepted state, and land it. Scores c8i / c8g; details in each codec's section below.

| codec | rung(s) | key-size change still off | best score measured | state now |
|---|---|---|---|---|
| H.264 | every rung | stillness periodic-key cap (0.4, still 1) | 0.4: medium +0.55 / +0.57, fast +0.51 / +0.41, veryfast +1.09 / +1.04, slower +0.33 / +0.33. 2026-11-29 repairs (on eed4ca3f7): 0.85 veryfast +0.21 / +0.12, fast +0.09 / +0.11, medium +0.08 / +0.08, slower +0.27 / +0.27; 0.7 fast +0.15 / +0.12, medium +0.17 / +0.19, veryfast +0.24 / +0.39, slower +0.36 / +0.36 | 0.85 landed on every rung (b05800b92, H.264 DEFAULT_PARAMS) |
| H.264 | veryfast, faster, fast, slow | R2 first-key cap parts (key_cap_frames_first 12, keep_loan, cold damp) | veryfast +0.28 / +0.30 for them (the others gain without them) | on at medium and slower only |
| AV1 | veryfast | stillness key cap 0.7 | +0.20 / +0.28 (passes the screen) | fails static_recovery's layered Veryfast (frame 28 47.81 against 51.27 dB): find a cap that passes both |
| AV1 | veryfast, faster | R2 first-key cap parts | veryfast full R2 +1.88 (c8i only); faster full R2 and refine-only fail | off |
| AV1 | fast | R2 first-key cap part (fast takes the refinement only) | see the AV1 section | off at fast, on at slow and slower |
| AV2 | slow | stillness key cap | 0.4: +0.69 / +0.68; 0.6: +0.69 / +0.69; 0.8: +0.36 / +0.38; 0.9: +0.30 / +0.31 (2026-11-29) | off (a `Non-monotone:` exception): no cap value holds at slow |
| AV2 | fast, faster | R2 first-key cap, loan and damping | fast +0.57 / +0.57 (with the refinement) | off |
| VP9 | every rung | R2 first-key cap (cap only at fast: +1.03 / +1.06) | fast +1.03 / +1.06 | off everywhere |
| VP9 | veryfast | stillness key cap 0.85 | +0.33 / +0.49; 0.9 (2026-11-29): -0.05 / +0.12 | 0.9 landed (3c0c6608a) |
| HEVC | medium | first key's cap 0.8 (as the other rungs) | +0.72 / +0.74 | medium's first key stays at 1.0 |
| HEVC | fast | R2 first-key cap part | -0.07 / -0.09 against the refinement alone (see the HEVC section) | off at fast |
| VVC | every rung | R2 first-key cap (key_cap_frames_first 12, keep_loan, cold damp) | medium cap alone +1.56 / +1.56 | off everywhere |
| VVC | every rung | stillness key cap 0.4 | +0.49 .. +0.74 | rungs hold 0.7 within the allowance; 0.4 is the repair target |

### Content-adaptive first-key size: closed (2026-11-29)

Question (owner): shrink the first key, leaving the R2 refinement to recover it, only where
that pays, using signals the encoder has at frame 0. Closed without a screen, on stored data:

- **Bound.** Every stored timed screen that toggles R2's cap parts alone (16 rung screens:
  H.264 all six rungs and medium twice, HEVC five, VVC medium, VP9 medium and fast, AV2 fast;
  the 12 DEV clips each; `~/nanocodec-data/bench/devscreen/results/chain-h264-r4.json`,
  `chain-h264-rB.json`, `chain-h264-rD.json`, `20261129-0{14917-vp9,25951-hevc,31554-hevc}.json`,
  `20261129-vvc-chain-medium-r2-repairs.json`, `chain-av2-batch2-fast.json`). A perfect per-clip
  choice of cap or no cap gains only -0.4 to -1.3 % J (c8i), as the 11-25 oracle found
  (-0.90..-1.25 %, `first-key-2026-11-25.md` §6).
- **Who gains is set by motion, not stillness.** The cap's mean dJ per clip over the 16
  screens: static `long_static_chirla` +4.3 %, `chad` +2.1 %, `aboda` +1.8 % (the cap loses:
  a still scene inherits the key for the whole GOP); `ducks_take_off` -2.5 %, VC-1K iOS
  medium motion -1.5 %, lowlight -1.0 %, handheld -0.8 % (the cap gains: the key goes stale).
- **That signal is not causal at frame 0 under the benchmark.** Motion needs frame 1. The
  shipped encoder already caps the first key on start-up camera motion (`rate.first_key_lookahead`,
  backend 0.3 / 0.5 buffers in all six codecs, worth +1.3..+3.0 % J when off), but the benchmark
  turns it off (`rate.first_key_lookahead_off=1`: the references run with no lookahead). From
  frame 0 alone the 11-25 study found the gaining clips unpredictable, and the frame-0 size
  models (`rate.first_key_model` 1/2, the survival curve) and the learned key-value network
  did not change that.
- **Verdict.** No frame-0 design can beat about 1 % J, and none is known that reaches it. The
  first key's size stays as the replay left it; key-size work goes to the periodic-key caps
  below.

**CPU.** Rented leave-one-out on b1641c918 (`aws_cpu_ab.py --plan plan-loo.json`). Each lever is
set back on the head and timed against the head: c8i.2xlarge and c8g.2xlarge, three clips of the
history's fast subset (videocall `ho_vcd2_38ab…`, drone `ho_wm_drone_deutsche…`, crowd
`ho_wm_music_earth…`), 150 frames, 380 kbit/s, under the benchmark's conditions. Run:
`~/nanocodec-data/work/cpu-ab/run-20261128-194823-1390108`, 3 interleaved rounds. The figures
are the summary's change in cycles (the mean of the paired log ratios over the clips; the 95 %
intervals are in `~/nanocodec-data/scratch/front-regress/loo-380.log`). The videocall figure is the
clip's own round-1 change, given alone because that clip carries most of the cost.

**Quality.** The adoption's own unpriced screen. The full-J leave-one-out on the history protocol
is pending: it runs through the timed screen path, which is being built.

## Wide re-check and the fast front's outliers (2026-11-29 afternoon)

**The fast front's big settings moves were two clips.** Main's settings against 11-25's (both on
main's code, fast front run 20261129-111253) scored av1@veryfast -8.8 / -9.7, h264@veryfast
-5.9 / -7.2 and h264@slower -3.6 / -3.3 for 11-25's values. Per clip, nearly all of it is
`ho_wm_texture_nohsngithiang_falls` (a waterfall: -11.9, -36.8, -28.6 % dJ) and, at AV1,
`hob_vcd2_7b68...` (-22.8 %); the other eight clips move about -1.5. The confirming dev screens
(12 DEV clips) did not confirm the whole pin sets: av1@veryfast +1.32 / +1.53, h264@veryfast
+0.26 / +0.41 (DOES NOT IMPROVE). So the pin sets were not landed.

**Bisect of the two clips** (4 rates, PSNR-YUV BD against main, each 11-25 pin alone; build box,
2 min): the loss is one pin per rung.

| rung | culprit (11-25 value, dropped since) | texture falls | vcd2 | everything else |
|---|---|---|---|---|
| av1@veryfast | `gate.partial_transform_min_quantizer` 0.5 | -18.6 % | -39.2 % | each under 1.2 % |
| h264@veryfast | `decision.exact_finalists` 2 (lost at the 11-23 baseline reset, d59c940fb) | -38.7 % | -1.3 % | `adapt.refine` 1: vcd2 -9.1 % |
| h264@slower | `refs.second` 2, `refs.second_full` 1 | -27.6 % | +0.7 % | the first-key group helps vcd2 (+13.9 % without it) |

**Wide stage** (`devscreen.py select-wide`, 16 fresh dev-pool clips disjoint from the DEV set,
NC_DEV_SET; the reliability doc's design): c8i figures (c8g stalled at the account stop line,
below), score [95 % interval]:

| arm | dJ | dCPU | score | decision |
|---|---|---|---|---|
| h264@veryfast `decision.exact_finalists=2` | -2.63 % | +4.40 % | -1.10 [-2.40, -0.21] | landed; confirmed on the adoption screen (draw 2026-11-29, 16 clips, both chips): taking it out again scores +1.46 / +1.61 (dJ +3.26 %, dCPU -5.2 / -4.7 %) |
| h264@veryfast `adapt.refine=1` (target 0.02) | -0.29 % | -0.12 % | -0.33 [-0.89, +0.07] | not significant; left |
| h264@veryfast 11-25 pin set | -2.64 % | +4.55 % | -1.05 [-2.27, -0.26] | the finalists carry it |
| av1@veryfast `gate.partial_transform_min_quantizer=0.5` | -1.14 % | +0.69 % | -0.75 [-2.06, +0.32] | landed (9d383c2a4) on its adoption screen: 61 clips, both chips, -0.88 [-1.70, -0.19] / -0.88 [-1.71, -0.17] |
| av1@veryfast 11-25 pin set | -2.70 % | +1.88 % | -1.62 [-2.69, -0.61] | dev 12: +1.32 / +1.53; not landed |
| av1@faster gate 0.5 | -0.22 % | +0.17 % | -0.15 [-0.77, +0.29] | neutral; left |
| h264@slower `refs.second=2, second_full=1` | +0.86 % | +22.98 % | +1.14 [+0.56, +1.71] | BACK: main's slower kept |
| h264@slower 11-25 pin set | +0.82 % | +59.2 % | +1.53 [-1.49, +4.51] | BACK: main's slower kept |

h264@slower: the texture clip's -28.6 % is the second reference on fine repeating texture; on the
pool it costs +23 % CPU for no quality, so it stays off. A repair candidate: the second reference
gated on a pre-analysis texture/periodicity measure.

**Remaining from this check:** H.264 faster had the same exact re-ranking at 11-25
(`decision.exact_finalists 2` with `h264.exact_ranking 0`, -3.8 % CPU at better J on 11-23) and
lost it at the baseline reset; main's faster ranks every candidate exactly. A CPU-saving
candidate to screen. The h264@slower second reference, gated on a texture measure, is a repair
candidate for the one clip it helps.

**`rate.startup_temporal_ref` 0.18 taken out of every codec.** Its replay gain (22 rungs of
12-clip screens) was 83 % one clip (pool_bodycam_knife_drawn_04). On the 16 wide clips at each
codec's medium, taking it out scored: AV1 -0.54 / -0.53, AV2 -0.13 / -0.12, VVC -0.53 / -0.59
(c8i / c8g), H.264 -0.79 (c8i; c8g quarantined), HEVC -0.11 / -0.11, VP9 -0.17 / -0.16. Every clip within about +-0.6 but a
10 fps dark start (vc1k ... slowmotion_darklight) at about -12: a heavy-tailed effect either way,
not a front gain. By the reliability doc's stage-one rule (keep only if the 16 clips' mean favours
it) it comes out.

**The R2 first-key refinement group holds.** Setting it back to 11-25 (qp 0, frame 1, shoulders
1.5, cam scale 4) on the 16 wide clips: AV1 +1.74 / +1.79, AV2 +3.72 / +3.75, HEVC +1.68 / +1.69,
H.264 +2.53 (c8i): kept everywhere it is on.

**Fast front of the head after these landings** (8e6ff6889, 30 clips, paired on the same boxes
against 11-25 and 0.9.0; run 20261129-141630-8e6ff6889d82): front gap (BD-J at equal speed,
negative = better) c8i / c8g.

| codec | vs 11-25 | vs 0.9.0 |
|---|---|---|
| AV1 | +0.11 / -0.14 neutral | -0.34 / -0.37 neutral |
| AV2 | +0.04 / +0.00 neutral | -0.16 / -0.21 neutral |
| H.264 | -3.11 / -2.50 FORWARD | -0.57 / -0.61 neutral |
| HEVC | -1.73 / -1.49 FORWARD | -0.40 / -0.24 (FORWARD c8i) |
| VP9 | -0.19 / -0.52 FORWARD | -0.46 / -0.42 neutral |
| VVC | -0.53 / -0.30 (FORWARD c8i) | -0.55 / -0.40 (FORWARD c8i) |
| combined | -0.66 [-1.06, +0.24] / -0.28 [-0.86, +0.91] neutral | -0.85 [-1.39, -0.32] / -0.65 [-1.26, -0.01] FORWARD |

Still BACK against 11-25 per preset: av1@veryfast +5.88 / +3.52 (dJ +5.9 / +5.2 %; the partial
transform gate since landed, 9d383c2a4) and h264@slower +1.77 / +1.75 (dJ +2.3 %, CPU -42 %;
its restore was BACK on the wide dev clips, +1.14 to +1.53: the history clips and the dev pool
disagree at this rung's tiny k).

**Tooling found on the way (all landed 2026-11-29):** the account's stop line is re-read live
(2b8d840cf); land.sh's detached prebuild no longer holds the shared checkout's sync lock
(2b8d840cf); a pool box that holds work but writes no record for 8 min is given up (d159d53ee;
four c8g boxes were silent 19 min today); a pool slot refused at the spend limits waits instead
of ending (cde4e9795); a warm box gone from EC2 is booked to its lifetime or idle end, not to the
reap (36d826951: six boxes ended on 11-28 were booked 20 h each, $27.42 for $5.35, corrected in
the ledger, -$22.07); the adoption draw leaves a clip shorter than 150 frames out of its stage, a pool survives a box refusal (V9) instead of stopping,
and a resumed adoption screen can submit its stage 2 (431a9114d). Open: each pool driver counts
only its own running boxes against the stop line, so two drivers together can commit up to twice
the room left.

## Removed from the defaults

| change (commit) | rung | CPU it cost, c8i / c8g (videocall c8i) | its quality evidence | why it fails the gate | where the CPU goes | fix candidate |
|---|---|---|---|---|---|---|
| Rate-scaling gates: depth removal, partial forward, non-base shortcuts stop below relative quantizer 0.5 (c59f979bc) | AV1 faster | +8.5 / +7.7 % (+16.9 %) | quick L1 −2.58 %, probe −0.05 % (unpriced) | k 0.43 × 8.1 % ≈ 3.5 points against at most 2.6 | The full partition and transform search runs on every P-frame block once the frame quantizer is fine, on easy content at the upper rungs (rate-scaling audit §5). Callgrind attribution: pending | Open the gates only where refinement pays: per block (textured or high-residual blocks), or a λ-scaled floor in place of the 0.5 step; or open them on keys and the base layer only |
| Rate-scaling gates (c59f979bc) | VP9 veryfast | +9.7 / +8.7 % (+22.3 %) | quick L1 −1.36 %, probe −0.18 % (unpriced) | k 0.41 × 9.2 % ≈ 3.8 points against at most 1.4 | as above | as above. Pinning streams equal 0.8.0's VP9 veryfast exactly (local check, videocall clip) |
| First-key refinement, rate.first_key_refine_qp (e16600efe, 11-26) | AV1 veryfast | +7.3 / +7.3 % (+15.4 %) | L3 n=98, 150 f, 4 codecs (unpriced) | k 0.57 × 7.3 % ≈ 4.2 points; its L3 gain is not stated per rung | The first key is coded twice (refined against per-block MC). On a 150-frame window that is one of 150 frames, but a key at veryfast is a large share of the encode | Refine only when the first key's predicted gain is high (a pre-analysis test), or refine at a cheaper analysis level; on keys after a scene cut only |
| First-key refinement (e16600efe) | AV1 faster | +5.9 / +5.0 % (+12.1 %) | as above | k 0.43 × 5.4 % ≈ 2.3 points | as above | as above |
| First-key refinement (e16600efe) | AV2 faster | +3.7 / +2.5 % (+10.1 %) | as above | k 0.17 × 3.1 % ≈ 0.5 points; quality at this rung not measured | as above | as above |

## Measured, kept for now (the gate is not yet applied)

| change (commit) | rung | CPU it costs, c8i / c8g | note |
|---|---|---|---|
| AV2 faster gates (b8fff441f) | AV2 faster | +9.0 / +8.5 % (+19.2 % videocall) | Kept (coordinator, 2026-11-28). The history's own 27→28 move at AV2 faster, which is b8fff441f plus small changes (30 clips, every rung, both chips), is dJ −1.05 for +4.5 % (c8i) / +5.4 % (c8g) CPU: −0.30 / −0.15 at k 0.166, so it improves the front. That is a larger measurement than these 3 clips; to be re-judged on the timed screen |
| rate.base_mc_aq_qp 4 (e26b2447d) | AV1 veryfast / faster, AV2 faster | +2.1 / +1.8, +2.2 / +2.2, +2.4 / +2.2 %; VP9 veryfast about 0 | adopted on L3 without CPU; its quality off is +0.29 to +0.62 % worse on AV1 fast/medium (quick, unpriced). Next to price on the timed screen |
| AV1 key-frame bundle (519034459, bb38ddb86) | AV1 veryfast / faster | +2.0 / +2.3, +1.6 / +1.9 % | bb38ddb86 was adopted at net +0.19 (losing): to be re-judged on the timed screen |
| planner.split_override (c1c8f9d27) | AV1 veryfast / faster | +1.2 / +0.7, +1.2 / +0.6 % | to be re-judged |
| multi-set key CDEF (c477cd5ac) | AV1 veryfast / faster | +0.7 / +0.3, about 0 % | to be re-judged |
| key AQ, rate.key_aq_qp (ec23bf15f) | the four rungs | about 0 % | CPU-neutral here |

## Wrongly rejected: candidates to adopt

From 11-24 to 11-28 a missing dCPU was scored as 0 %, so a speed-up at equal or slightly lower
quality read as neutral or WORSE and was rejected. Every rejected or killed row of those days
is being re-priced (a separate agent prices all 2197 unpriced rows). Any that improves the front
once priced is listed here. Pending.

## Code changes

Code commits since 11-23 (98069a8b3) that change streams with every preset and default value
held at the 11-23 baseline. Found by a header-stripped scan (parameter sets, sequence headers,
AUD/TD and SEI/metadata removed) of one changing stream per codec over each commit's gate build,
the baseline values forced with `--param`, and confirmed against the commit's parent. None
claimed to be exact. Each is screened as a code change: `nceval.quick --arm RUNG:
--base-commit PARENT --commit SHA` (the build before against the build after, same values).

| commit | change | streams it changes | screen | verdict |
|---|---|---|---|---|
| 6efa4646a | the inheritance measure reads the quantizer the blocks were coded at | HEVC slow, veryslow; VVC medium, slow; AV1 slow, slower; AV2 medium (CBR) | HEVC slow, run 20261128-232358-hevc-slow-b06ae3a2 | IMPROVES THE FRONT, kept: dJ −0.28 %; dCPU c8i −0.13 / c8g −0.48 %; score −0.29 [−0.57, −0.06] / −0.31 [−0.59, −0.08] (k 0.064) |
| 9d4a3d34b | stream headers: frame timing in every codec, levels from size and rate | AV1 every rung, VVC veryslow and medium (CBR): picture data identical until mid-stream, fixed QP identical | AV1 medium, run 20261128-234705-av1-medium-d00c27c8 | Kept, outside the gate (coordinator, 2026-11-29): conformance and product signalling (levels, frame timing), as `stream.encoder_info`. Screen: dJ +0.10 %; dCPU c8i +0.18 / c8g −0.06 %; score +0.12 [−0.02, +0.30] / +0.09 [−0.04, +0.23] (k 0.141): its byte cost is a cost-reduction item (below) |
| 8c8c4732d | AV2 colour, timing and levels; bit-rate-aware levels | AV2 fast, faster, slow, slower (CBR) | AV2 fast, run 20261128-235423-av2-fast-31691442 | Kept, outside the gate (coordinator, 2026-11-29): conformance and product signalling (levels, colour and timing). Screen: dJ −0.07 %; dCPU c8i +0.25 / c8g +0.14 %; score −0.02 [−0.12, +0.07] / −0.04 [−0.16, +0.07] (k 0.187): a cost-reduction item (below) |
| 3e951f329 | VP9 spatial SVC in libvpx's layout (every layer shown, error resilient) | VP9 l2-fast, l2-medium, l3-fast, l3-medium (every stream) | unscreened: no front slope exists for the SVC rungs (`vp9@l2-*`, `vp9@l3-*` are not in eval/configs/front_k.json) | Kept |
| b1cea6354 | VP9 forward updates of the coefficient pivot on error-resilient frames | VP9 l2-fast, l2-medium, l3-fast, l3-medium | unscreened: no front slope exists for the SVC rungs (`vp9@l2-*`, `vp9@l3-*` are not in eval/configs/front_k.json) | Kept |

**Cost reduction: header bytes.** 9d4a3d34b and 8c8c4732d stay, but the bytes their headers add
reach the coded frames through rate control: AV1 medium score +0.12 (c8i) / +0.09 (c8g), AV2
fast −0.02 / −0.04 (numbers above; stripped header bytes over preset_identity's 387 encodes:
AV1 10350 → 11550, AV2 5745 → 6621, HEVC 6660 → 7740, VVC 6030 → 6930). Fix candidates: the
timing information only on keys or sequence headers; and the header bits pre-charged to rate
control as a fixed overhead, so the coded frames do not absorb them.
The same holds for `stream.encoder_info`'s metadata on every key (on by default again since
7cc76ef49): in static_recovery's low-rate starved-key check it moved AV1 Veryfast's layered
recovery from passing to 47.94 against 51.25 dB at frame 28 (bisected 2026-11-29: 7cc76ef49^
passes, 7cc76ef49 fails, main with `stream.encoder_info 0` passes). Fix candidate: pre-charge the
key-frame metadata OBU to rate control as a fixed overhead, so it does not starve keys in low-rate
starts. Meanwhile the test codes without it, as the benchmark and dev screens do.

## VP9 replay chain (2026-11-29)

Each VP9 adoption since 1f425f5ef, replayed in landing order on the 11-23 baseline (d59c940fb)
through the timed dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the rung's front
slope; score = dJ + k dCPU; since 2026-11-29 kept only when, on both chips, the score's 95 %
interval lies below 0 or the score is at most -0.10). Figures are c8i / c8g.

| change (commit) | rung | dJ | dCPU | score | decision |
|---|---|---|---|---|---|
| structure.unified 1 (614de0397) | fast | -0.69 % | +1.53 / +1.04 % | -0.42 / -0.51 | kept |
| R2 first-key refinement set (e16600efe, 4c5f3b587) | fast | +1.02 % | +1.39 / +1.70 % | +1.26 / +1.32 | rejected; repairs on screen |
| R2 first-key refinement set | medium | +0.36 % | +3.40 / +3.01 % | +0.92 / +0.86 | rejected; repairs on screen |
| adapt.refine 1, refine_target 0.02 (ee61d9e89) | faster | +0.09 % | -0.65 / -0.59 % | -0.096 [-0.26, +0.05] / -0.079 [-0.24, +0.06] | rejected under the 2026-11-29 threshold (interval below 0 or score <= -0.10 on both chips); landed in 726f37ce1, taken out again |
| veryfast retune without key moves (bce151b85) | veryfast | -1.47 % | -2.58 / -1.59 % | -2.54 / -2.13 | kept |
| decision.exact_finalists 2 (96363bc76) | veryfast (on the retune) | -2.79 % | +4.28 / +5.11 % | -1.02 [-2.31, -0.03] / -0.68 [-1.71, +0.08] | kept |
| rate.startup_temporal_ref 0.18 (5f6676444) | every rung (codec default) | -0.39 to -0.51 % | -0.9 to -1.6 % | veryfast -0.80 / -0.77, faster -0.84 / -0.80, fast -0.56 / -0.59, medium -0.72 / -0.73, slow -0.59 / -0.57, slower -0.57 / -0.55 | kept |
| R2 first-key refinement set | veryfast (on retune + exact_finalists) | +1.16 % | +0.29 / +0.24 % | +1.28 / +1.26 | rejected |
| R2 first-key refinement set | slow / slower | +0.23 / +0.20 % | +1.93 / +1.73, +0.76 / +0.90 % | +0.41 / +0.39, +0.26 / +0.27 | rejected |
| R2 repair: cap only (key_cap_frames_first 12, keep_loan, cold damp) | fast (on unified) | +1.12 % | -0.54 / -0.36 % | +1.03 / +1.06 | rejected |
| R2 repair: refinement only | fast (on unified) | -0.08 % | +2.24 / +2.36 % | +0.31 / +0.33 | rejected |
| base_mc_aq_qp 4 (e26b2447d) | fast (on unified + startup_temporal_ref) | -0.18 % | +0.86 / +0.89 % | -0.03 / -0.02 | rejected (threshold); repair at strength 2 on screen |
| base_mc_aq_qp 4 (e26b2447d) | slow / slower (on startup_temporal_ref) | -0.19 / -0.13 % | +0.51 / +0.23, +0.02 / +0.02 % | -0.15 / -0.17, -0.13 / -0.13 | kept (pinned in the presets) |
| base_mc_aq_qp 4 | medium / faster | +0.04 / +0.00 % | +0.69 / +0.74, -0.17 / 0.00 % | +0.16 / +0.16, -0.05 / 0.00 | rejected |
| base_mc_aq_qp 2 (repair) | fast | -0.12 % | +0.37 / +0.47 % | -0.06 / -0.04 | rejected: remediate |
| key_aq_qp 4 (ec23bf15f) | fast / medium / faster | -0.04 / +0.01 / 0.00 % | about 0 | +0.03 / -0.00, -0.00 / +0.03, -0.01 / -0.03 | rejected (neutral) |
| persist.reuse_keys 0 (fe264a625) | medium | +0.01 % | -0.05 / 0.00 % | +0.00 / +0.01 | rejected (neutral) |
| planner.split_override 1 (c1c8f9d27) | fast | -0.05 % | +1.37 / +1.41 % | +0.19 / +0.20 | rejected; repair split_override_samples 2: +0.17 / +0.13, remediate |
| stillness key cap, key_cap_buffer 0.4 / still 1.0 (e0b983f17) | fast | +0.94 % | -0.41 / -0.40 % | +0.87 / +0.88 | rejected (over the +0.3 key exception) |
| stillness key cap at 0.7 (repair 1) | fast | +0.50 % | -0.56 / -0.34 % | +0.41 / +0.44 | rejected |
| stillness key cap at 0.85 (repair 2) | fast | +0.33 % | -0.31 / -0.25 % | +0.28 [+0.07, +0.52] / +0.29 [+0.09, +0.52] | kept under the key-frame exception (at most +0.3) |
| stillness key cap 0.4 | faster / medium | +0.56 / +0.59 % | -0.72 / -0.29, -0.22 / -0.51 % | +0.35 / +0.47, +0.56 / +0.51 | rejected; 0.85 on screen at medium |
| chroma ramp, coarse -14 over qindex 90..150 (83bb61993) | medium | +0.21 % | +0.57 / +0.67 % | +0.30 / +0.32 | rejected; repair 120..180 on screen |
| planner.split_override 1 | medium | -0.07 % | +0.64 / +0.57 % | +0.04 / +0.02 | rejected |
| key_aq_qp 4 | slow / slower (on mcaq) | +0.01 / +0.01 % | about 0 | +0.02 / +0.03, -0.01 / -0.00 | rejected (neutral) |
| rate-scaling gates, depth removal and non-base 0.5 (c59f979bc) | faster (on startup_temporal_ref) | -0.46 % | +0.77 / +0.62 % | -0.24 [-0.61, +0.04] / -0.28 [-0.66, +0.01] | kept |
| planner.split_override 1 | slower (on mcaq) | -0.09 % | +0.21 / +0.28 % | -0.07 / -0.07 | rejected (threshold) |
| base_mc_aq_qp 4 | veryfast | 0.00 % | -0.02 / -0.19 % | -0.01 / -0.08 | rejected (threshold) |
| R2 first-key refinement set | faster (on adapt.refine) | +0.32 % | -0.83 / -0.53 % | +0.09 / +0.17 | rejected |
| stillness key cap 0.85 / still 1.0 | faster (on gates) | +0.17 % | -0.45 / -0.23 % | +0.05 [-0.05, +0.15] / +0.11 [+0.00, +0.22] | kept under the key-frame exception |
| stillness key cap 0.85 / still 1.0 | medium | +0.24 % | -0.23 / -0.08 % | +0.20 [+0.03, +0.40] / +0.22 [+0.07, +0.40] | kept under the key-frame exception |
| stillness key cap 0.85 / still 1.0 | slow / slower (on mcaq) | +0.23 / +0.24 % | -0.41 / -0.34, -0.83 / -0.73 % | +0.19 / +0.20, +0.17 / +0.18 | kept under the key-frame exception; with fast, the VP9 codec default |
| stillness key cap 0.85 / still 1.0 | veryfast (on retune + exact_finalists) | +0.38 % | -0.13 / +0.25 % | +0.33 / +0.49 | rejected (over +0.3); veryfast pins 1.0 |
| chroma ramp 90..150 | slower / slow (on mcaq) | -0.05 / +0.20 % | -0.26 / -0.23, -0.16 / -0.40 % | -0.07 / -0.07, +0.18 / +0.16 | rejected (threshold) |
| chroma ramp repair 120..180 | medium | +0.02 % | +0.21 / +0.20 % | +0.05 / +0.05 | rejected: remediate |
| rate-scaling gates | veryfast | -0.40 % | +3.18 / +3.04 % | +0.91 / +0.85 | rejected |
| planner.split_override 1 | slow (on mcaq) | -0.01 % | +0.61 / +0.78 % | +0.05 / +0.06 | rejected |
| stillness key cap repair 0.95 / still 1.0 | veryfast | +0.19 % | -0.15 / -0.27 % | +0.13 [-0.04, +0.31] / +0.08 [-0.09, +0.27] | kept under the key-frame exception |
| chroma ramp repair 120..180 | slow (on mcaq + key cap) | -0.21 % | -0.16 / -0.24 % | -0.22 [-0.51, +0.07] / -0.23 [-0.51, +0.06] | passed, landed in f20c7bb4d, taken out again by the monotone-ladder rule (medium +0.05 / +0.05 and slower +0.03 / +0.02 fail on both sides; slow's lead under 0.3): off on every rung, remediate |
| chroma ramp repair 120..180 | slower (on mcaq + key cap) | -0.00 % | +0.40 / +0.33 % | +0.03 / +0.02 | rejected: remediate |
| split_override repair, samples 2 | slower (on mcaq + key cap) | -0.01 % | +0.42 / +0.28 % | +0.02 / +0.01 | rejected: remediate (every rung) |
| gates repair: depth removal 0.5 only | veryfast | -0.28 % | +1.64 / +1.10 % | +0.40 / +0.17 | rejected |
| gates repair: non-base 0.5 only | veryfast | -0.12 % | +1.31 / +1.56 % | +0.42 / +0.52 | rejected: remediate |
| non-base gate 0.5 (monotone screen) | fast / medium / slower | -0.59 / +0.00 / +0.00 % | +1.78 / +1.91, -0.23 / -0.07, +0.02 / +0.02 % | -0.28 / -0.26, -0.04 / -0.01, 0.00 / 0.00 | kept: VP9 default from faster to slower (inert at medium and slower), veryfast pins 0 |
| structure.unified 1 (monotone screen) | slow / slower (second reference on every frame today) | +0.50 / +0.62 % | -5.51 / -5.83, -13.26 / -14.91 % | -0.00 / -0.03, -0.49 / -0.63 | not landed: changes the slow rungs' reference design and their ladder spacing; owner question |

Results: `~/nanocodec-data/bench/devscreen/results/20261129-vp9-chain-r1r2-recovered.json`,
`chain-vp9-keycap-rungs.json`, `chain-vp9-r32-repairs.json`, `chain-vp9-r33-monotone.json`, `20261129-vp9-chain-r1-faster-veryfast.json` (same directory).

## AV2 replay chain (2026-11-29)

Each AV2 adoption since 1f425f5ef, replayed in landing order on the 11-23 baseline (d59c940fb)
through the timed dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the rung's front
slope; score = dJ + k dCPU; kept only when, on both chips, the score's 95 % interval lies below
0 or the score is at most -0.10). The list is the effective-parameter diff of AV2's five rungs
between the baseline and the pre-baseline main build, plus the faster and slow preset files.
Not replayed (AV2 streams equal the baseline's): constant_qp, bi_pair*, second_*,
first_key_trigger / room_aim, key_group_allowance, trellis_key_lambda_scale; stream.encoder_info
is metadata, outside the gate (7cc76ef49). Figures are c8i / c8g.

A = the R2 first-key set with rate.startup_temporal_ref 0.18 (AV2 took both in 4c5f3b587).
B = rate.base_mc_aq_qp 4 (e26b2447d).

| change (commit) | rung | dJ | dCPU | score | decision |
|---|---|---|---|---|---|
| A (4c5f3b587) | faster | +0.29 % | +1.75 / +1.74 % | +0.58 / +0.58 | rejected, pinned off |
| A | fast | -0.37 % | +2.41 / +2.57 % | +0.08 / +0.11 | rejected, pinned off |
| repair: A with first_key_refine_qp 0 | fast | +0.56 % | +0.53 / +0.32 % | +0.66 / +0.62 | rejected |
| repair: rate.startup_temporal_ref 0.18 alone | fast | -0.21 % | -0.33 / -0.54 % | -0.27 / -0.31 | kept |
| A | medium | -0.97 % | +1.84 / +1.66 % | -0.74 / -0.76 | kept |
| A | slow | -0.87 % | +0.67 / +0.70 % | -0.84 / -0.84 | kept |
| A | slower | -1.22 % | +2.74 / +2.53 % | -1.06 / -1.07 | kept |
| B on A | faster | -0.18 % | +1.31 / +1.80 % | +0.04 / +0.12 | rejected |
| B on A | fast | -0.09 % | +1.11 / +1.25 % | +0.12 / +0.15 | moot (A rejected at fast); B on the baseline on screen |
| B on the baseline | fast | -0.24 % | +1.13 / +1.33 % | -0.03 / +0.01 | rejected |
| C rate.key_aq_qp 4 (ec23bf15f) on startup_temporal_ref | fast | +0.03 % | -0.01 / +0.09 % | +0.03 / +0.05 | rejected |
| C on A | medium | -0.00 % (c8i) | +0.18 % (c8i) | +0.02 [-0.03, +0.08] (c8i) | rejected on c8i (c8g lacked 2 clips' CPU) |
| D planner.split_override 1 (c1c8f9d27) on A + C | medium | -0.02 % (c8i) | +0.82 % (c8i) | +0.08 (c8i) | rejected (C left J unchanged, so taken as D's verdict on A) |
| E key_cap_buffer 0.4, key_cap_buffer_still 1 (e0b983f17) on A | medium | +0.33 % | -0.55 / -0.55 % | +0.26 / +0.26 | kept under the key-frame exception (at most +0.3); other rungs pin the old cap until screened |
| E on A + C | medium | +0.42 % | -0.67 / -0.66 % | +0.34 / +0.34 | moot (C rejected) |
| refine-only R2 (e16600efe without cap, loan, damping) | faster | -0.75 % | +2.30 / +2.60 % | -0.37 / -0.32 | kept |
| refine-only R2 on startup_temporal_ref | fast | -0.01 % | +3.12 / +3.09 % | +0.57 / +0.57 | rejected |
| persist.reuse_keys 0 (ledger re-test, WORSE 11-27) | medium | +0.04 % | +0.03 / -0.03 % | +0.04 / +0.04 | rejected (no CPU saving) |
| C key_aq_qp 4 | faster | -0.02 % | +0.01 / -0.13 % | -0.02 / -0.04 | rejected (threshold) |
| C key_aq_qp 4 | slow | +0.04 % | +0.32 / +0.27 % | +0.05 / +0.05 | rejected |
| D split_override 1 | slow | -0.02 % | +0.70 / +0.66 % | +0.01 / +0.01 | rejected |
| E key cap | slow | +0.73 % | -0.78 / -0.93 % | +0.69 / +0.68 | rejected (over +0.3) |
| E key cap | faster | +0.72 % | -0.95 / -0.86 % | +0.56 / +0.57 | rejected (over +0.3) |
| E key cap | fast | +0.57 % | -0.91 / -0.74 % | +0.40 / +0.43 | rejected (over +0.3) |
| repair: E with key_cap_buffer 0.6 | fast | +0.35 % | -0.89 / -0.97 % | +0.19 / +0.17 | kept under the key-frame exception (C, D rejected: measured on the accepted state) |
| D split_override 1 | faster | -0.01 % | +0.97 / +0.75 % | +0.15 / +0.11 | rejected |
| D split_override 1 | fast | +0.13 % | +1.05 / +0.61 % | +0.32 / +0.24 | rejected |
| F layers.propagation 1 (8eab1b1c7) | slow | -0.27 % | +1.45 / +1.13 % | -0.20 / -0.22 | kept (first passer at slow: C, D, E rejected, so measured on the accepted state) |
| C key_aq_qp 4 | slower | -0.02 % | +0.76 / +0.55 % | +0.02 / +0.01 | rejected |
| D split_override 1 | slower | +0.00 % | -0.25 / -0.16 % | -0.01 / -0.01 | rejected (threshold) |
| E key cap | slower | +0.25 % | -0.93 / -1.01 % | +0.19 / +0.19 | kept under the key-frame exception (C, D rejected: measured on the accepted state) |
| G rate gates (b8fff441f) | faster | -1.18 % | +6.09 / +6.72 % | -0.18 / -0.07 | rejected on c8g |
| repair: G1 light.planner.depth_removal_min_quantizer 0.5 alone | faster | -0.54 % | +1.33 / +0.57 % | -0.32 / -0.44 | passes (on the old state) |
| repair: G2 decision.nonbase_min_quantizer 0.5 alone | faster | -1.24 % | +5.90 / +6.67 % | -0.27 / -0.14 | passes alone; judged on G1 below |
| repair: E with key_cap_buffer 0.6 | faster | +0.40 % | -0.97 / -0.83 % | +0.24 / +0.26 | kept under the key-frame exception (7199cf411) |
| G1 on E 0.6 | faster | -0.57 % | +1.35 / +0.62 % | -0.35 [-0.67, -0.08] / -0.47 [-0.83, -0.16] | kept (7199cf411) |
| G2 on E 0.6 + G1 | faster | -0.68 % | +4.79 / +6.00 % | +0.11 / +0.32 | rejected: remediate (the non-base shortcut gate costs ~5-6 % CPU for -0.7 % J at faster's k 0.166) |
| B on E 0.6 + G1 (accepted state) | faster | +0.05 % | +1.44 / +1.49 % | +0.29 / +0.30 | rejected |
| B on the accepted state (startup_temporal_ref, cap 0.6) | fast | -0.26 % | +1.63 / +1.51 % | +0.05 / +0.03 | rejected |
| B on A | medium | -0.14 % | +0.54 / +0.68 % | -0.07 [-0.58, +0.30] / -0.05 [-0.58, +0.32] | rejected under the 2026-11-29 threshold |
| repair: B at strength 2 (rate.base_mc_aq_qp 2) on A | medium | +0.13 % | +0.84 / +0.71 % | +0.23 / +0.21 | rejected: remediate |
| B on A | slow | +0.05 % (c8i) | +0.60 % (c8i) | +0.08 [-0.11, +0.25] (c8i) | rejected on c8i (c8g lacked 2 clips' CPU) |
| B on A | slower | -0.02 % | +0.63 / +0.61 % | +0.02 / +0.02 | rejected |
| monotone: rate.startup_temporal_ref 0.18 alone | faster | -0.33 % | -0.38 / -0.54 % | -0.39 / -0.42 | kept (c0b1e3357): on at every rung |
| monotone: F layers.propagation 1 | fast | -0.31 % | +3.57 / +3.10 % | +0.36 / +0.27 | rejected: off at the fast end |
| monotone: F layers.propagation 1 | faster | -0.29 % | +3.50 / +3.21 % | +0.29 / +0.24 | rejected: off at the fast end |
| monotone: F layers.propagation 1 | slower | +0.00 % | +0.05 / +0.10 % | +0.00 / +0.01 | inert; pin dropped so medium to slower are on (monotone) |
| repair: E with key_cap_buffer 0.6 | slow | +0.75 % | -1.30 / -1.18 % | +0.69 / +0.69 | rejected (no better than 0.4): remediate, slow keeps the old cap |

Results: `~/nanocodec-data/bench/devscreen/results/chain-av2-batch1.json`,
`chain-av2-batch1-rejudge.json`, `chain-av2-batch2-fast.json`, `chain-av2-batch3-medium.json`, `chain-av2-batch4-fast.json`,
`chain-av2-batch5-medium.json`, `chain-av2-batch6-refine.json`, `chain-av2-batch7-fast.json` .. `chain-av2-batch13-last.json`
(same directory).

Chain complete (2026-11-29 07:30): every AV2 step is judged on every rung. Remediate: B
(base_mc_aq_qp, every rung), C (key_aq_qp, every rung), D (split_override, every rung), E at
faster's 0.4 / slow (both caps), G2 (nonbase_min_quantizer) at faster, A's first-key cap, loan
and damping at fast and faster.

## HEVC replay chain (2026-11-29)

Each HEVC adoption since 1f425f5ef, replayed in landing order on the 11-23 baseline (d59c940fb)
through the timed dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the rung's front
slope; score = dJ + k dCPU; kept only when, on both chips, the score's 95 % interval lies below
0 or the score is at most -0.10; changes that make keys smaller up to +0.3). Main rungs (medium,
fast) first. Figures are c8i / c8g; each row is on its rung's accepted state at the time.
Kept steps are in the landings 79d0e1b48, 37afa02fe, d9ba1fa6e, 9a573a9ea, 6f344d471,
36358da60, 37bfaef4d and the final landing named below; only the rejected and repaired steps
are listed here.

| change (commit) | rung | dJ | dCPU | score | decision |
|---|---|---|---|---|---|
| planner.key_rd_split 0 (3d8150112) | medium | +0.38 % | -3.39 / -3.24 % | rejected | repaired: planner.key_rd_margin 1.3, kept (9a573a9ea) |
| R2 first-key cap part (key_cap_frames_first 12, keep_loan 1, cold_learn_damp 0.7) | medium, fast | | | rejected on fast (-0.07 / -0.09) | repaired: the refinement alone kept on medium and fast (37bfaef4d, 6f344d471) |
| rate.base_mc_aq_qp 4 (e26b2447d) | fast | +0.07 % | +1.54 / +1.28 % | +0.45 / +0.39 | rejected: remediate |
| rate.base_mc_aq_qp 4 | slow / veryslow | | | +0.06 / +0.05, +0.24 / +0.21 | rejected: remediate |
| rate.key_aq_qp 4 (ec23bf15f) | fast / faster / slower | +0.01 / -0.03 / +0.03 % | about 0 | +0.03 / +0.02, -0.06 / +0.01, +0.01 / +0.01 | rejected (neutral): remediate |
| rate.key_aq_qp 4 | slow | -0.07 % | -0.06 / -0.11 % | -0.07 [-0.15, +0.00] / -0.07 [-0.16, +0.00] | rejected (short of -0.10, interval touches 0): remediate |
| rate.aq_strength 0.25 (d2c1b41f5) | fast / faster | +0.38 / +0.21 % | +6.1 / +6.5, +6.6 / +7.7 % | +1.92 / +2.02, +2.23 / +2.57 | rejected: remediate (the variance map's CPU) |
| rate.aq_strength 0.25 | medium | -0.27 % | +3.77 / +4.08 % | +0.13 / +0.16 | rejected; repair 0.125: -0.23 %, +3.51 / +3.71 %, +0.14 / +0.16, rejected: remediate |
| rate.aq_strength 0.25 | slower / veryslow | -0.07 / +0.46 % | +2.49 / +2.35, +1.64 / +1.57 % | +0.17 / +0.16, +0.70 / +0.69 | rejected: remediate |
| quant.trellis_key_lambda_scale 0.5 (2ba71ce99/9b6370d53) | medium / slow / slower / veryslow | +0.30 / +0.44 / +0.57 / +0.18 % | -0.0 to -1.1 % | +0.30 / +0.30, +0.37 / +0.37, +0.51 / +0.52, +0.12 / +0.12 | rejected at every rung: remediate |
| hevc.intra_rd_candidates 4 (6cf95ddcb) | slow | -0.12 % | +4.75 / +5.70 % | +0.18 / +0.24 | rejected: remediate |
| persist.reuse_keys 0 (fe264a625) | medium | +0.00 % | +0.06 / -0.05 % | +0.01 / -0.00 | rejected (neutral) |
| planner.split_override 1 (c1c8f9d27) | every rung | -0.07 to +0.24 % | +0.2 to +1.6 % | faster +0.41 / +0.29, fast +0.34 / +0.34, medium +0.10 / +0.12, slow +0.01 / +0.01, slower +0.03 / +0.05, veryslow +0.30 / +0.27 | rejected; fast repair split_override_min_gain 2: +0.26 / +0.20, rejected: remediate |
| planner.depth_removal_min_quantizer 0.5 (c59f979bc) | faster | -0.15 % | +0.47 / +0.49 % | -0.00 / +0.01 | rejected (neutral): remediate |
| stillness key cap 0.4, still 1 (e0b983f17) | faster / fast / slow / slower / veryslow | +0.48 / +0.62 / +1.15 / +1.04 / +1.14 % | -0.1 to -0.6 % | +0.30 / +0.34, +0.60 / +0.59, +1.11 / +1.13, +0.98 / +0.98, +1.08 / +1.08 | rejected (past +0.3); repairs below |
| stillness key cap 0.4, first 1, still 1 | medium | +0.66 % | -0.51 / -0.47 % | +0.61 / +0.61 | rejected; repair 0.7 below |
| stillness key cap 0.7, first 1, still 1 (repair 1) | medium | +0.34 % | -0.60 / -0.46 % | +0.28 [+0.07, +0.52] / +0.29 [+0.10, +0.53] | kept under the key-frame allowance (<= +0.3) |
| stillness key cap 0.7, still 1 (repair 1) | faster / fast | +0.25 / +0.26 % | -0.60 / -0.34, -0.34 / -0.50 % | +0.06 [-0.18, +0.40] / +0.14 [-0.14, +0.59], +0.18 [+0.05, +0.36] / +0.14 [+0.01, +0.31] | kept under the key-frame allowance (Default value; first key stays 0.8) |
| stillness key cap 0.85, still 1 (repair 1) | slow / slower / veryslow | +0.18 / -0.06 / +0.05 % | -0.30 / -0.51, -1.04 / -0.95, -0.72 / -0.78 % | +0.16 / +0.14, -0.16 / -0.15, -0.05 / -0.06 | kept under the key-frame allowance |
| rate.base_mc_aq_qp 4, rescreen (the first had no c8g figure) | faster | -0.28 % | +1.55 / +1.63 % | +0.20 / +0.22 | rejected: remediate |
| stillness key cap 0.7 with the first key at 0.8 (as the other rungs) | medium | +0.72 % | -0.00 / +0.20 % | +0.72 [-0.02, +1.73] / +0.74 [-0.02, +1.76] | rejected: medium keeps the first key at 1.0 (bd77b1b91, a Non-monotone exception: 0.44 / 0.45 apart) |

Confirm bundles (each rung's whole landing, d2722fe5a against 9d4d064d7; medium bd77b1b91;
`chain-hevc-bundle*.json`): faster -0.97 [-1.84, -0.14] / +0.04 [-0.92, +0.97] (the scaling
lists alone -1.02 / -0.18, so the key cap's share is +0.05 / +0.22, inside its +0.3 key-frame
allowance: kept); fast -1.26 / -0.51; medium -1.76 / -1.51; slow -2.01 / -1.89; slower -1.80 /
-1.53; veryslow -0.62 / -0.39.

End-of-chain front checks (main bd77b1b91 against the 11-25 head 93af58229 and 0.9.0
042fd9eb1; `chain-hevc-front-*.json`):

| rung | against | dJ | dCPU c8i / c8g | score c8i / c8g |
|---|---|---|---|---|
| medium | 11-25 | -3.63 % | -5.69 / -2.12 % | -4.24 [-5.94, -2.77] / -3.86 [-5.62, -2.31] |
| medium | 0.9.0 | -0.84 % | +0.26 / +2.15 % | -0.82 [-2.15, +0.26] / -0.62 [-1.97, +0.48] |
| fast | 11-25 | -3.14 % | -0.90 / +3.57 % | -3.37 [-5.26, -1.86] / -2.25 [-4.15, -0.74] |
| fast | 0.9.0 | -1.25 % | -4.89 / -3.63 % | -2.48 [-4.20, -1.04] / -2.16 [-3.90, -0.66] |

Monotone clean-up (owner, 2026-11-29: a feature's on/off pattern runs monotone along the
ladder; checkerboards with near-threshold scores are made monotone from the scores above):
- rate.key_aq_qp 4: was on at medium and veryslow only; now on from medium to veryslow (slow
  -0.07 / -0.07 and slower +0.01 / +0.01 near 0), off at faster and fast.
- rate.base_mc_aq_qp 4: was on at medium and slower; now on from medium to slower (slow +0.06 /
  +0.05 near 0); veryslow stays off (+0.24 / +0.21 against slower's -0.45 / -0.44: both chips
  differ by over 0.3), faster and fast off.
- rate.aq_strength 0.25: passed at slow alone (-0.30 [-1.33, +0.65] / -0.31, wide intervals)
  between failing medium (+0.13 / +0.16) and slower (+0.17 / +0.16): off everywhere.
- The R2 first-key cap part stays on at faster (+0.74 / +0.78 taking it off) beside fast and
  medium off: the owner's named exception.

Remediation list (HEVC): the variance AQ map's CPU (+2.5 to +7.7 % at every rung) is what
fails it; base_mc_aq's CPU on the fast rungs (+1.3 to +1.6 %); the key trellis lambda scale
loses quality at every rung (+0.2 to +0.6 % J); planner.split_override and
hevc.intra_rd_candidates 4 cost CPU for no J on the DEV set; key_aq, reuse_keys and
depth_removal_min_quantizer are neutral (|score| < 0.1).
Results: `~/nanocodec-data/bench/devscreen/results/2026112*-hevc.json`, `chain-hevc-*.json`.

## VVC replay chain (2026-11-29)

Each VVC adoption since 1f425f5ef, replayed in landing order on the 11-23 baseline (d59c940fb)
through the timed dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the rung's front
slope; score = dJ + k dCPU; kept only when, on both chips, the score's 95 % interval lies below
0 or the score is at most -0.10). Main rungs (medium, fast) first. Figures are c8i / c8g.

| change (commit) | rung | dJ | dCPU | score | decision |
|---|---|---|---|---|---|
| R2 first-key refinement set (e16600efe) | fast | +0.50 % | +3.34 / +3.52 % | +1.07 / +1.10 | rejected |
| R2 first-key refinement set | medium | +0.00 % | +2.14 / +2.21 % | +0.39 / +0.41 | rejected |
| R2 repair 1: the first-key cap alone (key_cap_frames_first 12, keep_loan 1, cold_learn_damp 0.7) | medium | +1.48 % | +0.41 / +0.43 % | +1.56 / +1.56 | rejected: the cap is the quality loss |
| R2 repair 2: the refinement alone (refine_qp 9, frame 2, shoulders, r1_*), no cap | medium | -0.78 % | +2.75 / +2.48 % | -0.27 [-0.92, +0.26] / -0.32 [-0.97, +0.20] | passes on the baseline |
| rate.startup_temporal_ref 0.18 (5f6676444) | fast | -0.31 % | -0.80 / -1.00 % | -0.45 / -0.48 | kept |
| rate.startup_temporal_ref 0.18 | medium | -0.34 % | -0.69 / -0.61 % | -0.47 [-1.29, -0.01] / -0.45 | kept |
| rate.base_mc_aq_qp 4 (e26b2447d), on the above | fast | -0.32 % | +1.33 / +1.41 % | -0.10 [-0.56, +0.36] / -0.08 [-0.55, +0.37] | rejected; repair (qp 6) on screen |
| rate.base_mc_aq_qp 4, on the above | medium | -0.34 % | +0.50 / +0.46 % | -0.25 / -0.26 | kept |
| R2 repair 2 (refinement alone), on startup_temporal_ref | fast | -0.80 % | +3.49 / +3.25 % | -0.20 / -0.24 | kept (fast.toml) |
| R2 repair 2, on startup_temporal_ref + base_mc_aq | medium | -0.54 % | +2.81 / +2.91 % | -0.02 / -0.01 | rejected: remediate |
| rate.base_mc_aq_qp repair 1 (qp 6), on startup_temporal_ref | fast | -0.03 % | +1.18 / +1.13 % | +0.17 / +0.16 | rejected: remediate |
| rate.key_aq_qp 4 (ec23bf15f) | fast | -0.05 % | -0.07 / +0.10 % | -0.06 / -0.03 | rejected |
| rate.key_aq_qp 4 | medium | +0.05 % | +0.04 / -0.02 % | +0.06 / +0.05 | rejected |
| rate.aq_strength 0.25 (aec8a7737), on startup_temporal_ref | fast | +0.04 % | +4.16 / +4.88 % | +0.76 / +0.88 | rejected |
| rate.aq_strength 0.25, on startup_temporal_ref + base_mc_aq | medium | -0.31 % | +2.71 / +2.88 % | +0.18 / +0.21 | rejected; repair (0.5) on screen |
| planner.split_override 1 (c1c8f9d27), on startup_temporal_ref | fast | +0.03 % | +1.20 / +1.31 % | +0.24 / +0.26 | rejected |
| planner.split_override 1, on startup_temporal_ref + base_mc_aq | medium | +0.10 % | +0.37 / +0.29 % | +0.17 / +0.16 | rejected |
| rate.key_cap_buffer 0.4, first 1, still 1 (e0b983f17), on startup_temporal_ref + R2 refinement | fast | +0.66 % | -0.07 / +0.48 % | +0.65 / +0.74 | rejected (past the key exception's +0.3); repair (0.7) on screen |
| rate.startup_temporal_ref 0.18 | faster | -0.22 % | -0.93 / -0.74 % | -0.31 / -0.29 | kept |
| R2 repair 2 (refinement alone), on startup_temporal_ref | faster | -0.40 % | +3.07 / +3.08 % | -0.09 / -0.09 | rejected: remediate |
| rate.startup_temporal_ref 0.18 | slow | -0.32 % | -0.54 / -0.59 % | -0.38 / -0.39 | kept |
| R2 repair 2 (refinement alone), on startup_temporal_ref | slow | -0.53 % | +2.07 / +2.29 % | -0.31 / -0.28 | kept (slow.toml) |
| rate.startup_temporal_ref 0.18 | slower | -0.38 % | -0.81 / -0.77 % | -0.46 / -0.45 | kept |
| R2 repair 2 (refinement alone), on startup_temporal_ref | slower | -1.06 % | +1.21 / +1.15 % | -0.94 [-1.97, -0.00] / -0.94 [-1.97, -0.01] | kept (slower.toml) |
| rate.startup_temporal_ref 0.18 | veryslow | -0.34 % | -0.70 / -0.56 % | -0.40 / -0.39 | kept |
| R2 repair 2 (refinement alone), on startup_temporal_ref | veryslow | -1.08 % | +0.46 / +0.47 % | -1.05 / -1.05 | kept (veryslow.toml) |
| rate.key_cap_buffer 0.4, first 1, still 1, on startup_temporal_ref + base_mc_aq | medium | +0.60 % | -0.40 / -0.26 % | +0.53 / +0.56 | rejected (past +0.3) |
| rate.aq_strength repair (0.5), on startup_temporal_ref + base_mc_aq | medium | -0.02 % | +4.38 / +4.49 % | +0.79 / +0.81 | rejected: remediate |
| key cap repair: rate.key_cap_buffer 0.7, first 1, still 1, on startup_temporal_ref + R2 refinement | fast | +0.31 % | -0.48 / -0.51 % | +0.23 [+0.05, +0.43] / +0.23 [+0.05, +0.42] | kept under the key-frame allowance (<= +0.3) |
| rate.base_mc_aq_qp 4, on startup_temporal_ref | faster | -0.22 % | +1.02 / +1.01 % | -0.12 / -0.12 | kept |
| rate.key_aq_qp 4, on startup_temporal_ref | faster | -0.00 % | -0.06 / -0.13 % | -0.01 / -0.02 | rejected |
| rate.base_mc_aq_qp 4, on startup_temporal_ref + R2 refinement | slow | -0.25 % | +0.23 / +0.14 % | -0.22 / -0.23 | kept |
| rate.key_aq_qp 4, on startup_temporal_ref + R2 refinement + base_mc_aq | slow | -0.03 % | -0.12 / -0.19 % | -0.044 [-0.097, -0.0001] / -0.052 [-0.103, -0.010] | kept (both intervals below 0; marginal) |
| key cap repair (0.7, first 1, still 1), on startup_temporal_ref + base_mc_aq | medium | +0.34 % | -0.44 / -0.44 % | +0.26 [+0.09, +0.45] / +0.26 [+0.06, +0.47] | kept under the key-frame allowance (<= +0.3) |
| rate.base_mc_aq_qp 4, on startup_temporal_ref + R2 refinement | slower | +0.05 % | +0.44 / +0.25 % | +0.09 / +0.08 | rejected |
| rate.base_mc_aq_qp 4, on startup_temporal_ref + R2 refinement | veryslow | +0.03 % | +1.15 / +1.18 % | +0.13 / +0.13 | rejected |
| rate.aq_strength 0.25, on startup_temporal_ref + base_mc_aq | faster | -0.40 % | +4.73 / +5.30 % | +0.08 / +0.13 | rejected: remediate (CPU outweighs) |
| planner.split_override 1, on startup_temporal_ref + base_mc_aq | faster | +0.09 % | +1.24 / +1.23 % | +0.22 [+0.07, +0.37] / +0.22 [+0.07, +0.37] | rejected: remediate |
| rate.aq_strength 0.25, on startup_temporal_ref + R2 refinement + base_mc_aq + key_aq | slow | -0.09 % | +2.43 / +2.49 % | +0.17 / +0.18 | rejected: remediate |
| planner.split_override 1, on the same | slow | +0.11 % | +0.68 / +0.45 % | +0.18 / +0.16 | rejected: remediate |
| rate.key_aq_qp 4, on startup_temporal_ref + R2 refinement | slower | -0.05 % | +0.13 / -0.01 % | -0.04 [-0.11, +0.03] / -0.05 [-0.14, +0.02] | rejected (intervals cross 0, above -0.10): remediate |
| rate.aq_strength 0.25, on startup_temporal_ref + R2 refinement | slower | -0.01 % | +2.24 / +2.44 % | +0.22 / +0.24 | rejected: remediate |
| rate.key_aq_qp 4, on startup_temporal_ref + R2 refinement | veryslow | -0.02 % | +0.20 / +0.15 % | +0.00 / -0.00 | rejected: remediate |
| rate.aq_strength 0.25, on startup_temporal_ref + R2 refinement | veryslow | -0.55 % | +1.77 / +1.95 % | -0.40 / -0.38 | kept (veryslow.toml) |
| stillness key cap 0.4 (first 1, still 1), on startup_temporal_ref + base_mc_aq | faster | +0.52 % | -0.32 / -0.47 % | +0.49 / +0.48 | rejected (past +0.3) |
| key cap repair (0.7, first 1, still 1), on the same | faster | +0.25 % | -0.34 / -0.34 % | +0.21 [+0.09, +0.36] / +0.21 [+0.10, +0.35] | kept under the key-frame allowance |
| stillness key cap 0.4 (still 1; first key 0.8), on the accepted state | slow | +0.56 % | -0.37 / -0.15 % | +0.52 / +0.55 | rejected (past +0.3) |
| key cap repair 0.7 (still 1; first 0.8) | slow | +0.27 % | -0.39 / -0.27 % | +0.23 / +0.24 | kept under the key-frame allowance |
| stillness key cap 0.4 (still 1; first 0.8), on startup_temporal_ref + R2 refinement | slower | +0.63 % | -0.77 / -0.84 % | +0.56 / +0.55 | rejected (past +0.3) |
| key cap repair 0.7 | slower | +0.33 % | -0.72 / -0.81 % | +0.26 / +0.25 | kept under the key-frame allowance |
| stillness key cap 0.4 (still 1; first 0.8), on startup_temporal_ref + R2 refinement + VAQ | veryslow | +0.65 % | -0.55 / -0.49 % | +0.61 / +0.61 | rejected (past +0.3) |
| key cap repair 0.7 | veryslow | +0.32 % | -0.26 / -0.27 % | +0.29 / +0.29 | kept under the key-frame allowance |
| planner.split_override 1, on startup_temporal_ref + R2 refinement | slower | +0.00 % | +0.30 / +0.21 % | +0.03 / +0.02 | rejected: off on every rung |
| planner.split_override 1, on startup_temporal_ref + R2 refinement + VAQ | veryslow | +0.07 % | +0.34 / +0.21 % | +0.10 / +0.09 | rejected: off on every rung |
| CSF trellis 0.5 + SSIM-RD 0.5 (c2d47c6f5, bc65f21c4), on the accepted state | slow | -2.01 % | +6.26 / +5.85 % | -1.33 [-2.38, -0.46] / -1.38 [-2.44, -0.49] | passes |
| CSF trellis + SSIM-RD, on startup_temporal_ref + R2 refinement | slower | -1.29 % | +4.67 / +4.33 % | -0.82 [-1.78, -0.07] / -0.86 [-1.83, -0.08] | passes |
| CSF trellis + SSIM-RD, on startup_temporal_ref + R2 refinement + VAQ | veryslow | -0.34 % | +4.06 / +3.83 % | +0.00 / -0.02 | fails on top of variance AQ |
| CSF trellis + SSIM-RD repair: without variance AQ, on startup_temporal_ref + R2 refinement + key cap | veryslow | -1.66 % | +3.39 / +3.34 % | -1.38 [-2.63, -0.26] / -1.38 [-2.65, -0.24] | kept; replaces variance AQ (-0.40 / -0.38), which goes off |
| CSF trellis + SSIM-RD, on startup_temporal_ref + base_mc_aq + key cap | medium | -0.25 % | +7.32 / +6.88 % | +1.09 / +1.01 | rejected: on from slow down |
| CSF trellis + SSIM-RD, on the same | faster | +0.23 % | +2.00 / +1.99 % | +0.43 / +0.43 | rejected |

Monotone ladder clean-up (owner rule 2026-11-29, from the scores above; no re-screens):
rate.base_mc_aq_qp 4 goes on at fast (-0.10 / -0.08, at the threshold between passing faster
and medium), so it is on faster..slow and off slower, veryslow; the R2 refinement goes off at
fast (-0.20 / -0.24, its neighbours faster and medium fail; under the 0.3 bar for a
non-monotone exception), so it is on slow..veryslow; rate.key_aq_qp 4 goes off at slow (the only
passing rung, -0.04 / -0.05), so it is off everywhere; the stillness key cap 0.7 is on at every
rung (each within the key-frame allowance); split_override is off everywhere.

Not replayed (no VVC CBR stream change): constant_qp, the default-off engine additions, the
fixed-QP profile commits (d0bf64eb4, 6b6450187, a36a0a583), e726dcb16 (first_key_model 2 only;
VVC runs 0), 2ba71ce99 (HEVC key trellis), 1a1495f6a (reverted by 5f48a1c4c); stream.encoder_info
is metadata, decided outside the gate.
Results: `~/nanocodec-data/bench/devscreen/results/20261129-vvc-chain-*.json`.

## H.264 replay chain (2026-11-29)

Each H.264 adoption since 1f425f5ef, replayed in landing order on the 11-23 baseline
(d59c940fb) through the timed dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the
rung's front slope; kept only when, on both chips, the score's 95 % interval lies below 0 or the
score is at most -0.10). Figures are c8i / c8g; dJ is shared (bit-exact streams).

R2 = rate.key_cap_frames_first 12, first_key_keep_loan 1, first_key_refine_qp 9,
first_key_refine_frame 2, first_key_refine_mv_shoulder 1, first_key_refine_cam_shoulder 1,
first_key_refine_cam_scale 2, first_key_cold_learn_damp 0.7, r1_inter_min_3 1, r1_rd_split 1,
r1_lambda_scale 0.7. "cap parts" = key_cap_frames_first, first_key_keep_loan,
first_key_cold_learn_damp.

| change | rung | on | dJ | score | decision |
|---|---|---|---|---|---|
| R2 | medium | baseline | -1.59 % | -1.30 / -1.30 | kept |
| R2 | fast | baseline | -1.82 % | -1.46 / -1.43 | kept |
| startup_temporal_ref 0.18 | medium | R2 | -0.44 % | -0.49 / -0.57 | kept |
| startup_temporal_ref 0.18 | fast | R2 | -0.40 % | -0.59 / -0.61 | kept |
| scaling_list 1 | medium | R2 + startup | -1.91 % | -1.51 / -1.83 | kept |
| scaling_list 1 | fast | R2 + startup | -1.70 % | -1.53 / -1.71 | kept |
| drop R2's cap parts (refine-only R2) | medium | R2 + startup + SL | +0.18 % | +0.20 / +0.24 | rejected: medium keeps full R2 |
| drop R2's cap parts (refine-only R2) | fast | R2 + startup + SL | -0.93 % | -0.82 / -0.93 | kept: fast runs refine-only R2 |
| key-frame intra trellis (i16x16, i8x8, i4x4, key lambda 0.5) | medium | R2 + startup | -0.31 % | +0.10 / +0.05 | rejected (alone on the baseline -0.11 / -0.24); repairs on screen |
| key_aq_qp 4 | medium / fast | baseline | -0.01 / +0.07 % | -0.13 / -0.03; +0.21 / +0.11 | remediate (c8g not below the bar at medium) |
| base_mc_aq_qp 4 | medium | baseline | +0.12 % | +0.55 / +0.67 | remediate |
| planner.split_override 1 | medium / fast | baseline | +0.02 / +0.08 % | +0.30 / +0.28; +0.49 / +0.41 | remediate |
| subpel_skip_lambda 0.4 | medium / fast | baseline | 0.00 % | +0.04 / -0.01; +0.06 / -0.06 | remediate (CPU-only, no gain) |
| key_cap_buffer 0.4 + still 1 | medium / fast | baseline | +0.62 / +0.54 % | +0.55 / +0.57; +0.51 / +0.41 | remediate (over the +0.3 key-frame allowance) |
| persist.reuse_keys 0 | medium | baseline | -0.00 % | -0.01 / +0.00 | remediate |
| recode_overflow 0.95 | medium | baseline | +0.16 % | +0.30 / +0.28 | remediate |
| split_gate_lambda 1.8 + nonbase_min_quantizer 0.5 | fast | baseline | +0.07 % | +0.12 / +0.21 | remediate |

First landing (3bb19893f): medium R2 + startup + scaling lists, fast the same without the
cap parts. Then every change was screened at the ends of its range and medium, the passers
confirmed per rung and mechanism group on each rung's 11-23 state, and the ladder made
monotone (CLAUDE.md "Monotone ladder"):

| change | veryfast | faster | fast | medium | slow | slower |
|---|---|---|---|---|---|---|
| R2 refinement (refine-only) | +0.01 / +0.01 off | -1.47 / -1.58 on | on | on | -1.61 / -1.61 on | on (full R2 -1.66 / -1.66) |
| R2 cap parts | off (+0.28 / +0.30 for them) | off (-0.62 / -0.61 without) | off (-0.82 / -0.93) | on (owner, 2026-11-29: `Non-monotone:`, dropping them +0.20 / +0.24 and +0.09 / +0.05) | off (-0.69 / -0.67) | on (+0.61 / +0.61 without) |
| startup_temporal_ref 0.18 | -0.72 / -0.68 on | -0.67 / -0.61 on | on | on | -0.60 / -0.60 on | -0.40 / -0.41 on |
| scaling lists | -0.17 / +0.12 off | -1.62 / -1.96 on | on | on | -0.91 / -1.02 on | +0.58 / +0.57 off (`Non-monotone:`, slow -1.28 / -1.37) |
| split_gate 1.8 + nonbase_min_quantizer 0.5 | +0.03 / +0.09 off | -0.22 / -0.22 on (`Non-monotone:`) | +0.12 / +0.21 off | off | off | off |

Off everywhere (ends and medium all fail): key_aq_qp 4, base_mc_aq_qp 4, split_override 1,
subpel_skip_lambda 0.4, key cap 0.4 + still 1 (over +0.3 at every rung), reuse_keys 0,
recode_overflow 0.95, the key-frame intra trellis (two repairs at medium), exact_finalists 2
(veryfast, faster), adapt.refine (veryfast), intra8x8 0 (faster), the slower intra RD bundle.

Front checks (main 3bb19893f, score c8i / c8g): medium vs 11-25 -4.52 / -4.41, vs 0.9.0
-0.70 / -0.97; fast vs 11-25 -5.47 / -5.17, vs 0.9.0 -1.34 / -1.66 (fast is unchanged by the
rung landing).

## AV1 replay chain (2026-11-29)

Each AV1 adoption since 1f425f5ef, replayed on the 11-23 baseline (d59c940fb) through the timed
dev screen (`nceval.quick`, 12 DEV clips, c8i and c8g, k the rung's front slope; score = dJ + k
dCPU; kept when, on both chips, the score's 95 % interval lies below 0 or the score is at most
-0.10; the stillness key cap up to +0.3). Until 07:20 one step at a time per rung; then, by the
owner's monotone-ladder rule, each change at the two ends of its range and at medium on each
rung's accepted state, passers confirmed per rung in one bundle per mechanism group, the pattern
made monotone along veryfast, faster, fast, medium, slow, slower. Figures are c8i / c8g scores;
"c8i" alone where the c8g pool lost the clips (release-limit quarantines, fixed in a9d3f8c32) and the
c8i chip already fails.

Landed (fdaf59292 and the monotone-ladder commit after it):

| change (commit) | on at | scores |
|---|---|---|
| adapt.quarter (71e88d783) | veryfast, faster | vf -1.08 / -1.07; fast +0.04 / +0.06, medium +0.00 / +0.03, slower -0.01 (c8i): off there |
| adaptive depth stage (463ba8a1a) | veryfast, faster | vf -0.07 / -0.16 (taken for a monotone ladder); fast +0.03 / +0.06, medium +0.02 / +0.04, slower +0.01 / +0.02 |
| worst-cell zero gate (f4d740dc2) | faster, fast | faster -0.40 / -0.59; fast in its group bundle -0.20 / -0.10 more; medium -0.02 / -0.08, slower +0.15 / +0.15; veryfast +1.21 / +1.68 (keeps 64) |
| cold-start temporal scaling (5f6676444) | every rung | vf -0.82 / -0.83, faster -0.84 / -0.78, fast -0.59 / -0.60, medium -0.40 / -0.42, slower -0.65 / -0.66 |
| in-frame rate steering (504d4ebfa, e17cf092c) | every rung | vf -0.22 / -0.29, medium -0.20 / -0.21, slower -1.11 / -1.10 |
| R2 refinement without the cap part (e16600efe) | fast, medium | fast -0.15 / -0.19, medium -1.13 / -1.18 |
| full R2 with the first-key cap part | slow, slower | slow -0.63 / -0.63, slower -0.64 / -0.67 |
| stillness key cap at 0.7 (e0b983f17) | faster to slower | vf +0.20 / +0.28 (first, still 0.8) passed but fails static_recovery (layered Veryfast, frame 28: 47.81 against 51.27 dB): veryfast keeps 0.8, remediate; faster +0.09 / +0.06 (at 0.4; now 0.7 for the ladder), fast +0.07 / +0.13, medium +0.07 / +0.06, slow -0.09 / -0.09, slower +0.14 / +0.15 (key-frame exception) |
| key-frame intra bundle (519034459) | fast to slower | fast -0.67 / -0.59, medium -0.45 / -0.41, slower (with key RD shapes) -0.43 / -0.42 |
| multi-set key CDEF (c477cd5ac) | fast (2 sets), medium to slower (4) | medium on the bundle -0.30 / -0.25 (2 sets -0.23 / -0.17), slower -0.15 / -0.15, fast on its group 2 sets -0.17 / -0.16 (4 sets -0.15 / -0.07) |
| cadence leaf penalty 2 (6405c86c4) | faster to slower | faster -0.83 / -0.87, medium -0.58 / -0.62, slower -0.51 / -0.51 |
| delta_q_res 2 (53620f8dd) | faster to slower | faster -0.33 / -0.31, fast -0.34 / -0.32, slower -0.26 / -0.25; medium +0.02 / +0.02 (taken for a monotone ladder) |
| cadence depth above 1 (60610ba58) | medium to slower | medium -1.41 / -1.42, slow -1.67 / -1.67, slower -1.51 / -1.51; inert at fast and faster |
| trellis lambda 0.8 (6da497969) | medium (default), slow, slower | slow -1.12 / -1.14, slower -0.94 / -0.96 |

Group confirmations: fast key group (bundle, cap 0.7, key CDEF 2) -0.51 / -0.45, its leaf
penalty + delta_q_res + zero gate -0.95 / -0.91; medium depth + leaf + delta_q_res on bundle +
CDEF -1.54 / -1.57; slower start-up + in-frame -1.71 / -1.69, key group (bundle, shapes, CDEF 4,
cap 0.7) -0.41 / -0.39.

Remediate (each rejected at every rung screened; fix candidates in the ledger rows):

| change (commit) | scores |
|---|---|
| base-frame MC AQ 4 (e26b2447d) | fast -0.21 / -0.18 alone; medium -0.08 / -0.05, faster +0.56 / +0.74, veryfast +0.87 (c8i), slower +0.16 (c8i): off everywhere (no monotone run) |
| key AQ 4 (ec23bf15f) | vf +0.04 / -0.02, faster -0.07 / -0.03, fast -0.03 / -0.01, medium -0.04 / -0.06, slower -0.01 / +0.00: neutral |
| split override (c1c8f9d27) | vf +1.11 / +1.07, faster +0.74 / +0.60, fast +0.11 / +0.11, medium +0.27 / +0.24, slow +0.07 / +0.05 |
| chroma ramp by quantiser (83bb61993) | vf +0.31 / +0.22, faster -0.06 / -0.06, fast -0.08 / -0.10, medium -0.02 / -0.00, slower +0.05 / +0.06 |
| period-8 cadence (f8c4106f6, 04432ae16) | vf -0.07 / +0.07, faster +0.19 / +0.38, fast +0.09 / +0.09, medium -0.10 / -0.08, slow +0.18 / +0.17, slower +0.24 / +0.27 |
| periodic keys without reuse offsets (fe264a625) | vf +0.01 / +0.03, medium +0.04 / +0.02, slower +0.03 / +0.04 |
| first-key overflow guard (32a5bd739) | vf +0.02 / +0.10, fast +0.23 / +0.19, medium +0.01 / +0.02, slower -0.00 / +0.00 |
| chroma skip zero veto off (0d9f32bc3) | vf +0.17 / +0.24, medium +0.68 / +0.70, slower +1.59 / +1.59 |
| partial forward only at coarse q (fcbda51df) | vf +0.29 / +0.61, medium -0.01 / +0.01 |
| rate-scaling gates 0.5 (c59f979bc) | faster +0.94 / +0.89, vf +0.81 / +1.08 |
| VP9 veryfast key moves (fa55faa23) | vf +0.57 / +0.40 |
| key-frame intra bundle at faster and veryfast | faster +0.27 / +0.52 (repairs: key intra modes only +0.74 / +0.88, restoration only -0.15 / -0.06), vf +2.12 / +2.36 |
| full R2 at veryfast (coordinator request) | +1.88 (c8i; c8g lost) |
| R2 at faster | full +0.86 / +1.08, refine-only +1.05 / +1.17 |

Results: `~/nanocodec-data/bench/devscreen/results/chain-av1-batch1.json` to `chain-av1-batch11.json`,
the chain's `~/nanocodec-data/scratch/chain-av1/result-*.json`.
