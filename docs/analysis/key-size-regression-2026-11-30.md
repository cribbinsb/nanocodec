# Key-frame size regression, 0.9.0 → 11-29 (2026-11-30)

**Question (owner).** Between 0.9.0 (11-28) and the 11-29 history build fedbc7c67 our key frames
grew in every codec (`key-frame-size-vs-references-2026-11-29.md`, "After 2026-11-29 changes").
Why? Was the 11-26 first-key work lost? Do the periodic caps work? What does a smaller first
key cost?

**Cost.** Stored history streams (no encodes) plus 2184 free diagnostic encodes on the build box
(two runs, 176 s and 110 s). No AWS pool spend, no code change.

## Answer

- **The first key was smallest on 11-27 and 11-28 (0.9.0).** No day before or since was smaller.
  On every rung where it grew again on 11-29, it went back to exactly its 11-25 size, before R2.
- **The R2 work is not lost in code, only in the presets.** Restoring the whole R2 bundle on
  main with `--param` (no rebuild) gives 0.9.0's first key back exactly: buffer share 0.40,
  11.6 mean inter frames, the same as the 0.9.0 binary on the same clips.
- **What shrank the key was R2's 12-frame cap, not the refinement.** The refinement alone (what
  the replay kept) leaves the key at its 11-25 size.
- **Restoring the cap costs PSNR on our free runs.** Against main, over a 150-frame window
  (PSNR-YUV BD-rate, 7 clips, median per clip):
  - H.264 fast +0.2 %, AV1 medium +0.1 %, AV2 fast +0.2 %, VP9 medium +0.7 %;
  - HEVC medium +1.2 %, VVC medium +1.6 %.
  - Almost all of the mean cost is one static video call, where the key is inherited for the
    whole GOP (H.264 +8.6 %, HEVC +13.3 %).
  - This agrees with the replay's timed screens (dropping the cap scored -0.6 to -0.9 at H.264
    faster, fast and slow, and HEVC medium). So the 11-26 reduction was not quality-free on
    every rung. It looked free only as part of the R2 bundle, whose refinement gain hid the
    cap's cost.
- **Getting to about 2x the references (buffer share 0.25-0.3) costs about +1.5..+3 % PSNR
  BD-rate (median).** That is over the +0.3 allowance on every codec. The curve is in the
  first-key section below.
- **No cheaper form of the cap was found.** A cap in buffer share (`rate.key_cap_buffer_first`)
  costs the same as a cap in frames (`key_cap_frames_first`) at the same size. Keep-loan and
  cold-learn damping change the cost by only a few tenths, either way.
- **The periodic caps bind as designed. There is no bug.**
  - In 0.9.0 every rung had periodic cap 0.4 (e0b983f17), and periodic keys sat at it: median
    share 0.36-0.40, p90 0.44.
  - The 11-28 baseline reset (d59c940fb) took the cap out. The replay put it back looser, 0.6 to
    1.0 (0.4 scored over the +0.3 allowance).
  - On 11-29 the keys sit under those new caps: the H.264 p90 is 0.82-0.85 against cap 0.85, and
    the maximum is 0.94-0.96 where the stillness lift takes the cap to 1.0.
  - So "the caps landed" meant caps looser than 0.9.0's 0.4, which is why periodic keys grew.

Nothing needs a code fix, so nothing is landed beyond this doc. Every way to make the keys
smaller changes shipped streams and needs a screen (last section).

## 1. First key by history day (stored streams)

The first key over the reference median at the same clip and rate, then its buffer share
(first-key bits over one second at the target). 95 points matched across days; c8i streams;
reference groups as in the 11-29 study.

