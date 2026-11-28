# Front regressions 2026-11-25 → 11-28: root-cause analysis (2026-11-28)

Owner question: three days of accepted "improvements", each with its own passing evidence,
add up to a worse speed–quality front on several codecs. How does our process let that land?

Facts only. A figure gives its source; anything not measured is marked **unknown**.
Scratch scripts and raw outputs: `~/nanocodec-data/scratch/front-regress/` (scratch, not
kept). Rented CPU runs: `~/nanocodec-data/work/cpu-ab/run-20261128-19*`.

## 1. Summary

1. **The acceptance rule's CPU half stopped being applied, and nothing said so.**
   - **11-26 to 11-28:** no acceptance row in the ledger has a CPU charge (0 of 941).
   - **11-24 and 11-25:** 36 of 784 and 91 of 601 rows have one.
   - **Every nceval.quick output since 11-27 18:00** (about 80 files) has `dcpu: null`.
   - **Why the charge disappeared without notice:**
     - `nceval.quick` returns no charge when `--cpu-summary` is not given.
     - `interval.clip_j` scored a missing dCPU as 0 %.
     - So a verdict on quality alone printed and read like a priced one.
     - Landing checked nothing about CPU.
2. **The CPU that was measured, by hand, sampled the wrong content and the wrong rate.**
   - **The samples:**
     - decision CPU: one clip per class, the longest one, at its first (lowest) rung;
     - the hand-run key-share A/Bs: three `long.json` clips at 600 kbps;
     - the rate-scaling audit: callgrind on two clips.
   - **None of them has a videocall clip.** The history's fast subset has 5 of 30.
   - **The 0.8.0 → 0.9.0 slowdown depends on content and rate:**
     - AV1 faster: +28 % on a videocall clip against +5 % on a drone clip;
     - AV1 faster at 150 kbps: +7 % against +15 % at 500 kbps.
3. **Changes known to lose were adopted anyway:**
   - net scores above zero at the rung's own front slope;
   - "marginal, no ladder holes";
   - "within the +0.3 rule": that rule is about shared against codec-specific code, not about front acceptance;
   - one landed while its CPU A/B "is running";
   - one rate-gate bundle landed with its CPU measured, but never charged.
4. **PGO is not the cause.** Plain and PGO builds of 0.8.0 → 0.9.0 slowed by the same amount on both chips (§3).
5. **The CPU fixes of 11-28 were real but partial.**
   - f3fb8b55a turned rate.base_mc_aq_qp off for H.264 only.
   - The same A/B for the other five codecs (about −1 to −4 % CPU) was stopped without a summary and never acted on.
   - The speed the reverts returned was then spent again by changes adopted without a charge (§6).

## 2. The front, 11-25 → 11-27 → 11-28

From `~/nanocodec-data/bench/bp4-prep/reports/history-{c8i,c8g}.txt` (BP-4 fast subset, 30
clips, CBR full ladder, PGO builds timed on c8i.metal / c8g.metal):

