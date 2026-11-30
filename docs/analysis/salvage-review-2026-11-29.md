# Salvage review of the rejected and remediate items since 11-23 (2026-11-29)

**Owner order.** Go through every rejected or "remediate" item since 11-23 and judge the idea, not
just the verdict: was it sound, and can a modified version (gated, cheaper, fewer rungs, another
value, a repaired defect) be salvaged? The old 12-clip screen could not separate a typical effect
from noise (screen-reliability-2026-11-29.md: about 55 clips for a typical change, 50 % of null
changes accepted), so its rejections are as weak as its acceptances. Today's three repairs
(av1@veryfast partial-transform gate, the fade lift's camera-shake guard, h264@veryfast exact
finalists) were each a narrow defect inside a sound idea.

**Sources.** remediation-2026-11-28.md (the replay chains of all six codecs), the ledger's ideas
with outcome rejected / remediate / held dated 11-23 or later (482 rows; 191 are exact kernel or
decoder speed-ups, below), the per-clip tables of the stored screens
(`~/nanocodec-data/bench/devscreen/results/*.json`), worst-clip-hunt, av1-profile,
key-frame-size-vs-references and screen-reliability (all 2026-11-29).

**Reading the evidence.** Score = dJ + k·dCPU (J-percent, k the rung's front slope,
`eval/configs/front_k.json`); c8i / c8g. "DEV-12" is the replay's fixed 12-clip screen: its
per-arm SD of the mean is about 0.3 for a typical change, so |score| < 0.3 on DEV-12 is no
evidence either way. A consistent per-clip sign (most clips the same way) is evidence even at 12
clips; a mean carried by one clip is not.

## 1. Triage

One row per idea, its rungs grouped. "Rank" orders the salvage queue by expected front gain ×
probability / cost (A worked today, B worth a check when A is done, C not worth money now,
— nothing to salvage).

### 1a. Speed–quality levers