| rung | 11-21 | 11-25 | 11-27 | 11-28 (0.9.0) | 11-29 |
|---|---|---|---|---|---|
| h264 fast | 4.34 / 0.61 | 4.47 / 0.62 | 3.04 / 0.41 | 2.98 / 0.41 | 4.25 / 0.60 |
| h264 medium | 4.16 / 0.58 | 4.34 / 0.61 | 2.88 / 0.39 | 2.98 / 0.41 | 2.98 / 0.41 |
| hevc medium | 4.36 / 0.54 | 4.50 / 0.55 | 3.44 / 0.42 | 3.22 / 0.39 | 4.22 / 0.52 |
| hevc slow | 4.36 / 0.54 | 4.23 / 0.52 | 3.27 / 0.40 | 3.05 / 0.37 | 2.75 / 0.33 |
| av1 medium | 5.71 / 0.68 | 5.35 / 0.63 | 3.67 / 0.42 | 3.57 / 0.41 | 5.07 / 0.62 |
| av1 slow | 5.71 / 0.68 | 5.25 / 0.60 | 3.54 / 0.41 | 3.47 / 0.40 | 3.47 / 0.40 |
| vp9 medium | 1.31 / 0.66 | 1.31 / 0.66 | 0.92 / 0.47 | 0.91 / 0.47 | 1.31 / 0.66 |
| vvc medium | 4.28 / 0.54 | 4.37 / 0.55 | 3.07 / 0.37 | 3.08 / 0.37 | 4.37 / 0.55 |
| av2 fast | 5.87 / 0.69 | 5.87 / 0.69 | 3.55 / 0.41 | 3.55 / 0.41 | 5.87 / 0.69 |
| av2 medium | 5.90 / 0.69 | 5.31 / 0.60 | 3.04 / 0.36 | 3.04 / 0.36 | 3.04 / 0.36 |

The pattern holds on all 36 rungs (11-09..11-20 match 11-21). The stored history has no 11-26
day; the 11-26 BP-4 record matches 11-27.

## 2. The configuration that gave the small first key, and how it was lost

**0.9.0's first key.** Every codec and rung ran the full R2 set from e16600efe and 4c5f3b587
(no preset pinned any of it):
- the cap parts: `rate.key_cap_frames_first 12`, `first_key_keep_loan 1`,
  `first_key_cold_learn_damp 0.7`;
- the refinement: `first_key_refine_qp 9`, `first_key_refine_frame 2`,
  `first_key_refine_mv_shoulder 1`, `first_key_refine_cam_shoulder 1`,
  `first_key_refine_cam_scale 2`, `r1_inter_min_3 1`, `r1_rd_split 1`, `r1_lambda_scale 0.7`.

**Main (fedbc7c67) differs from 0.9.0 as follows** (effective values: `nanocodec params --codec C`
plus the preset files):

| codec | rungs with the cap parts off | rungs with the refinement off too |
|---|---|---|
| H.264 | veryfast, faster, fast, slow | veryfast |
| HEVC | fast, medium | none |
| AV1 | veryfast, faster, fast, medium | veryfast, faster (`first_key_refine_qp 0`) |
| VP9 | every rung (DEFAULT_PARAMS) | every rung |
| VVC | every rung | veryfast..medium (on only at slow..veryslow) |
| AV2 | faster, fast | fast |

**How it was lost.**
1. d59c940fb (11-28 21:35), the owner's replay baseline, set every preset and default back to
   11-23. That included the R2 set, taken back to its state before e16600efe.
2. The 11-29 replay re-judged R2 in two parts, one rung at a time, on the timed 12-clip dev
   screen. On many rungs dropping the cap parts scored better, for example:
   - H.264 fast -0.82 / -0.93 (3bb19893f), faster -0.62, slow -0.69 (a1c712323);
   - HEVC medium -0.67 / -0.68 (37bfaef4d);
   - VVC: the cap alone +1.56 at medium (ce7e6cb00);
   - AV1 medium: the full set +0.13 against refine-only (97378eaa8).

   So the refinement landed without the cap. The bundle was never re-judged as a whole against
   key size; the +0.3 key-size allowance came after those decisions.
3. No later code change is involved: on main the bundle restores 0.9.0's size exactly (next
   section).

## 3. Free runs: restoring R2, and the size–quality curve

**Conditions.** The benchmark's CBR argv: strict buffer, peak = target, 1 s buffer,
`first_key_lookahead_off`, holds on, `encoder_info` 0. Key interval 150, the first 150 frames.
- 7 history clips, one per class: bodycam (epic kitchens), static (Lexington escalator),
  video call (vcd2 80e6…), drone (Deutsche Welle), crowd (music earth), low light (fourth of
  July), texture (Nohsngithiang falls).
- The history's 4 rates per clip.
- The fedbc7c67 binary with `--param` overrides; the 0.9.0 binary (042fd9eb1) for "0.9.0".
- Quality: the encoder's own SSE log, as PSNR-YUV 6:1:1, averaged over frames.
- BD: `nceval.bdrate` per clip over 4 rates, against main's shipped arm.
- **PSNR only: no VMAF or MS-SSIM, so this is not J.** Single runs, c8i-like x86 build box, no
  CPU figure.