- **Builds:** 11-25 is 93af58229, 11-27 is 0.8.0 (66b747e5b), 11-28 is 0.9.0 (042fd9eb1).
- **Conditions:** every day's jobs use the same command conditions: `--strict-buffer`, buffer 1000 ms, the same `--param` set, checked in each day's `jobs.json`.
- **Score:** dJ (BD-J change in the screens' units) + k·dCPU, where k is the rung's front slope (`eval/configs/front_k.json`). Negative is a front gain.
- **Columns:** c8i first, then c8g net. Script: `days.py`.

| rung | 25→27 | 27→28 | 25→28 c8i | 25→28 c8g |
|---|---|---|---|---|
| AV1 veryfast | +4.25 | +0.84 | **+5.10** | **+5.08** |
| AV1 faster | +2.86 | +1.59 | **+4.44** | **+3.97** |
| AV1 fast | +0.61 | -0.36 | +0.26 | +0.14 |
| AV1 medium / slow / slower | +0.23 / +0.05 / -0.14 | -0.28 / -0.12 / +0.11 | -0.05 / -0.07 / -0.03 | -0.18 / -0.09 / -0.15 |
| AV2 fast / faster / medium | +1.75 / +1.84 / +1.26 | -0.39 / -0.30 / -0.13 | **+1.36 / +1.52 / +1.13** | +1.87 / +1.88 / +1.28 |
| AV2 slow / slower | +0.24 / +0.44 | -0.05 / -0.07 | +0.19 / +0.38 | +0.26 / +0.38 |
| VP9 veryfast / faster / fast | +1.98 / +0.89 / +2.05 | +0.23 / -0.40 / -0.45 | **+2.19 / +0.48 / +1.60** | +2.27 / +0.54 / +1.61 |
| VP9 medium / slow / slower | +0.57 / -0.02 / -0.19 | -0.85 / -0.38 / -0.60 | -0.28 / -0.40 / -0.79 | -0.72 / -0.65 / -1.01 |
| VVC faster / fast / medium | +0.40 / +0.95 / +0.93 | -0.38 / -0.44 / -0.37 | +0.02 / **+0.51 / +0.56** | +0.10 / +0.36 / +0.58 |
| VVC slow / slower / veryslow | +0.94 / +0.32 / +0.58 | -0.69 / -0.36 / +0.04 | +0.24 / -0.04 / **+0.61** | +0.19 / -0.05 / +0.69 |
| H.264 veryfast / faster / fast | +1.98 / +2.36 / +1.88 | -2.62 / -5.11 / -4.10 | -0.73 / -2.80 / -2.23 | **+2.11** / -1.29 / -1.15 |
| H.264 medium / slow / slower | +1.60 / +1.34 / +1.35 | -3.22 / -2.64 / -2.11 | -1.63 / -1.34 / -0.79 | -1.29 / -1.36 / -0.81 |
| HEVC fast / faster / medium | +2.61 / +3.10 / +0.42 | -2.66 / -3.60 / -2.82 | -0.06 / -0.50 / -2.40 | +0.38 / -0.21 / -2.13 |
| HEVC slow / slower / veryslow | +1.12 / +0.13 / +0.14 | -2.75 / -3.14 / -1.98 | -1.64 / -3.01 / -1.85 | -1.45 / -2.65 / -1.62 |

- **11-25 → 11-27 (0.8.0) made every rung but four worse** on c8i.
- **11-27 → 11-28 recovered H.264 and HEVC**, through the Gemini-audit reverts and the psychovisual adoption. It also recovered VP9's upper rungs and VVC.
- **AV1's fast end got worse again.**
- **Net 11-25 → 11-28, the front is behind 11-25 at:**
  - AV1 veryfast and faster;
  - AV2 fast, faster and medium;
  - VP9 veryfast, fast and faster;
  - VVC fast, medium and veryslow;
  - H.264 veryfast on c8g.
- **Net 11-25 → 11-28, the front is ahead at:**
  - H.264 faster to slower;
  - HEVC medium to veryslow;
  - VP9 medium to slower;
  - AV1 medium to slower, by under 0.2.

## 3. Plain against PGO, and the content and rate of the slowdown

**Setup:** `tools/dev/aws_cpu_ab.py`, 0.8.0 against 0.9.0 release binaries, both plain and PGO
(`~/nanocodec-data/release/builds/{66b747e5,042fd9eb}/{x86_64,aarch64}/{plain/,}nanocodec`).
Three clips from the history's fast subset (`ho_vcd2_38ab…` videocall, `ho_wm_drone_deutsche…`
drone, `ho_wm_music_earth…` crowd), 150 frames, CBR under the benchmark's conditions, 3
interleaved rounds on one core. Cost about $0.15.

Cycle change, 0.9.0 against 0.8.0 (95 % interval in the summaries):

| rung | c8i plain | c8i PGO | c8g plain | c8g PGO | c8i plain at 150 kbps |
|---|---|---|---|---|---|
| AV1 veryfast | +3.5 | +2.9 | +1.5 | +1.5 | +0.8 |
| AV1 faster | +15.4 | +15.5 | +13.7 | +13.7 | +7.1 |
| AV1 medium | +5.4 | +5.9 | +4.5 | +4.7 | +4.5 |
| AV1 slower | +7.5 | +7.0 | +6.2 | +6.6 | +8.1 |
| AV2 faster | +10.0 | +9.3 | +8.9 | +9.8 | +6.2 |
| VP9 veryfast | +11.8 | +10.1 | +10.6 | +9.6 | +4.4 |
| HEVC slower | +2.8 | +1.9 | +5.7 | +4.1 | +5.4 |
| H.264 slower | +2.8 | +2.9 | +3.1 | +2.3 | +3.8 |
| VVC medium | -3.7 | -4.0 | -4.3 | -3.6 | -3.8 |
(The other columns are at 500 kbps.)