| # | item (rungs) | idea, mechanism | evidence: effect against noise, per-clip pattern, CPU | sound? | best salvage | cheapest decisive check | rank |
|---|---|---|---|---|---|---|---|
| L1 | HEVC fine-floor gate, 8x8 inter CUs gated on camera motion (`planner.fine_floor_*`; slow, slower; D3 of the worst-clip hunt at medium) | 8x8 inter CUs pay on fixed cameras (their partition bits are inherited), not on moving ones; a per-superblock linear gate on camera motion and static share | 11-24 L3 (108 clips): slower -0.78 / -1.25 % J, final -1.51 / -1.73 %, in a bundle with `planner.rd_split_margin` 1.254 that held CPU at -1.8..+6.4 %; slow -2.2 / -2.4 % (bundled with a context loosening, +15..27 % CPU). Held only on class guards (bodycam +2.9 %, videocall +1.8 %, a first-key pulse 0.01 dB over). D3 at HEVC medium (16 clips, 11-29): dJ -0.57 % at +13.7 % CPU, gains on fixed cameras (-2.4..-4.7 %), the gate opened there at +17..34 % CPU | yes: the measured cause (camera) is the gate's input; large-sample evidence | first the 11-24 bundle at slower (failed); then a repaired gate: the per-superblock motion gain instead of the static share, the split margin dropped | free build-box A/B on the failed screen's clips, then adoption screens on disjoint draws | A: **landed** (HEVC, VVC, VP9) |
| L2 | AV1 veryfast key planning carried from VP9 veryfast (`rate.period_ceiling` 1, `rate.key_still_boost`, `planner.intra_plan` 2; fa55faa23) | the target as a ceiling over each key period, finer keys on fixed cameras, transform-cost key planning: every other AV1 rung runs the first two (period ceiling 1, still boost 6) | DEV-12: dJ -0.90 % at +2.6 / +2.3 % CPU, score +0.57 / +0.40 at k 0.573. The three were screened as one arm; `intra_plan` is the one with CPU (key planning), the rate moves cost none | yes for the rate moves (on at every other rung); `intra_plan` 2 is a CPU trade veryfast cannot pay | a defect in the bundle: drop `intra_plan`, take faster's rate values (period ceiling 1, still boost 6), which also makes the ladder uniform | stage 1 at av1@veryfast (one arm: ceiling + boost 6) | A: no verdict, -0.15 on c8g |
| L3 | VP9 unified structure at slow and slower (`structure.unified` 1; today `refs.second` 2 on every frame) | one reference plan for every rung instead of slow's second reference on every frame | DEV-12: slower dJ +0.62 %, CPU -13.3 / -14.9 %, score -0.49 / -0.63; slow dJ +0.50 %, CPU -5.5 / -5.8 %, -0.00 / -0.03. Not landed: it changes the slow rungs' design and spacing (owner question) | yes (a CPU saving at a small J cost, priced) | a decision, not a repair: measure slower on the sized screen so the owner decides on real numbers | none: the owner keeps it held (coordinator, 2026-11-29) | — |
| L4 | Rate-scaling gates (c59f979bc: depth removal, partial forward, non-base shortcuts stop below relative quantizer 0.5; AV1 faster, VP9 veryfast, AV2 faster G2, HEVC faster) | at fine quantizers the cheap shortcuts cost quality; open the full search there | AV1 faster +0.94 / +0.89 (CPU +8 %); VP9 veryfast +0.91 / +0.85, its parts +0.40 / +0.17 and +0.42 / +0.52; AV2 faster G2 -0.68 % J for +4.8 / +6.0 % CPU, +0.11 / +0.32; HEVC faster depth removal -0.00 / +0.01. The partial-transform part alone landed at av1@veryfast (-0.88 on 61 clips); at av1@faster it is -0.15 [-0.77, +0.29] (16 wide clips). The quality gains are upper-regime (600-4000 kbit/s, -1.4..-20 %); at the benchmark's rates they shrink to -0.2..-0.7 % | yes, but the benchmark rates are mostly below the gate | a per-block gate (textured / high-residual blocks) or a λ-scaled floor in place of the 0.5 step; a lower threshold (0.3) puts the CPU only where the quantizer is finest | free: one high-rate clip at AV2 faster, G2 at 0.3 against 0.5 (dJ per % CPU); a screen only if the ratio beats k | C |
| L5 | First-key (R2) refinement on the fast rungs (AV1 veryfast / faster, AV2 faster, VP9 every rung, VVC faster / medium) | code the first key twice, the second against per-block motion, so the key the scene inherits is better placed | AV1 faster refine-only dJ -0.30 % at +3.2 / +3.4 % CPU (+1.05 / +1.17); AV1 veryfast dJ +0.05 % at +3.2 % (+1.88); VP9 rejected on all six rungs (dJ +0.2..+1.2 %); VVC medium -0.02 / -0.01 (dJ -0.54 %, CPU +2.9 %). The 16-clip wide re-check confirms the group where it is on (AV1 +1.74, AV2 +3.72, HEVC +1.68, H.264 +2.53 for 11-25's values) | yes where the key is a small share of the encode; at the fast rungs its J gain is small (-0.3 %) | a cheaper refinement cannot help: even free, -0.3 % is under the noise and the gain is not there at veryfast | none needed: closed | — |
| L6 | Variance AQ (`rate.aq_strength` 0.25; HEVC, VVC) | x264-style variance AQ: flat blocks finer, detailed coarser | HEVC medium dJ -0.27 %, CPU +3.8 / +4.1 % (+0.13 / +0.16); fast, faster dJ +0.2..+0.4 % (lose); VVC medium -0.31 % at +2.7 %, veryslow kept then replaced by CSF trellis. The map is free (pre-analysis variances, aq.rs); the CPU is in coding with per-block quantizers | partly: a small J gain at medium only | a cheaper implementation would need the block-QP coding cost attributed first (callgrind); the J gain (-0.3 %) caps it at about -0.2 | free callgrind of HEVC medium on/off to find the +4 %; then decide | C |
| L7 | Base-frame MC AQ (`rate.base_mc_aq_qp` 4; every codec) | base-layer blocks that later frames reference get finer (SVT-style) | dJ -0.1..-0.3 % for +0.5..+1.6 % CPU; kept at VP9 slow / slower, VVC faster..slow, HEVC medium..slower; elsewhere ±0.2 on DEV-12 | yes, but its effect is at the noise floor of any affordable screen (power 79 % needs 0.2 points at 64 clips) | none worth a screen: a 0.1-point lever cannot be told from noise | — | — |
| L8 | Split override (`planner.split_override`; every codec) | split past the early no-split exits where quadrants' vectors disagree (scrolling text) | CPU +0.2..+1.6 % with no J on any rung of any codec (DEV-12 and the replay's monotone screens) | yes for its content (text, UI), which the pool does not hold | a content gate (text / sharp edges detector) so it costs nothing elsewhere; product value, not front value | none on the front | — |
| L9 | Key AQ (`rate.key_aq_qp` 4), periodic keys without reuse offsets (`persist.reuse_keys` 0), first-key overflow guard, AV1 period-8 cadence, chroma ramp (VP9, AV1) | each a small rate redistribution | every rung within ±0.1 (key AQ, reuse keys, overflow guard), cadence -0.10..+0.27 with no rung pattern, chroma ramp -0.22..+0.31 with no monotone run | inert: no effect to salvage | — | — | — |
| L10 | AV1 chroma skip zero veto off, H.264 `recode_overflow` 0.95, HEVC key trellis λ 0.5, H.264 key intra trellis, H.264 intra8x8 off at faster, H.264 `subpel_skip_lambda` 0.4 | each a quality or CPU trade | consistent losses: +0.17..+1.59 (veto), +0.23..+0.66 (re-code), +0.12..+0.52 at every HEVC rung (key λ), +0.05..+0.47 (key trellis), +0.76 / +0.68 (intra8x8), 0 J (subpel skip) | no at these values: the losses are consistent across rungs and clips | key trellis λ toward 1 is the old value; nothing new to try | — | — |
| L11 | H.264 faster exact re-ranking of two bilinear finalists (`decision.exact_finalists` 2, `h264.exact_ranking` 0) | rank sub-pel candidates on the cheap bilinear filter, re-rank only two exactly (veryfast's form) | DEV-12: dJ +1.36 % (9 of 12 clips worse, up to +5.4 %) for -2.4 % CPU, +0.67 / +0.53: a real quality loss, unlike veryfast, where the finalists recovered -2.6 % J | partly: at faster the full exact ranking is worth more than its CPU | a different value (3 or 4 finalists) might keep the J; the CPU it saves is at most 2.4 % (0.7 points at k 0.285) | none: the ceiling is 0.7 points and the J loss must fall under it | C |
| L12 | H.264 slower second reference (`refs.second` 2, `second_full` 1) | a long-term high-quality reference on every frame | wide 16: dJ +0.86 % at +23 % CPU (+1.14); the fast front's texture clip -28.6 % | unclear: it loses quality on the pool, which a second reference should not | a texture / periodicity gate (repair candidate in the remediation list); first, why it costs J on the pool | free: per-clip on the wide 16 to see whether the loss is general or a few clips | C |
| L13 | AV1 key-frame intra bundle at faster and veryfast (519034459) | transform-type search, chroma modes and 5-tap restoration on keys | faster +0.27 / +0.52 (dJ -0.80 % at +2.5..3.1 % CPU); restoration alone -0.15 / -0.06 (dJ -0.33 % at +0.4..+0.6 %); veryfast +2.12 / +2.36 | yes at the slow end (landed fast..slower) | restoration alone at faster: -0.1-point effect, under detectability | — | C |
| L14 | VP9 `adapt.refine` at faster | stop the sub-pel walk when the step predicts little | dJ +0.09 %, CPU -0.65 / -0.59 %, score -0.096 / -0.079 (just short of the old -0.10 bar) | yes (a CPU saver), but the effect is 0.1 point | none: a 0.1-point effect needs hundreds of clips | — | — |
| L15 | AV2 `layers.propagation` at fast and faster | base-layer quantizer from what the period's frames reused | J -0.3 % for +3.1..+3.6 % CPU (+0.24..+0.36) | yes at the slow end (on medium..slower) | none: its CPU is the propagation pass itself | — | — |
| L16 | AV1 medium joint retune t28, HEVC slow loosened context gate, the 11-23 joint retunes (tsl-*, tune-fast-*, tr-*, ge-*) | multi-parameter studies | each shrank on held-out clips (winner's curse); t28 was replaced by trellis λ 0.8 alone (landed); the HEVC slow context loosening was -0.20 % ambiguous at its half-way value and HEVC slower already runs without the contexts | yes as searches, superseded since by the replay | none | — | — |
| L17 | Learned oracles and exact top-k leaf coding (11-23) | NN-guided mode / partition / stop decisions | exact choice -3..-5 % J at 2.8-5.2x CPU; the learned rankers lost +0.5..+9 % | the bound is real, the rankers were not good enough | belongs to the learned-search work, not to a parameter salvage | — | — |
| L18 | H.264 neighbour skip (deleted lever), H.264 g2 linear exit shifts | early skip decisions | neighbour skip: worst-frame artefacts (bd_worst_psnr_y +2.8..+3.9) and pan losses; exit shifts: CPU -1..-4 % for J +0.2..+0.4 % (score about 0) on a base two days and 80 adoptions old | neighbour skip no (visible artefacts); exit shifts yes but stale | exit shifts: a re-fit on today's head through `nceval.tune` | — | C |

### 1b. Key-frame size (owner's +0.3 allowance)

| # | item | evidence | sound? | salvage | rank |
|---|---|---|---|---|---|
| K1 | H.264 stillness periodic-key cap | 0.4 failed every rung (+0.33..+1.09); 0.85 within the allowance on every rung | yes | done: 0.85 landed (b05800b92) | — |
| K2 | AV1 veryfast stillness cap 0.7 (first 0.8, still 0.8) | DEV-12 +0.20 / +0.28 (within the allowance), not landed because static_recovery's layered Veryfast check failed (frame 28: 47.81 against 51.27 dB). That failure is the same frame and size as the one the key metadata caused (47.94 against 51.25, bisected to 7cc76ef49), and the test has coded without the metadata since. Re-run today (section 2): 13/13 pass with the cap; the layered recovery is the same at every cap from 0.6 to 1.0 | yes: the misfire was not the cap's | none needed: the key-size screen on today's head | A: **landed** |
| K3 | R2 first-key cap parts at the fast rungs (H.264 veryfast..slow, AV1 veryfast / faster / fast, AV2 fast / faster, VP9 every rung, VVC every rung) | H.264 veryfast +0.28 / +0.30 (at the line); AV1 vf +1.88, faster +0.86 / +1.08; AV2 fast +0.57; VP9 +1.03 / +1.06; VVC medium +1.56 | the cap loses on still scenes (the key is inherited for the whole period): the closed content-adaptive study bounds any frame-0 gate at about 1 % J | none beyond the allowance: closed 2026-11-29 (remediation "Content-adaptive first-key size") | — |
| K4 | AV2 slow stillness cap (0.4..0.9), HEVC medium first-key cap 0.8, VVC stillness cap 0.4 | AV2 slow +0.30..+0.69 at every value; HEVC medium +0.72 / +0.74; VVC 0.4 +0.49..+0.74, 0.7 within the allowance | at these rungs a smaller key costs more than the allowance | VVC holds 0.7; nothing new | — |
| K5 | First-key caps of 11-24 / 11-25 (cap 4-12 inter frames, a refinement P frame at the uncapped key, periodic keys at 12 frames) | quick KILLs, +3..+18 % J | no: a key much smaller than its scene's needs is paid for by every frame that inherits it | — | — |

### 1c. Worst-clip fixes (2026-11-29)

| # | fix | evidence | sound? | salvage | rank |
|---|---|---|---|---|---|
| W1 | Fade lift (`rate.level_step_overshoot`) | 63 clips +0.26 / +0.25, all of it one shaking bodycam (+20.5 %), fixed by the compensable guard (bit-identical there); the rest -1.05 points over 63 clips: expected mean about -0.02 | yes (it fixes fades: lightning -15 %) | none on the front: fades are too rare in the pool; it stays a correct, off mechanism | — |
| W2 | Adaptive layer gate re-fit (AV1 medium) | pool oracle -1.03 %; the best of 1,680 threshold sets +0.03 % | the decision is right on half the content, but no causal signal separates the halves | H.264 low-light term: flat wins -5..-14 % on 3-4 low-light clips of 62; `layers.adaptive_max_inheritance_loss` (off in H.264) is the existing knob | C |
| W3 | Camera-gated 8x8 floor at HEVC medium | +0.88 / +0.83 (CPU +13.7 %) | yes | fewer rungs: L1 | (L1) |

### 1d. Exact speed-ups (not triaged one by one)

191 of the rows (and about 60 of the rest) are exact kernel, decoder, PGO-layout or tooling
changes, rejected because their own timing or instruction count measured no gain. Their streams
are identical, so the screen-reliability finding does not touch them: they were measured
directly, and nothing in them is a noisy verdict to revisit. The av1-profile doc's ranked list
(trellis indexing, motion-search batching on the benchmark tiers, mode-decision drivers) is where
that work continues.

## 2. Checks run

All on head 9a884f731 (draw 2026-11-29: the adoption screen's 16 + 47 clips, one per family).

**K2, free (build box).** `static_recovery` (13 tests) with AV1 Veryfast at `rate.key_cap_buffer`
0.7, `key_cap_buffer_first` 0.8, `key_cap_buffer_still` 0.8: 13/13 pass. A temporary sweep of
the layered Veryfast check over caps 0.6 / 0.7 / 0.75 / 0.8 / 0.9 / 1.0 (still 0, 0.8, 1) gave
the same static-half PSNR at every cap (undisturbed 43.45 dB, recovered 49.11 dB from frame 20):
in this 128x64, 30 kbit/s test the cap does not bind once the key metadata is off. The 11-29
failure was the metadata's, not the cap's.

**L1, adoption screen: the 11-24 bundle at hevc@slower** (`inter_min_log2` 3, gate bias 0.5,
camera -1, static +1, `rd_split_margin` 1.254): **DOES NOT IMPROVE**, 63 clips, mean -0.07
(upper bound +0.54); dJ -0.52 %, dCPU +4.81 / +2.07 %; score -0.05 / -0.32. Per clip it is the
D3 pattern: fixed cameras over moving people gain (wildtrack_cam3 -10.4 %, caucafall -8.4 %,
pp22_048 -8.1 %, cevo ukof -7.5 %, aboda -6.3 %, chad -5.6 / -4.9 %), still scenes and phone
calls lose (fit_static_otw399 +4.6 %, portrait crowd +4.3 %, vc1k darklight +4.0 %, two vc1k iOS
+3.4 / +3.6 %); median +0.54 %, 26 of 63 clips gain.

**L1, free (build box): why, and a gate that separates them.** 11 of those clips (7 gainers, 4
losers, picked from the screen above), 150 frames, the benchmark's CBR argv and 4 rungs, PSNR-YUV
(6:1:1) BD-rate from `--sse-log`; CPU from the shared box is indicative only. Against HEVC
slower:

| config | mean BD | gainers kept? | losers fixed? |
|---|---|---|---|
| `rd_split_margin` 1.254 alone | +1.28 % | — | — (+0.4..+3.8 % on every clip) |
| 11-24 bundle (static +1, margin) | -1.74 % | yes | no (otw399 +3.7, vc1k +2.8..+4.4) |
| static 0 / static -1 bias 1 (margin) | -2.04 / -1.89 % | yes | no: identical to ungated on every fixed camera |
| static -1, bias 0.5 (margin) | +1.60 % | no: closed everywhere | — |
| 8x8 ungated | -3.46 % | yes | no (otw399 +3.3, vc1k +1.9 / +2.5) |
| **motion-gain gate: bias -0.05, motion gain 1, camera -1** | **-3.79 %** | **yes (-5..-12 %)** | **yes (otw399 -1.0, vc1k 0.0 / +0.0)** |
| the same, bias -0.15 / -0.30 | -2.60 / -0.91 % | partly | yes |
| residual gate (bias -0.5 / -1, residual 1, camera -1) | +0.04 / +0.07 % | no | — |

- The split margin is a quality loss (+1.3 %) that the 11-24 bundle carried; it is dropped.
- Camera motion and static share cannot tell a fixed camera over moving people from a fixed
  camera over a still scene: both are fixed and mostly static. The per-superblock motion gain
  (ln of the 16x16 over the 8x8 motion-search SAD, SVT's `me_dist`) can: the floor opens only
  where 8x8 vectors predict at least 5 % better, so still scenes and phone calls keep 16x16.
- Its CPU on these (fixed-camera-heavy) clips is about half the ungated floor's.
- The same gate on the same clips, other rungs (quality only): HEVC medium -2.30 % (ungated
  +0.98 %), VVC slow -4.08 % (ungated -4.41 %, half the CPU), AV1 slow -2.07 % (ungated -2.08 %,
  the gate saves less CPU there).
- These clips were picked from the screen that failed, so their figures are optimistic; the
  decision is a screen on a disjoint draw (below).

**L1, adoption screen: the motion-gain gate at hevc@slower** (`inter_min_log2` 3,
`fine_floor_bias` -0.05, `fine_floor_motion_gain` 1, `fine_floor_camera` -1; `--disjoint-from`
the failed screen, so no clip it was designed on): **IMPROVES THE FRONT**, 61 clips, mean -1.34,
upper bound -0.74; dJ -1.76 %, dCPU +4.17 / +3.06 %; score -1.36 [-2.16, -0.67] / -1.47 [-2.29,
-0.75]. 37 of 61 clips gain, median -0.25 %; the gains are fixed cameras over moving people
(uvg volleyball -13.2 %, towncentre -11.9 %, pp22 lowlight -11.0 %, wildtrack_cam1 -10.4 %,
roundabout -8.2 %), the worst clip +1.96 % (static_chirla), no LOOK flag.

**L2, adoption screen: AV1 Faster's rate set at av1@veryfast** (`rate.period_ceiling` 1,
`rate.key_still_boost` 6, without `planner.intra_plan` 2): stage 1 (16 clips) -0.25, so on to
stage 2; **NO VERDICT** at 63 clips: c8i lacked CPU on 7 clips (the PC's scorer was killed by
systemd-oomd while three screens scored at once, and the one re-request did not recover them).
c8g, all 63 clips: dJ -0.26 %, dCPU +0.20 %, score -0.15 [-0.38, +0.09]. The bound crosses 0,
so it would not pass the rule either way: a real but small gain (about 0.15 points), under what
64 clips can resolve. Not landed.

**K2, adoption screen with the key-frame allowance (`--key-size`) at av1@veryfast**
(`key_cap_buffer` 0.7, `key_cap_buffer_first` 0.8, `key_cap_buffer_still` 0.8): stage 1 +0.10;
**IMPROVES THE FRONT** under the allowance at 63 clips: mean +0.15, upper bound +0.27 (below
+0.30); dJ +0.15 %, dCPU -0.08 / +0.07 %; score +0.10 [-0.04, +0.26] / +0.19 [+0.06, +0.33]; no
LOOK flag. **Landed d3db6d60b.** preset_identity (`--codecs av1`): 30/30 identical (its short
clips hold no periodic key); monotone check passes.

**L1 carried to the other rungs and codecs** (the same gate, each `--disjoint-from` the design
screen; build-box quality first on the 11 design clips: HEVC fast -1.65 %, faster -0.35 %, VVC
medium -2.64 %, AV1 medium -1.47 %, AV1 slow -2.07 %, VP9 slow -1.72 %):

| rung | clips | dJ | dCPU c8i / c8g | score c8i / c8g | upper bound | verdict |
|---|---|---|---|---|---|---|
| hevc@medium (k 0.106) | 61 | -1.25 % | +3.10 / +2.83 % | -0.92 / -0.95 | -0.41 | IMPROVES THE FRONT |
| vvc@medium (k 0.184) | 61 | -1.59 % | +4.19 / +3.49 % | -0.82 / -0.95 | -0.33 | IMPROVES THE FRONT |
| av1@medium (k 0.141) | 61 | -0.57 % | +2.38 / +2.15 % | -0.24 / -0.27 | -0.00 | IMPROVES THE FRONT (at the line) |
| vp9@slow (k 0.091) | 61 | -0.87 % | +3.79 / +3.10 % | -0.52 / -0.58 | -0.24 | IMPROVES THE FRONT |
| av1@slower (k 0.079; 11-30) | 61 | -1.09 % | +5.62 / +4.52 % | -0.64 / -0.73 | -0.30 | IMPROVES THE FRONT |
| hevc@fast (k 0.25; 11-30) | 15 | -0.84 % | +3.73 / +3.53 % | +0.10 / +0.05 | +0.39 | DOES NOT IMPROVE (stage 1) |
| vp9@medium (k 0.165; 11-30) | 15 | +0.16 % | +1.66 / +1.45 % | +0.43 / +0.40 | +0.73 | DOES NOT IMPROVE (stage 1) |

The 11-30 screens (draw 2026-11-30, `--disjoint-from` the same codec's 11-29 screen of the gate,
so none of its 61 families) extend the run: AV1 slower passes, so AV1 runs the gate medium..slower
(slow unscreened between two passing rungs); HEVC fast and VP9 medium fail at stage 1, so HEVC
stays medium..slower and VP9 slow only (each the fast end of its run). AV1 slower's 31 of 61
clips gain, the gains on fixed cameras over moving people (caucafall walk -8.2 %, cevo indoor
-5.6 %, pp22 crowd -5.5 %); worst clip +1.5 % (waterfall), no LOOK flag.

**Landed.**
- d3db6d60b: AV1 Veryfast stillness key cap (K2).
- dee9bd084: HEVC medium..slower motion-gain 8x8 gate (L1), in DEFAULT_PARAMS; faster and fast
  pin the 16x16 floor; veryslow keeps its ungated 8x8 floor (`Non-monotone:`, coordinator
  decision). preset_identity: medium, slow, slower change; faster, fast, veryslow identical.
- 3d390f6d8: VVC medium and slow, the same gate and values; slower and veryslow keep their
  ungated 8x8 floor. preset_identity: medium and slow change.
- VP9 slow, the same gate (this commit); slower keeps its ungated 8x8 floor. preset_identity:
  27/30 identical, only slow changes.
- AV1 medium passed at the line, but its monotone run would put the gate on slow and slower
  unscreened (no AV1 rung codes 8x8 today): not landed within this task's budget; the slower
  end's stage 1 is the next check.
- AV1 medium..slower (11-30), after slower passed: in AV1 DEFAULT_PARAMS; fast, faster,
  veryfast and the spatial-layer files pin the 16x16 floor.

## 3. Spend

The account read $950.47 before the first screen and $955.16 (about $4.69 booked so far) after the last (pool charges
book late). About $0.3 of it was a stage-2 re-request after systemd-oomd killed the PC's scorer
while three screens scored at once (now at most two). Every build-box check was $0 of spot.
The screen planner prints "~$1.20" for every one-arm screen whatever the rung, above the $1
line; the screens were run at the doc's measured $0.1-0.7 each and reported.

## 4. Still worth doing

| item | next step | cost |
|---|---|---|
| L1 at AV2 | build-box quality on the design clips first, then a screen | $0, then about $0.3 |
| L2 AV1 veryfast rate set | a re-screen on a new day's draw only if bundled with other veryfast rate work (0.15-point effect) | $0.3 |
| L6 variance AQ | callgrind on/off at HEVC medium to find the per-block-QP coding cost | $0 |
| L12 H.264 slower second reference | per-clip of the wide-16 screen, then a texture gate | $0 |