**Columns.** Share is first-key bits over one second at the target (median). Key/P is the first
key over the mean of the other frames (median). Key dB is the first key's PSNR-YUV against
main, and 1 s dB the mean over the first second (means). BD is median [mean] over the 7 clips.

| rung | arm | share | key/P | key dB | 1 s dB | BD-PSNR % |
|---|---|---|---|---|---|---|
| h264 fast | main | 0.58 | 16.7 | | | |
| | 0.9.0 binary | 0.40 | 11.7 | -1.68 | -0.43 | +0.05 [+0.49] |
| | R2 full, cap 12 | 0.40 | 11.7 | -1.68 | -0.37 | +0.23 [+0.51] |
| | cap 9 | 0.31 | 8.6 | -2.83 | -0.66 | +0.78 [+2.56] |
| | cap 7 | 0.24 | 6.7 | -3.77 | -0.92 | +1.83 [+3.99] |
| | cap 5 | 0.17 | 4.7 | -4.99 | -1.47 | +3.31 [+6.12] |
| | buffer cap 0.5 | 0.43 | 13.1 | -1.00 | -0.21 | -0.37 [-0.89] |
| hevc medium | main | 0.48 | 14.0 | | | |
| | 0.9.0 binary | 0.37 | 11.1 | -1.43 | -0.45 | +0.96 [+2.83] |
| | cap 12 | 0.33 | 9.5 | -1.72 | -0.33 | +1.15 [+2.53] |
| | cap 9 | 0.25 | 7.1 | -2.90 | -0.54 | +1.79 [+3.74] |
| | cap 7 | 0.20 | 5.3 | -3.90 | -0.96 | +3.11 [+4.67] |
| | cap 5 | 0.14 | 3.7 | -5.18 | -1.32 | +4.65 [+6.95] |
| | buffer cap 0.5 | 0.36 | 10.3 | -1.05 | -0.19 | +0.37 [+0.97] |
| av1 medium | main | 0.57 | 17.1 | | | |
| | 0.9.0 binary | 0.40 | 11.5 | -1.84 | -0.25 | +1.29 [+1.03] |
| | cap 12 | 0.40 | 11.6 | -1.80 | -0.16 | +0.14 [+0.71] |
| | cap 9 | 0.30 | 8.6 | -3.07 | -0.35 | +1.12 [+2.18] |
| | cap 7 | 0.24 | 6.5 | -4.11 | -0.62 | +1.80 [+3.05] |
| | cap 5 | 0.17 | 4.6 | -5.37 | -0.94 | +2.59 [+4.37] |
| | buffer cap 0.5 | 0.45 | 13.0 | -1.11 | -0.10 | +0.48 [+0.82] |
| vp9 medium | main | 0.64 | 19.1 | | | |
| | 0.9.0 binary | 0.46 | 13.1 | -1.83 | -0.07 | +0.68 [-0.57] |
| | cap 12 | 0.46 | 13.2 | -1.76 | +0.02 | +0.72 [-0.48] |
| | cap 9 | 0.34 | 9.7 | -3.07 | -0.18 | +1.69 [+1.43] |
| | cap 7 | 0.26 | 7.5 | -4.15 | -0.47 | +2.88 [+2.48] |
| | cap 5 | 0.18 | 5.2 | -5.48 | -0.91 | +4.09 [+5.16] |
| | buffer cap 0.5 | 0.50 | 14.7 | -1.06 | +0.04 | +0.20 [-0.20] |
| vvc medium | main | 0.49 | 15.3 | | | |
| | 0.9.0 binary | 0.34 | 10.0 | -1.74 | -0.19 | +0.88 [+0.91] |
| | cap 12 | 0.34 | 9.9 | -1.74 | -0.06 | +1.60 [+1.10] |
| | cap 9 | 0.27 | 7.5 | -2.93 | -0.29 | +1.55 [+1.98] |
| | cap 7 | 0.21 | 5.7 | -3.93 | -0.65 | +3.68 [+3.89] |
| | cap 5 | 0.14 | 3.9 | -5.25 | -1.15 | +5.11 [+5.92] |
| | buffer cap 0.5 | 0.37 | 11.1 | -1.07 | +0.06 | +1.40 [+0.38] |
| av2 fast | main | 0.64 | 18.9 | | | |
| | 0.9.0 binary | 0.39 | 11.5 | -2.42 | -0.28 | +0.26 [+0.26] |
| | cap 12 | 0.39 | 11.6 | -2.42 | -0.11 | +0.21 [+0.27] |
| | cap 9 | 0.29 | 8.3 | -3.65 | -0.29 | +2.04 [+2.17] |
| | cap 7 | 0.22 | 6.2 | -4.72 | -0.42 | +1.17 [+2.17] |
| | cap 5 | 0.15 | 4.2 | -6.06 | -1.05 | +2.88 [+3.46] |
| | buffer cap 0.5 | 0.44 | 12.7 | -1.74 | +0.02 | -0.13 [-0.89] |