- **Plain and PGO move together on both chips**, within about 1.5 points. So the PGO training is not the cause. The plain builds, the ones the screens time, slowed as much.
- **The size depends on content.** AV1 faster on the videocall clip: +28.6 % (c8i plain, first round), against +5.2 % on the drone clip. VP9 veryfast: +32.2 % against −0.7 %. AV2 faster: +23.4 % against +2.6 %.
- **The size depends on rate.** AV1 faster is +7.1 % at 150 kbps and +15.4 % at 500 kbps. VP9 veryfast is +4.4 % against +11.8 %.

**The three changes most of this content dependence comes from.** They are
c59f979bc and b8fff441f (the "rate-scaling audit" gates) and 519034459 / bb38ddb86 (the AV1 key bundle).
- **Mechanism:** the rate-scaling gates turn speed shortcuts off below relative quantizer 0.5. Easy content at the ladder's upper rungs codes at fine quantizers. The audit itself says the extra work "appears only where the frame quantizer is fine … limited to the top rungs of easy clips".
- **Local timing**, the PC's user time, minimum of 3, videocall clip, 380 kbps, indicative only:
  - VP9 veryfast with c59f979bc's two values set back on the head codes 0.8.0's exact stream: 453 603 B, 0.32 s, against 0.30 s for 0.8.0 and 0.43 s for the head;
  - AV2 faster with b8fff441f's values set back codes 0.8.0's exact stream: 446 542 B, 0.68 s, against 0.61 s and 0.84 s;
  - AV1 faster with c59f979bc's three values set back: 0.47 s, against 0.44 s for 0.8.0 and 0.59 s for the head.
- **The rented leave-one-out on the head** (c8i + c8g, nine levers): §7.

## 4. What each adoption measured, against what the history measures

**What the history measures:**
- 30 fixed clips: bodycam 5, static 5, videocall 5, drone 4, crowd 4, texture 4, lowlight 3;
- 18 of them as 150-frame windows and 12 as 600-frame windows with a key every 150;
- all four ladder rungs per clip;
- the PGO build, timed on metal c8i and c8g.

**What the screens measure:**
- **nceval.quick:**
  - L1: 24 clips, 150 frames, one rung per clip (single-point);
  - probes: 6 clips at the two lowest rungs, 600 f / 1 key every 150 and 900 f / every 300;
  - CPU: only with `--cpu-summary`.
- **Decision CPU** (`nceval.decision_cpu.declared_subset`, when run): one clip per class, the longest one, at its first coded rate, on plain release builds, rented c8i + c8g.
  - The key-share groups' long clips come from classes crowd, drone, lowlight, pan and static. The pool has no 600-frame videocall clip (docs/analysis/av1-key-intra-2026-11-28.md §4).
  - Only the 150-frame group has a videocall clip, at its first rung.

**Adoptions that change AV1, AV2 and VP9 fast-rung streams, and their evidence** (commit messages, docs/analysis, the
quick JSONs under `work/{av1-key-intra,gaudit,psy-rd}` and `scratch/gemini-psy`):