**How the arms were set.**
- "cap N" is the whole R2 bundle with `rate.key_cap_frames_first N`.
- "buffer cap B" is the bundle with `key_cap_frames_first 0` and `rate.key_cap_buffer_first B`.

**Readings.**
- **R2 restored equals 0.9.0** in size on every rung, and within noise in quality.
- **The 2x target.** The references' first key is 2.4-3.4 mean frames, so 2x is about 6-7 frames,
  a buffer share of about 0.22-0.26. That is the cap 7 row: +1.2..+3.7 % (median) on PSNR alone.
  J is likely costlier: the 11-25 L1 screens measured cap 6 at +5..+8 % and cap 10 at +3 % J.
- **The 0.3-0.4 buffer share the owner named** is cap 9 to cap 12: about +0.1..+1.8 % (median).
- **The loss is concentrated, not general.** At cap 12 the static video call loses +8.6 % (H.264)
  and +13.3 % (HEVC), and the waterfall +2.6..+2.8 % (AV1, VVC). The bodycam, static street and
  crowd clips are about 0. This is the inherited-key case of the 11-25 study.
- **Cap form** (second run, same clips):
  - At equal size, a buffer-share cap and a frame cap cost the same: cap 0.4 against frame cap 12
    is H.264 +0.17 / +0.23 %, AV1 -0.13 / +0.14 %, HEVC +1.31 / +1.15 %.
  - Without its cap, cold-learn damping is inert, and with the cap it moves the cost by under
    0.2.
  - Dropping keep-loan moves it by -0.6..+0.4, inconsistently.
  - The buffer-0.5 rows look cheaper only because that key is about 10 % larger.
  - **No smarter form was found.**
- **The refinement is what makes a cap affordable in VP9, VVC and AV2.** There main has no
  refinement at these rungs, and a cap of 0.4 without it costs +1.5 / +3.0 / +3.0 % (mean),
  against -0.4 / +1.4 / +0.2 % with it.

## 4. Periodic keys

Per-key buffer share at keys 150, 300 and 450: 48 streams of 600 frames, 144 keys per rung,
history c8i.

| rung | 0.9.0 cap | 0.9.0 share med / p90 / max | 11-29 cap | 11-29 share med / p90 / max |
|---|---|---|---|---|
| h264 medium | 0.4 | 0.38 / 0.44 / 0.67 | 0.85, still 1 | 0.63 / 0.84 / 0.96 |
| h264 fast | 0.4 | 0.38 / 0.44 / 0.67 | 0.85, still 1 | 0.54 / 0.82 / 0.94 |
| hevc medium | 0.4 | 0.36 / 0.42 / 0.64 | 0.7, still 1 | 0.43 / 0.68 / 0.87 |
| av1 medium | 0.4 | 0.39 / 0.45 / 0.70 | 0.7, still 1 | 0.46 / 0.72 / 0.83 |
| vp9 medium | 0.4 | 0.36 / 0.44 / 0.68 | 0.85, still 1 | 0.50 / 0.85 / 0.92 |
| av2 medium | 0.4 | 0.38 / 0.48 / 0.69 | 0.4 (unchanged) | 0.38 / 0.47 / 0.69 |
| av2 slow | 0.4 | 0.38 / 0.47 / 0.69 | 1.0, still 0 | 0.50 / 0.92 / 1.00 |

**Where the caps come from.**
- In 0.9.0, `rate.key_cap_buffer` was 0.4 in every codec's DEFAULT_PARAMS (e0b983f17, 11-27).
- d59c940fb reset it to 1.0, with no stillness cap.
- The replay re-landed it looser:
  - H.264 0.85 (b05800b92);
  - HEVC, AV1 and VVC 0.7;
  - VP9 0.85, and 0.9 at veryfast;
  - AV2 0.6 at fast and faster, 1.0 (no cap) at slow.

**The caps bind at their values.**
- The cap is a share of the buffer (`key_cap_buffer`, rate_control.rs `key_bits_cap_with`). The
  11-29 p90s sit at the caps, and the maxima reach about 1.0 only through the stillness lift
  (`key_cap_buffer_still` 1).
- The one rung whose cap did not change, AV2 medium, has the same periodic keys as 0.9.0.

**Why periodic keys grew.** The H.264 periodic key went from 1.0 to 1.5x the references because
its cap went from 0.4 to 0.85. The replay screens priced 0.4 at +0.33..+1.09 on those rungs
(remediation doc), against the +0.3 allowance.

## 5. What needs a screen (none landed; every option changes shipped streams)

Every option below needs the 64-clip adoption screen with `--key-size` (CLAUDE.md gate, both
chips, CPU priced).

1. **First key, restore 0.9.0: the R2 bundle with the 12-frame cap at every rung where it is now
   off** (the table in section 2).
   - Expected size: 0.9.0's (share about 0.40; first key about 2.9-3.6x the references, from
     4.0-6.2x).
   - Free-run PSNR cost, median: +0.1..+0.7 % at H.264 fast, AV1 medium, AV2 fast and VP9
     medium; +1.2..+1.6 % at HEVC medium and VVC medium.
   - In VP9 and VVC the bundle also turns the refinement on, at its CPU cost (VVC fast +3.3 %
     CPU, ce7e6cb00).
   - The replay's 12-clip screens put the cap parts at about +0.6..+0.9 at the H.264 and HEVC
     rungs, so this is likely over the +0.3 allowance there. The owner decides.
2. **First key toward 2x the references: frame cap 7-9 with the bundle,** for a share of
   0.25-0.31. Expected +1..+3.7 % PSNR (median) and more in J.
3. **Periodic keys, back to 0.9.0: `rate.key_cap_buffer` 0.4 with still 1.**
   - Expected periodic keys at 0.9.0's size (H.264 1.0-1.1x the references, from 1.5-1.6x).
   - Measured +0.33..+1.09 on the replay screens; owner decision against the allowance.
4. **Not worth screening:** a buffer-share form of the first-key cap, and keep-loan or
   cold-learn variants (section 3: no gain at equal size).

The cost is concentrated in static and talking-head clips, where the first key is inherited for
the whole GOP. The 11-29 study closed a frame-0 content gate (no causal signal without the
lookahead). Under the benchmark's no-lookahead rule, any first-key cap pays this cost.

**Scripts and data** (not kept):
- `~/nanocodec-data/scratch/keysize-1130/` (`days.py`, `periodic.py`);
- the worktree `keysize-1130/ks/` (`run.py` encodes on the box, `mkjobs.py`, `analyze.py`,
  `perclip.py`, `res1.jsonl`, `res2.jsonl`).

## 6. Why HEVC and VVC seemed to pay more for the cap (owner challenge, 2026-11-30)

**Question.** Sections 3 and 5 had HEVC/VVC (+1.2 / +1.6 %) and VP9 (+0.7 %) paying more than
H.264, AV1 and AV2 (+0.1..+0.2 %) for the 12-frame cap. Is that noise, or a defect in how
those codecs handle a capped key?

**Runs** (free, build box, 3776 encodes, 405 s).
- All 30 history clips, every class, 4 rates each. The conditions are those of section 3.
- One build, main 0447354e3 plus one off-by-default parameter (below).
- HEVC and VVC run at fast as well as medium, so the rung is not a confound.
- Columns:
  - "spend" is the first key's bytes over the budget rate control planned for it;
  - "share" is its share of the 1 s buffer;
  - the BD-rates are PSNR-YUV, per clip, against the rung's shipped arm.

### The defect: H.264, HEVC and VVC share one first-key prior

A first key has no rate model yet. Its quantizer comes from `bootstrap_step`, using the codec's
`RateModel::bootstrap_bits_per_pixel`: the bits per pixel the codec is assumed to spend at the
seed quantizer. H.264, HEVC and VVC all use the shared QP value, 0.08 (`RateModel::QP`). AV2 has
its own.

HEVC and VVC code a key in fewer bits than H.264 at the same QP, so the shared prior over-predicts
their keys. Their first key is planned too coarse and leaves its budget unspent:

| rung | first-key spend, shipped | spend at cap 12 | share at cap 12 |
|---|---|---|---|
| H.264 fast | 0.91 | 0.90 | 0.39 |
| AV1 medium | 0.93 | 0.93 | 0.40 |
| AV2 fast | 0.90 | 0.94 | 0.39 |
| VP9 medium | 1.03 | 1.04 | 0.45 |
| **HEVC fast / medium** | **0.81 / 0.79** | **0.81 / 0.75** | **0.34 / 0.33** |
| **VVC fast / medium** | **0.86 / 0.84** | **0.83 / 0.81** | **0.36 / 0.35** |