| commit | change | quality evidence | CPU evidence | charged in the verdict | base |
|---|---|---|---|---|---|
| e26b2447d (11-26) | rate.base_mc_aq_qp 4, six codecs | L3 n=98, 150 f | none ("L3 without CPU", f3fb8b55a) | no | 11-26 main |
| c1c8f9d27 (11-27) | planner.split_override on by default | quick L1 | release callgrind, one camera clip | no | 11-27 main |
| c59f979bc (11-28) | rate gates: AV1 faster, VP9 veryfast/faster, H.264 and HEVC fast rungs | quick L1 (AV1 faster −2.58 %, probe −0.05 %; VP9 veryfast −1.36 %, probe −0.18 %) | release callgrind, 40 f, 2 clips (crowd, lowlight), 800 kbps: AV1 faster +0.8 / +8.2 %, VP9 veryfast +6.7 % on lowlight | no | c59f979bc~ |
| b8fff441f (11-28) | AV2 faster gates | quick L1 −1.93 %, probe −0.46 % | build box user time, "±10 %" | no | b8fff441f~ |
| 519034459 (11-28) | AV1 key bundle, veryfast … slower | quick L1 per rung | aws_cpu_ab, both key shares, whole encode (train run's arms, 3 long.json clips): veryfast −0.6 / +1.2 %, slower +7.1 / +4.8 % | by hand in the doc (net = L1 + k·dCPU) | f2f627475 / 213f69a1 |
| bb38ddb86 (11-28) | the same bundle on AV1 faster | quick L1 −0.51 % | the same A/B: +1.2 / +2.1 % | **net +0.19 at k 0.43: losing, adopted** ("within the +0.3 rule", "no ladder holes") | e17cf092c |
| c477cd5ac (11-28) | multi-set key CDEF on veryfast, faster, fast, slower | "marginal" (fast L1 −0.04 %) | aws_cpu_ab, 3 long clips, 600 kbps: −0.4 … +1.5 % | **adopted for "no ladder holes"** | 880d72eb0 |
| 83bb61993 (11-28) | AV1 / VP9 chroma ramp | quick L1 | none stated | no | pre-b8fff441f |
| 756be2d21 (11-28) | AV1 delta_q_res 2 | quick | "entropy syntax only, so no CPU change" (not measured) | no | fce461604 |
| 8eab1b1c7 (11-28) | AV2 slow layer propagation | long-window re-screen | "the paired CPU A/B … is running" at landing | no | 11-28 main |

**The HEVC, H.264 and VVC psychovisual adoptions** (c2d47c6f5, bc65f21c4) are the exception.
- Their commit messages give "J net of rented-core CPU" on c8i + c8g, from decision plans run through aws_cpu_ab.
- Their rungs moved forward in the history (§2).

## 5. Why the CPU charge vanished

- **The switch: 1f425f5ef (11-23 09:42).** It replaced the screens' `--dcpu` with a two-step flow: `--cpu-plan` → aws_cpu_ab `--decision-plan` → `--cpu-summary`.
  - `quick.resolve_cpu` returns None when neither is given.
  - `interval.clip_j` returned `quality + k * (dcpu or 0.0)`.
  - The verdict, the printed J and the ledger row then carried no CPU, and nothing said so.
  - The ledger row's `x86_pct=None` was dropped from the stored row.
- **nceval.train run times every arm itself** (`train.measure_cpu`), so while adoptions went through train, the charge was automatic.
- **Who produced the ledger's rows** (spool `~/nanocodec-data/results/levers.jsonl`, by source path):

| day | rows | priced | priced rows from | unpriced rows from |
|---|---|---|---|---|
| 11-23 | 2091 | 1438 | tune (callgrind) 1140, train bundles 136, quick `--dcpu` 90 | tune ladder, scratch quick runs |
| 11-24 | 784 | 36 | train bundles 36 (the last train ledger rows) | Gemini screens 320 (`scratch/gemini-b*`), cadence and VVC quick runs |
| 11-25 | 601 | 91 | tune sensitivity/search (callgrind) | Gemini 277 (`scratch/gemini-fk`), `work/first-key` quick runs |
| 11-26 | 105 | 0 | - | Gemini 105 (`scratch/gemini-round*`, `gemini-base-mc`) |
| 11-27 | 319 | 0 | - | Gemini 37, Claude quick runs |
| 11-28 | 517 | 0 | - | Gemini 92, Claude quick runs (`av1-key-intra`, `psy-rd`, `gaudit`, rate audit) |

- **Train bundle directories by day** (`results/train/bundles`): 11-21 81, 11-22 140, 11-23 93, 11-24 36, then none until 11-28 (15: the AV1 key-intra train run the owner stopped at 06:52 before it scored).
- **What changed on 11-24 was the tool.** Adoptions moved from nceval.train run to direct quick and levels screens, most of them by the Gemini agent from 11-24 and by Claude agents from 11-27. Neither path needed a charge.
- **The 11-28 "proportionate checks" rule** (CLAUDE.md) says "dCPU within the rung's front slope", but no tool computes or enforces it.
- **Unknown:** whether a launch-path change on 11-24 also played a part, and who decided not to use train run.
- **The ledger copy in the repo stopped at 11-21.** `eval/results/levers.jsonl` was not synced from the spool after that, so a reader of the repo copy sees no rows after 11-21.

## 6. The Gemini-audit CPU fixes, and how the speed was spent again

**Which fixes are in 0.8.0's base** (376dc57ba) and which arrived only in 0.9.0 (`git merge-base --is-ancestor`):
- **The Gemini rounds** R5 (d2c1b41f5), R6a (53620f8dd), R6b (d22dc4048), R7 (2ba71ce99), R8 (efc1ce7a6, 6cf95ddcb) and R11 (aec8a7737) are all in 0.8.0. So are base_mc_aq (e26b2447d) and key_aq (ec23bf15f).
- **Every fix is in 0.9.0 only:**
  - 0a0db3584 (revert R5–R11);
  - fce461604 (revert the HEVC half of round 26);
  - 4186f22fa (revert the H.264/HEVC key trellis and HEVC slow intra_rd);
  - f3fb8b55a (H.264 base_mc_aq off);
  - the re-lands 756be2d21, e17cf092c, 8eab1b1c7 and 9b6370d53.

**What the fixes returned** (rented A/B, from their own runs):
- 0a0db3584 against the 11-26 build (`work/gaudit/cpu-main-vs-1126/summary.json`, 3 clips, 600/900 f, 600 kbps): HEVC medium −6.1 / −5.9 % (c8i, shares 150 / 300), −6.9 / −6.5 % (c8g). H.264 medium and fast were still +0.2 to +3.6 % slower.
- f3fb8b55a, H.264 base_mc_aq off: −1.85 to −4.6 % on both chips (`work/gaudit/cpu-mcaq-off`).
- The same switch on HEVC, VVC, AV1, VP9 and AV2 (`work/gaudit/cpu-mcaq-all`): −0.2 to −4.6 % on most jobs. The quick screens give L1 J for off of +0.62 % on AV1 medium and +0.64 % on HEVC medium (worse), and −0.08 to +0.29 % elsewhere (`work/gaudit/quick-mcaq-*.json`). The run was stopped at 10:04 (signal 15) with no summary, and nothing was done with it.
- The history agrees: H.264 and HEVC gained 1–7 % speed on 27→28 (§2).

**How the speed was spent again:**
- The same day, AV1 faster, AV1 veryfast, AV2 faster and VP9 veryfast took the changes in §4. None was charged in its verdict.
- Their combined cost on the history's content is the 0.8.0 → 0.9.0 slowdown in §3.
- No step compared the head with the last release on fixed content, so the loss showed only in the release's history point, a day later.

**VVC.**
- 0a0db3584 reverted R11 (aec8a7737, VVC rate.aq_strength 0.25, "L3 −0.40 % BETTER"), because R5–R11 had been "screened only locally".
- The history shows VVC fast and medium at 27→28 quality +0.41 / +0.45 (worse) and 5 % faster. That is consistent with the revert, but the revert alone is not the whole cause: the head with rate.aq_strength 0.25 set still codes different VVC streams from 0.8.0 (20-frame check on `ho_vcd2_38ab`).
- **Unknown:** the other change in VVC's streams. The candidates are the Gemini VVC rounds 21, 22, 24 and 25, which were landed as "bit-identical"; the bisect builds were requested.
- **Unknown:** whether the revert was meant as a speed-for-quality trade. Its message gives process reasons only.

## 7. Leave-one-out on the head (rented, c8i + c8g)

`aws_cpu_ab.py --plan plan-loo.json`: b1641c918 against itself with one lever set back, on the
same three history-subset clips, 150 f, 380 kbps, 3 rounds; about $0.3.

Change in cycles when the lever is set back on the head (negative: the lever costs that much
CPU), c8i / c8g, 3 rounds (`~/nanocodec-data/scratch/front-regress/loo-380.log`, with 95 % intervals):

| lever | AV1 veryfast | AV1 faster | AV2 faster | VP9 veryfast |
|---|---|---|---|---|
| rate gates (c59f979bc; AV2: b8fff441f) | - | −8.5 / −7.7 | −9.0 / −8.5 | −9.7 / −8.7 |
| first-key refine (e16600efe) | −7.3 / −7.3 | −5.9 / −5.0 | −3.7 / −2.5 | +0.2 / −0.6 |
| rate.base_mc_aq_qp (e26b2447d) | −2.1 / −1.8 | −2.2 / −2.2 | −2.4 / −2.2 | +0.6 / −0.5 |
| key-frame bundle (519034459 / bb38ddb86) | −2.0 / −2.3 | −1.6 / −1.9 | - | - |
| split_override (c1c8f9d27) | −1.2 / −0.7 | −1.2 / −0.6 | - | - |
| multi-set key CDEF (c477cd5ac) | −0.7 / −0.3 | −0.1 / +0.4 | - | - |
| key AQ (ec23bf15f) | +0.1 / 0.0 | −0.1 / −0.8 | 0.0 / −0.2 | +0.1 / −0.5 |

- The rate gates and first-key refinement cost 10 to 22 % on the videocall clip alone (round 1).
- First-key refinement and base_mc_aq landed on 11-26, so they are in 0.8.0. They belong to the 11-25 → 11-27 loss (§2), not to the 0.8.0 → 0.9.0 slowdown.
- The 0.9.0-only levers measured here (the gates, the key bundle, multi-set CDEF) come to about +10 % on AV1 faster and VP9 veryfast and +9 % on AV2 faster at 380 kbit/s. That is close to the +10 to 15 % of §3 at 500 kbit/s. This is not an exact decomposition: the levers were measured singly, on 3 clips.
- The actions are in docs/analysis/remediation-2026-11-28.md.

**The unpriced period was biased against speed.** With a missing dCPU scored as 0 %, a speed-up
at equal or slightly lower quality scored as neutral or WORSE, and was rejected or killed. So
the re-pricing covers the rejected and killed rows of 11-24 to 11-28 too. Those that improve the
front once priced go on the remediation list's "wrongly rejected" section.

## 8. Root causes, and the process changes that block each

| # | root cause (measured) | effect | process change | status |
|---|---|---|---|---|
| 1 | A missing CPU charge scored as 0 % and the verdict read as priced (interval.clip_j; quick.resolve_cpu) | 0 priced acceptance rows 11-26..28; every adoption on quality alone | Unpriced is its own verdict (QUALITY-ONLY), never CONTINUE/BETTER; UNPRICED in the printed J; ledger records "missing" | landed a6fc0227a |
| 2 | Landing did not check pricing | changes landed with no charge, or while the A/B ran | land.sh `land_priced.py`: a preset/default change needs `Priced:` or `Exact:` | landed a6fc0227a |
| 3 | Nobody watched the priced share | 3 days at 0 % unseen | watchdog UNPRICED alert; `watchdog status` prints the day's priced share | landed a6fc0227a |
| 4 | The CPU sample is the lowest rung, the longest clip per class, without videocall | rate-gated work (+15 % at 500 kbps against +7 % at 150, +28 % on videocall) read as +0.5–2 % | dCPU sample: every ladder rung, videocall included, as the history weights them | to do |
| 5 | Adoption at a losing or marginal net score ("+0.3 rule", "no ladder holes") | AV1 faster bundle (+0.19), multi-set CDEF | the single gate: improves the measured front (§9); neutral or marginal is out | to do |
| 6 | A/Bs stopped without a summary, results not acted on | base_mc_aq on five codecs, about 1–4 % CPU kept | every A/B ends in a summary and an action, or is recorded as abandoned | to do |
| 7 | No head-versus-release check on fixed content | the drift showed a day later, in the release's history point | daily (or per-batch) front check, head against the last release, history protocol, rented cores | to do |
| 8 | The repo ledger copy stopped syncing after 11-21 | the record looked empty | the spool is the ledger (documented) | to do |
| 9 | A screen's own encodes were never timed; CPU needed a separate, opt-in run | most runs had no CPU figure at all | every screen encode records its rusage (user+sys) on the encode box, and dCPU is charged from the screen's own paired base/arm encodes by default; aws_cpu_ab stays the controlled confirmation for close calls at the front | to do |

## 9. Open items

- The rented leave-one-out (§7) and a full-J quality leave-one-out on the head.
- The re-pricing of every stream-changing adoption since 11-24, with remediation of the losers (docs/analysis/remediation-2026-11-28.md).
- VVC's second stream change (§6).