So under the same 12-frame cap, HEVC's and VVC's first key was 15-20 % smaller than the cap
allows. That is a harder cap than the other codecs get, and its cost came out larger.

**An example frame** (static video call vcd2 80e6…, 403 kbit/s). H.264 and HEVC both chose QP 31
for the capped key. H.264's key spent 76 % of its budget and HEVC's 52 %. Frames 0-11 (bytes
in mean frames, PSNR-YUV):
- H.264: key 9.0 at 40.9 dB, refinement frame 13.6 at 43.9 dB;
- HEVC: key 6.2 at 41.2 dB, refinement frame 14.6 at 44.7 dB;
- VVC: key 7.0 at 41.5 dB, refinement 13.5 at 44.8 dB.

### What the refinement does in each codec

The refinement frame (`refine_frame 2`, `refine_qp 9`) recovers detail in HEVC and VVC as it
does in H.264:
- **Gain:** +3.0..+3.5 dB on frame 2, in all three codecs.
- **QP:** the refinement frame sits 8 QP below the key in all three (31 → 23), on one QP scale.
- **Cost:** 13.5-14.6 mean frames.
- **Coding tools:** the R1 overrides (`r1_inter_min_3`, `r1_rd_split`, `r1_lambda_scale`) are set
  in the engine (`encoder.rs`, planner and decision parameters), so every codec receives them.
  Only AV1 also implements `set_r1_refine`, which turns off its skip bias. No other codec has
  that skip bias.

So suspects (a), (c) and (d) show no defect.

### Testing the prior

The new parameter `rate.first_key_bits_per_pixel` (default 0 = the codec's calibration) changes
the first key's prior only. Every result is the per-clip BD-rate against the rung's shipped arm,
30 clips.

| rung | arm | spend | share | median | mean | p25 / p75 | clips over +3 % |
|---|---|---|---|---|---|---|---|
| H.264 fast | cap 12 | 0.90 | 0.39 | +0.25 | +1.30 | -1.10 / +3.43 | 9 |
| AV1 medium | cap 12 | 0.93 | 0.40 | -0.08 | +0.23 | -1.09 / +1.13 | 3 |
| AV2 fast | cap 12 | 0.94 | 0.39 | +0.74 | +0.53 | -0.46 / +2.18 | 3 |
| VP9 medium | cap 12 | 1.04 | 0.45 | +0.64 | +0.42 | -0.80 / +2.50 | 6 |
| HEVC fast | cap 12 | 0.81 | 0.34 | +2.00 | +2.48 | -0.18 / +4.16 | 12 |
| HEVC fast | cap 12, prior 0.065 | 0.98 | 0.41 | **+0.96** | +1.18 | +0.18 / +2.10 | 5 |
| HEVC medium | cap 12 | 0.75 | 0.33 | +0.88 | +1.42 | -0.31 / +2.07 | 6 |
| HEVC medium | cap 12, prior 0.065 | 0.96 | 0.40 | **+0.41** | +0.71 | -0.37 / +1.10 | 2 |
| VVC fast | cap 12 | 0.83 | 0.36 | +0.60 | +0.54 | -0.63 / +2.31 | 0 |
| VVC fast | cap 12, prior 0.065 | 1.05 | 0.45 | **-0.73** | -0.36 | -1.58 / +1.03 | 1 |
| VVC medium | cap 12 | 0.81 | 0.35 | +0.93 | +0.93 | +0.01 / +1.91 | 2 |
| VVC medium | cap 12, prior 0.065 | 1.02 | 0.44 | **+0.23** | +0.26 | -0.82 / +1.26 | 3 |
| HEVC fast / medium | no cap, prior 0.06 | 1.03 / 1.02 | 0.62 / 0.63 | -0.69 / -0.45 | -0.64 / -0.73 | | 0 / 0 |
| VVC fast / medium | no cap, prior 0.06 | 1.09 / 1.05 | 0.69 / 0.66 | -0.69 / -0.47 | -0.62 / -0.76 | | 0 / 1 |
| HEVC fast / medium | cap 12, scaling lists off | 0.83 / 0.77 | 0.36 / 0.34 | +0.49 / +0.36 | +0.31 / +0.22 | | 6 / 5 |
| HEVC fast / medium | no cap, scaling lists off | | | -0.06 / -0.29 | -1.39 / -0.96 | | 0 / 0 |

At a prior of 0.055 the HEVC and VVC first keys overshoot their plan: spend 1.12-1.22, a share
of 0.48-0.53, close to uncapped. That arm does not compare at equal size, and it is left out of
the table.

**Readings.**
- **The prior is a defect, and it explains much of the HEVC/VVC excess.** With the first-key
  prior at 0.065, HEVC's and VVC's first keys spend their plan as H.264's do (0.96-1.05) and
  reach the same share, 0.40-0.45. The cap then costs HEVC +0.4..+1.0 % and VVC -0.7..+0.2 %
  (median), against +2.0 / +0.9 % and +0.6 / +0.9 % before.
- **The prior also costs the shipped encoder.** Uncapped, a better prior alone gains
  -0.45..-0.69 % (median) in HEVC and VVC: today's keys there are coded coarser than their
  budget affords. That fix makes the uncapped key larger (share 0.62-0.69). Its natural pair is
  the cap.
- **The rest is noise and clip mix.**
  - On 30 clips, H.264's cap cost has a mean of +1.30 %, with 9 clips over +3 % (the static and
    video-call class). The 7-clip +0.2 % of section 3 was the draw.
  - Per-clip interquartile ranges are 2-4 points. With the prior fixed, the six codecs' medians
    (-0.7..+1.0) do not differ beyond that noise.
  - VP9 is not a VP9 defect: its key spends its plan (1.03), and its cost is in line with the
    others.
- **Scaling lists (b) are not the cause.**
  - HEVC's cap cost with the lists off (measured against the uncapped arm, lists off) is
    +0.90 / +0.63 % median.
  - The lists' own effect is one texture clip (-20 % off, all else about 0). That is a
    separate lead, not part of the cap's cost.

### Proposal: one R2 setup on every codec and rung

The owner's goal is one setup: the same cap, refinement and values everywhere.
1. **Calibrate the first-key prior per codec,** so that every codec's first key spends its plan.
   - HEVC and VVC get their own value (about 0.065 by these runs; AV2 already has its own). A
     `first_key_bits_per_pixel` in `RateModel`, or the codec's `bootstrap_bits_per_pixel` if
     the first inter frame should move with it.
   - This is a codec calibration (its bits per QP), not a tuning difference.
   - It changes every HEVC and VVC stream's first key. Uncapped it measured -0.45..-0.69 %, but
     it enlarges the key, so it should land together with step 2.
2. **The whole R2 bundle on every codec and rung.**
   - The values: `key_cap_frames_first 12`, `first_key_keep_loan 1`,
     `first_key_cold_learn_damp 0.7`, `first_key_refine_qp 9`, `refine_frame 2`, shoulders 1,
     `cam_scale 2`, and r1 1 / 1 / 0.7.
   - With step 1, the free runs put it at a buffer share of 0.39-0.45 everywhere.
   - Its cost against main is about -0.7..+1.0 % PSNR (median, 30 clips).
3. **Screen 1 and 2 together** on the 64-clip adoption screen with `--key-size`, on both chips.
   - That screen gives real J and CPU. In VP9 and VVC the refinement adds CPU at the rungs where
     it is off today.
   - The screen can set `rate.first_key_bits_per_pixel=0.065` on HEVC and VVC without a build.

**Landed.** Only the parameter `rate.first_key_bits_per_pixel` (default 0, so streams are
unchanged), with a unit test.

## 7. The uniform first-key setup and its screens (2026-11-30, later)

The owner's direction: ONE setup on every codec and rung, the estimate defects fixed so that
it works the same everywhere, and the work split into allocation (A: how big the start is) and
efficiency (B: the I frame against its refinement). The mechanism reference, provenance and
proposal are in `docs/handoff/key-frame-size.md`. The free evidence is summarised here.

**The estimate, for every codec** (30 history clips x 4 rates, medium, cap 12):
- Spend of the plan: H.264 0.90, HEVC 0.75, VVC 0.81, AV1 0.93, VP9 1.04, AV2 0.79.
- A per-codec scalar prior, the calibration x the spend, brings every codec to 0.86-1.01.
  The values: H.264 0.072, HEVC 0.062, VVC 0.066, AV1 0.028, VP9 0.031, AV2 0.015.
- The content model (`rate.first_key_model` 1), recalibrated by the same spend:
  - it predicts twice as tightly (interquartile spread 0.22-0.35 octaves against 0.41-0.59)
    and spends 1.00-1.02;
  - but it is no better in quality (median BD against main: H.264 -0.11 against the prior's
    -0.47, HEVC +0.33 / +0.26, VVC +0.47 / +0.33, AV1 +0.19 / -0.17, AV2 -0.25 / -0.20, VP9
    +0.90 / +0.80);
  - the scalar prior is the one mechanism.

**B, efficiency** (local 3-frame RD, 8 clips x 2 rates, cap swept 6-18, start bits at equal
frame-2 PSNR):
- In H.264, frame 2 refinement saves 5 % (static) and 3 % (moving) of the start bits against a
  larger I.
- Refining frame 1 instead costs +10..+18 %; the split schedule +0..+6 %.
- `refine_qp` 12 saves 1.4 % on static clips and costs 1.5 % on moving ones. Scaled by measured
  persistence it is no consistent win (−3..+1.6 %).
- The refinement frame's tools are about 0.
- In HEVC the refinement only matches a larger I. It is not the scaling lists; the likely cause
  is HEVC's stronger intra.

**Periodic keys:**
- Refinement after every key gains +2.7..+4.5 dB at frame K+2 on still clips in the 3-frame test.
- On 600-frame windows that does not carry over:
  - still clips: +0.0;
  - moving clips: H.264 +0.90, HEVC 0.00, AV1 +0.36 %.
- So it was not kept.
- The periodic cap at 0.4: H.264 +0.74 % (median; mean +2.21), HEVC +0.16 %, AV1 +0.36 % on the
  windows.

**CPU** (this PC's reserved timing core, 150-frame encodes, the bundle against main's medium):
- −5..+6 % by codec; VP9 +6 %, where the refinement is newly on.

**Cleanup landed (stream-identical, preset_identity 387/387 each):**
- `r1_*` renamed to `first_key_refine_*` (they act on frame 2);
- `rate.key_cap_gop` removed;
- `rate.key_recode_miss` and `rate.key_plan_first` removed.

**Adoption screens at medium** (2026-11-30). `nceval.quick --key-size`, the bundle plus the
codec's prior against main 879d3400d, draw 2026-11-30, 62 clips, both chips. Score = dJ + k dCPU,
mean [upper bound]; c8i / c8g dJ and dCPU:

| codec | verdict | mean [upper] | dJ | dCPU c8i / c8g |
|---|---|---|---|---|
| H.264 | IMPROVES | -0.16 [+0.02] | -0.11 % | -0.20 / -0.29 % |
| HEVC | IMPROVES | -0.11 [+0.14] | -0.07 % | -0.51 / -0.41 % |
| VVC | IMPROVES | -0.37 [+0.04] | -0.50 % | +0.55 / +0.58 % |
| AV1 | IMPROVES | -0.73 [-0.39] | -0.66 % | -0.66 / -0.56 % |
| AV2 | IMPROVES | +0.04 [+0.14] | +0.01 % | +0.16 / +0.21 % |
| VP9 | DOES NOT IMPROVE | -0.25 [+0.34] | -0.85 % | +3.57 / +3.16 % |

**VP9's miss is CPU, from a refinement-frame defect.**
- The quality gains (dJ -0.85 %), but static clips pay +15..+20 % CPU (static_chirla +19 %,
  fit_static_chirla +16 %, crowd_mot17_02 +20 %).
- Local trace (static_chirla, 1056 kbit/s): the refinement frame is larger than the key (73.6
  against 57.9 kB), overflows the strict buffer and is coded three times (226 ms against 12 ms
  for a normal frame).
- The same overflow re-code of the refinement frame happens on main today: 4 of 16 HEVC points
  and 10 of 16 AV1 points at medium (8 clips x 2 rates, 4 frames).
- The refinement's frame shift (`apply_first_key_mc_frame_shift`) is not bounded by the
  buffer room, so the overflow re-code pays for it afterwards.
- Fix candidate: plan the shift within `recode.fill x strict_room`. It saves the re-codes in
  every codec. Then screen VP9 again.

**Landed:** the uniform setup in the engine defaults, every first-key pin removed, for H.264,
HEVC, VVC, AV1 and AV2 on every rung. VP9 keeps its current values, pinned in its
DEFAULT_PARAMS with the reason.

**Next:** stage-1-only checks at each codec's two end rungs (`devscreen --stage1-only`, the
coordinator's option a). A rung worse than +0.3 is pinned off.
