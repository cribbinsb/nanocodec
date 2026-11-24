# Benchmark procedure (BP-3.10, draft 2026-11-24)

This is the single normative procedure for every published compression and speed result of
nanocodec: the results site's charts and tables, the README figures and any number quoted
outside the project. A result made any other way is not published.

- **Status:** draft BP-3.1, for owner review.
  - BP-2 answered the first hostile review, in
    [benchmark-procedure-response-2026-11-23.md](analysis/benchmark-procedure-response-2026-11-23.md).
  - BP-2.1 added the initial-fullness phases, and Kvazaar and VVenC as references.
  - BP-3 answered the second review, with measurements, in
    [benchmark-procedure-response2-2026-11-23.md](analysis/benchmark-procedure-response2-2026-11-23.md)
    ("response 2").
  - BP-3.1 applies the coordinator's decisions on the third review
    ([benchmark-procedure-review3-2026-11-23.md](analysis/benchmark-procedure-review3-2026-11-23.md)).
  - **The scripts (section 13):**
    - built and tested: `tools/bench/plan.py`, `tools/bench/box.py` (encode side),
      `tools/bench/score.py` (score side), `tools/bench/report.py` (checks and tables), and before them `nceval.fairness`,
      `nceval.streamstrip`, `nceval.content_id` and `tools/ci/isa_identity.sh`;
    - the fleet driver `tools/bench/fleet.py` (stage, run on K boxes, merge); a pipe-clean run is in progress (T10).
  - BP-3.2 (coordinator, on the pipe-clean) let a malformed curve cost only its own family the
    clip. BP-3.3 (owner correction, before any scoring) puts the headline on the common set,
    with each family's own-set mean as the labelled secondary figure (section 4).
  - **The pipe-clean passed** (2026-11-23, c8a.large, 12 families, 150 frames): plan, stage,
    box, score and report ran, and every check executed. It found and fixed these faults:
    - Kvazaar given kbps as bits per second;
    - relative output paths;
    - major page faults on the first exec (now untimed warm-ups);
    - SVT's helper threads counted as parallel work (V8 now checks the CPU set);
    - noisy single canaries (now three, median);
    - the driver's stall watch with no progress lines.
- **The fairness record:** every encoder's command, flag by flag, with what it controls, why
  that value, why it is fair and what asymmetry remains. It lives in
  [benchmark-fairness.toml](benchmark-fairness.toml); section 17 is rendered from it.
- **Evidence:** every design decision cites a measurement in
  [docs/analysis/benchmark-method-2026-11-23.md](analysis/benchmark-method-2026-11-23.md)
  ("the study"), or names the code that implements it.

## 1. Principles

1. **One run per encode.** Each encode runs exactly once, on a core that gives a valid time. That
   run yields the stream (scored afterwards) and the time. There are no separate quality encodes
   and no timing re-runs. Speed and quality therefore come from the same encodes by
   construction.
2. **Refuse, never warn.** Every check in section 10 stops the run, or rejects the box or point,
   with a message naming the failure. Nothing is published from a run with a failed check.
3. **One source per fact.**
   - Each encoder's command comes from the fairness record
     (`docs/benchmark-fairness.toml`) through `nceval.fairness.command`. `tools/bench/plan.py`,
     the first built piece of the bench scripts, makes every job from it; response 2's
     measurements ran that plan. `eval/nceval/cbr.py` serves the screens, not the benchmark.
   - Each build is identified by its SHA-256.
   - Each clip is identified by the SHA-256 of its decoded raw frames.
   - Each metric is identified by its tool version and model hash.
4. **Frozen before measuring.** The procedure version, the datasets, the rungs and the references
   are fixed in a run manifest before the first encode. A change to any of them is a new
   procedure version, and results of different versions are not compared (section 12).
5. **No manual steps.** One command per dataset x mode x machine set produces the records and
   the charts (section 13).

## 2. Scope

**Codecs and our encoders:**
- H.264, HEVC, VVC, AV1, VP9 and AV2.
- Every shipped single-layer rung of each codec: `medium` (the Default) and every
  `crates/nc-encoder/presets/<codec>/*.toml` without an `l2-`/`l3-` prefix. That is 35 rungs at
  0d9f32bc: H.264, HEVC, VVC, AV1 and VP9 have six each, AV2 five.
- One build per run. It is a plain release build (fat LTO, `cargo build --release`) or the
  release's PGO build, as the run manifest states. The manifest records its commit and SHA-256.
  Every family of the run uses that one binary.
- A run that mixes builds per family is refused. Mixed builds caused the 2026-11-23 "Zen 4"
  stream mismatch: study, section 8.

**References** (versions and builds: section 17):
- x264 0.165, x265 4.2, openh264 v2.7.0 (through `tools/openh264-harness`, source and SHA-256
  published), SVT-AV1 v4.3.0, libaom v3.15.3, libvpx v1.16.0, Kvazaar v2.3.2 (the real-time HEVC
  reference) and VVenC v1.14.0 (the VVC reference, the AOM-CTC run's build, low-delay faster and
  fast).
- **AV2 has no real-time reference.** AVM is a fixed-QP coding-efficiency reference only, so our
  AV2 rungs are compared with other codecs' encoders in CBR. uvg266 (real-time VVC) has no pinned
  build; it is not charted until one exists (T9).
- Built once per version and target, with LTO and PGO for every reference whose build allows it
  (owner, 2026-11-23). The training clips are disjoint from every test set, by the same rule as
  ours. Binaries, logs and hashes are kept in the reference-builds store.
- **Every command comes from the fairness record** (`nceval.fairness.command`), and
  `eval/tests/test_fairness_record.py` checks every family's command against the shared
  constraints. The flags are not restated here.
- Families (the record's `families`):
  - x264 and x265, each preset from ultrafast to medium (six each), at the real-time tune and
    its PSNR and SSIM twins;
  - openh264 (CAVLC, the CABAC twin, the AQ twin);
  - SVT-AV1 M8 to M13;
  - libaom rt 8/10, from its real-time example program (`svc_encoder_rtc`, one layer; review 3
    C4), and libvpx rt 7/9 with its example's flag set, each also `--tune=ssim` where the
    program has it;
  - Kvazaar ultrafast/superfast/veryfast;
  - VVenC low-delay faster/fast, **in Fixed QP only**: its one-pass rate control needs a
    look-ahead (coordinator, 2026-11-23).
  - **Extra labelled rows, CBR:** libvpx and libaom with their own frame dropping on (review 3
    C1); openh264's row waits for T16 (its harness refuses a skipped frame, and Annex B carries
    no timestamps). Dropped frames are shown as the previous picture, and they are counted
    and scored. **Wherever libvpx, libaom or openh264 is named in a headline, chart or table,
    its `+drop` row is shown beside its main row with equal prominence** (same size, same
    table, adjacent).

**Shared constraints** (section 17, from the record):
- 1 s buffer, peak equal to the target;
- one initial fullness for all: 1.0 s until engine task T2 lands (phase "interim"), then 600 ms
  (phase "final"). The record's `[phase]` table holds both, and the commands take the current
  one;
- one thread;
- no B-frames, no lookahead, no scene-cut keys, one key per clip (VVenC's low-delay
  configuration has no later references: the record's `bframes` note);
- no frame skipping;
- each encoder's own recommended real-time tools. For libvpx and libaom that is the flag set
  of their projects' real-time example programs; it changed libaom's speed by 1.8x
  (response M5).

**Fixed QP (review 2, N3; coordinator decision):** each encoder's no-rate-control mode with a
fixed base quantizer, its own frame- and block-level QP behaviour allowed. Each encoder's mode is
verified from its help or source, and recorded with its measured key offset (response 2, N3):
- x264, x265: CQP (`--qp`). Both switch AQ and MB-tree/CU-tree off themselves in CQP (verified
  in their sources at the pinned commits). The key frame is 3 QP finer (`--ipratio` 1.4).
- SVT-AV1: `--rc 0 --qp`, keeping its own default AQ (coordinator on review 3 C5: every encoder
  keeps its own default block adaptation). In `--rtc` mode SVT's AQ is inactive: the same
  streams with and without `--aq-mode 0` (measured, record). SVT's own key and layer qindex
  assignment stays.
- libvpx, libaom: their own constant-quality mode, `--end-usage=q --cq-level=Q`, unpinned, with
  their own key and golden-frame offsets.
- Kvazaar `--qp`, VVenC `-q`: their fixed-QP modes.
- Ours: `--qp`, with its cadence, key offset and block offsets (measured, response 2).

## 3. Datasets

Owner decisions, 2026-11-23:

| Set | Manifest | Clips | Frames | Resolutions (720p-equivalent time per clip) |
|---|---|---:|---:|---|
| ours | `heldout_2026-11-23b` (manifest committed: `eval/clipset/heldout_2026-11-23b.manifest.json`). **"Audited once, never tuned on":** 84 clips were measured once by every chart family in the 0.6.0 audit (2026-11-23) and read again in response 2's clip-count analysis; no encoder parameter was ever tuned on them. Only the 13 redrawn clips are unseen (sealed log, entries 1b-2a). Classes: bodycam 15, crowd 12, drone 13, lowlight 11, pan 1, static 15, texture 15, videocall 15; 59 Wikimedia Commons uploads. **85 have four legal rungs** (the headline's clips); bodycam 15, videocall 15, texture 13, static 12, drone 11, crowd 10, lowlight 8, pan 1. **No pan class**: nothing about moving-camera content comes from this set | 97 (85 in the headline) | 150 from the manifest's start | 540p 52, 360p 28, 720p 9, 240p 7, 480p 1 |
| VC-1K | `vc1k_2026-11-18.json` as it is | 100 | 150 | 720x1280 72, 1280x720 28 (1.0) |
| AOM-CTC | the 12 low-delay sequences of `docs/results/standards-ctc-2026-11-14/sources.json` (A3 720p: ControlledBurn, Johnny, KristenAndSara, WestWindEasy; A4 360p: BlueSky, RedKayak, SnowMountain, SpeedBag, Stockholm, TouchdownPass; A5: FourPeople 480x270, Vertical_Bayshore 270x480), plus the A2 1080p class from media.xiph.org/video/aomctc/test_set (natural content). Each source's URL, MD5, SHA-256 and licence tier are recorded | 12 + 22 A2 (listed at media.xiph.org/video/aomctc/test_set/a2_2k/ on 2026-11-23: 1920x1080 and two 1080x1920, 25-59.94 fps, 11 of them 10-bit) | 130, the CTC's (its configuration). This is not a claim of comparability with published CTC numbers: the 8-bit conversion, anchor, configurations and one thread all differ (review, minor) | 720p 4, 360p 6, 270p 2, 1080p A2 |

All three sets are run in both modes: CBR (the four-rung ladder of section 4) and Fixed QP
(a per-codec quantizer ladder), with all encoders and all rungs. AOM-CTC's A2 class (1080p)
is reported separately from its other classes (review 3 C2).

**What 1080p adds:**
- One 1080p 130-frame sequence costs about 1.95x a 720p 150-frame clip: 2.25x the pixels, an
  estimate from pixel scaling; measured scaling 360p to 720p was 0.31-0.35x for 0.25x the pixels.
- The 22 A2 sequences add about 15.7 c8a core-hours (both modes) and about 460 scoring
  CPU-hours: about $1.8 + $3.0.
- Nine A2 sequences are 10-bit (the .y4m headers; 13 are 8-bit, three are 1080x1920), and our
  encoders are 8-bit. Every encoder gets the same 8-bit source: the pinned ffmpeg 8.0.1 converts
  it (`-pix_fmt yuv420p -sws_dither none`). **10-bit check, done 2026-11-23:** for
  Aerial3200 (130 frames), `min((x + 2) >> 2, 255)` computed with numpy from the .y4m's 10-bit
  samples equals ffmpeg's output exactly on every frame (0 samples differ;
  `eval/clipset/aomctc_bp3.manifest.json` `tenbit_check`). Each clip's SHA-256 is in the
  manifest (`eval/clipset/aomctc_bp3.py`), and the conversion is stated with the results.
- c8a.large's 4 GiB of RAM holds one 1080p clip on tmpfs (466 MB at 150 frames).

**The selection rule is written before measuring.** Each set's manifest is a JSON file
committed before the run. Per clip it lists:
- the id and source file;
- the start frame and frame count;
- the width, height and frame rate;
- the content class;
- the licence;
- the source bitrate;
- the SHA-256 of the decoded raw I420 frames.

A run whose decoded frames do not match a hash is refused.

**Source rules and the truthful pipeline (review M1):**
- **"ours" sources are re-encodes, not originals.** Each held-out clip is the original
  (already compressed) video, Lanczos-scaled to 720, 540 or 360 lines where it was larger, then
  re-encoded with libx264 `-preset medium -crf 16` (capped at 8 Mbps per 720p) in 1 s closed GOPs
  (`eval/clipset/build_pool.py`). The benchmark's source is the decode of that file. Every
  "ours" number carries this sentence.
- Its effect on the ranking (an x264 source coded by x264, a 1 s keyframe pulse) is **not
  measured**. Before the first BP-2 run, a few pristine CTC sequences are coded directly and
  through `build_pool.py`'s pipeline, and the encoders' BD against each other is compared (task
  T7).
- The next "ours" draw is stored near-lossless (`build_pool.py` near-lossless form) with no
  periodic keys.
- Encode only at no more than 50 % of the clip's source bitrate: rungs above it are not coded,
  as `cbr.clip_targets` already does.
- Sources are decoded by the pinned ffmpeg 8.0.1 (`clipframes.CLIP_DECODER_VERSION`): 4:2:0,
  8-bit, limited range, as stored. Beyond the pool's own storage, there is no further scaling,
  cropping or frame-rate change.
- Non-multiple-of-8 sizes (1884x720, 270x480, 942x360 coded pictures) are decoded and scored
  at their exact size: every decoder path crops to the visible size before hashing
  (`nceval.dav2d_crop` for AV2). The scorer refuses a size that differs from the manifest's.

**Disjointness, enforced (section 10):**
- No dataset clip may share a source with the sets below. Content identity comes from
  `nceval.content_id`: names normalised (case, separators, size, frame rate, bit depth and chroma
  tokens dropped) and mapped through a curated alias table. Contents filmed in one shoot count as
  one (the SVT 2006 HD set: OldTownCross, CrowdRun, DucksTakeOff, InToTree, ParkJoy, ParkRun).
  `eval/tests/test_content_id.py` catches the old OldTownCross / `old_town_cross_420_720p50`
  pair, and checks the current training set against every dataset by name, source file and
  source collection (`collection_overlaps`). The sets are:
  - the PGO training set, ours and every reference's (`eval/clipset/pgo_training_2026-11-23.json`,
    read by `tools/release/release.py` and `build_anchors.sh --opt`: four cuts of public-domain
    NASA and NOAA camera footage; until 2026-11-23 Xiph derf parkrun, old_town_cross,
    in_to_tree, ducks_take_off);
  - the tuning pool's TRAIN/VAL sets;
  - each other.
- A2 contains OldTownCross and CrowdRun, from the same shoot as all four old PGO training clips.
  The PGO training set, ours and the references' alike, has moved to sequences from no CTC class
  and no dataset's source collection (task T5, done 2026-11-23: NASA Image and Video Library and
  NOAA Ocean Exploration footage, which no dataset, tuning set or CTC class uses).
- VC-1K is disjoint by content, but 30 other clips of the same dataset are in the tuning pool
  (`eval/nceval/pool.py`). So it is not an unseen dataset, only unseen clips; this is stated.
- **Sealed sets are never extended after a measurement on them exists (review B6).** The "ours"
  top-up is drawn by the script before any BP-2 measurement and sealed under a new set name
  (`heldout_2026-11-23b`). Every measurement of a sealed set is logged in the repository: who,
  when, why (`docs/results/sealed-log.md`, task T6).

**Sizes.** The measured cost is about $0.02 per 720p clip and mode to encode and time (c8a.large
on demand), plus about $0.03 to score (study, section 10). The owner's sets total about 230
720p-equivalent clips per mode, about $20 for both modes on the c8a series (section 15). A
bigger draw, e.g. the 1,000-clip VC-1K at about $46 per mode, stays affordable for a milestone.
The bootstrap interval over clips shrinks as 1/sqrt(clips); this is not measured on our data, and
each run reports it.

**Frames: 150 (CTC 130).** The time unit is "150 frames including one key frame". The key frame's
share of the time is 0-7 % (study, section 4), and the procedure states this.

## 4. Rate and quantizer ladders (fixed before the run)

**CBR:**
- **The only rate ladder is 300 / 500 / 800 / 1200 kbps at 720p30** (owner, 2026-11-23, final:
  the real-time conferencing range). There are no upper or very-low rungs and no regime split.
  The screens' `realuse.LADDER_KBPS` and scaling move to the same rungs and rule (task T12).
- **Scaled per clip sub-linearly, fixed in advance:** target = rung x (pixels / (1280x720))^0.75
  x (fps / 30)^0.5. This is **the owner's real-time judgement** that the bits needed grow less
  than proportionally with resolution and frame rate; no outside source is claimed for it.
- **The bits per pixel it gives** (published beside every headline, per dataset and
  resolution class; review 3 C2):

  | Dataset or clip | Bottom rung (300) | Top rung (1200) |
  |---|---|---|
  | ours (23b), 97 clips | 0.011-0.023 bpp (median 0.014) | 0.043-0.090 (median 0.056) |
  | VC-1K, 100 clips | 0.011-0.012 (median 0.011) | 0.043-0.049 |
  | 1280x720 at 60 fps (AOM-CTC A3) | 0.008 | 0.031 |
  | 1920x1080 at 60 fps (AOM-CTC A2) | 0.006 | 0.025 |

  So the same rung covers a 16x range of bits per pixel across the benchmark, and A2 gets the
  lowest.
  - Top rung (1200) examples: 1080p30 2205 kbps, 1080p60 3118, 720p60 1697, 360p30 424,
    270p30 276.
  - `tools/bench/plan.py` `scaled_kbps` implements it.
- A rung over half the source bitrate is not coded. Four legal rungs are needed for a curve, and
  the count of clips with four legal rungs is taken from each manifest before the run (response
  2, N1, gives it for the 20 design clips).

**Fixed QP** (review M4; the actual tables, `eval/nceval/ctc/conditions.py`):
- Six base quantizers per encoder: the AOM CTC low-delay qindex points.
  - H.264 and HEVC encoders, including ours: QP 22, 27, 32, 37, 42, 47.
  - AV1, VP9 and AV2 encoders: base_q_idx 110, 135, 160, 185, 210, 235 for ours; for libvpx,
    libaom and SVT the 0-63 quantizer 28, 34, 40, 46, 52, 59 (`conditions.py` `POINTS`,
    qindex 112-236).
  - The manifest copies the table.
- Speed at fixed QP is compared at different operating points, since each codec's table lands on
  different rates. The procedure reports fixed-QP speed beside the rates reached, and never as a
  single "fps at fixed QP" ranking (review M4).

**Curves and the clip sets (review B5; BP-3.2, coordinator decision on the pipe-clean).** The rules are numeric, and the code's constants
equal them (`bench/report.py` defines them, and a test checks them against this text):
- A curve needs at least 4 points (`MIN_POINTS = 4`). The old `jreal.BD_MIN_POINTS = 3` is not
  used.
- The overlap must be at least half of the smaller curve's quality span
  (`MIN_OVERLAP_FRACTION = 0.5`).
- Two points of one curve at equal quality (a quantizer ceiling) keep the lower-rate one.
- A curve is monotone if rate rises and each metric does not fall by more than 0.05 dB PSNR,
  0.1 VMAF or 0.0005 MS-SSIM.
- **The monotone envelope (BP-3.9, owner, decided after seeing the first results):** before
  these rules, for each encoder, clip and metric, a point is dropped when another point of the
  same encoder has a lower or equal achieved rate and a higher or equal quality (more bits for
  less quality). It applies identically to every encoder, ours and the anchor included, and
  the dropped points are counted per encoder.
  - Reason: the references' curves fall where they overshoot the low rungs.
  - The 4-point minimum stays, so the 9 clips with three legal rungs stay out.
  - Measured on "ours" CBR, the envelope changes nothing in the headline: the common set is
    still 41 clips (the view 94, against 93), the front is identical, and no family's BD-J
    moves by more than 0.32 points.
    - The binding constraint is the 4-point minimum: after the envelope, libaom keeps fewer
      than 4 points on 14-18 clips and libvpx on 8-10.
    - Each loses 9 more clips for having only three legal rungs.
- BD only over the overlap, with no extrapolation.
- **The view's clips:** every clip on which the zero line's three tunes have well-formed curves.
- **The anchor is extended (BP-3.4, owner, fixed before any score was read).** On every clip,
  x264 medium and its per-metric twins also code one point past each end of the ladder:
  - CBR: 0.5x the bottom rung and 2x the top, scaled by the same rule. Where 2x the top is
    over half the source rate, the anchor codes the cap itself if the cap lies above the top
    rung's target, and nothing otherwise (the source is too compressed to go higher).
  - Fixed QP: one CTC step past each end of its QP table (QP 17 and 51, H.264's maximum).
  - These points serve only the anchor's BD curve. They never count as rungs for any other
    purpose: not for compliance, speed, or the anchor's own row as a test family.
  - Why: every other family's curve then lies inside the anchor's quality range, so the
    overlap rule rarely bites and no extrapolation is needed. The common-set rule below is
    unchanged, and the report states how many clips it drops.
  - `tools/bench/plan.py` `anchor_points` plans them (`--anchor-extra-only` adds them to a run
    planned without them); `report.py` uses them only in the zero curves.
- **The headline averages every encoder over the same clips (BP-3.3, owner correction, fixed
  before any run was scored).** Every figure is BD against the one baseline, x264 medium,
  averaged over clips, so every family's headline mean is over the **common set**: the view's
  clips on which every non-drop family's curve is well formed. Its size is stated with the
  headline. An empty or small common set is a finding, reported as such, and the rule is not
  changed after seeing results.
- **Any claim about ours (coordinator, pending the owner):** the headline figure for one of our
  encoders is its BD against the zero line over **all anchor-valid clips** (the view: every
  clip where the zero line is well formed, less only the clips where that encoder's own curve
  is malformed), with the common-set figure beside it. The common-set front is the
  like-for-like comparison view. The more flattering of the two is never shown alone.
- **Beside the headline, per family:** the clips it lost and why (points, overlap or monotone
  rule), and its compliance figures. **Secondary, labelled:** each family's mean over its own
  well-formed clips.
  - Why: B5's rule (a clip out for every family when one curve fails) kept 8 of 15 design
    clips with full curves (old r3 data, PSNR-YUV and VMAF only). libaom rt 8 failed 7, libaom
    rt 10 failed 4, libvpx rt 7 failed 3: their low-rung overshoot leaves short curves with
    little overlap. The references' failures would have chosen the headline's clips.
  - **Who the excluded clips favour (measured on the first run, "ours" CBR on c8a).** The
    clips libaom and libvpx lose are hard low-rate clips: they overshoot more there (rate over
    target 1.73-2.11 against 1.24-1.41 on the clips they keep). On those clips our BD-J against
    x264 is about 6 points weaker (for example -29 % against -35 %). So leaving them out of the
    common set **raises our headline against the zero line**. The earlier text said it tends
    to favour the reference; that is not supported, and is corrected here. The report prints
    the check per family (`report.exclusion_check`) with every headline: rate over target on
    missing and kept clips, and our encoders' BD-J on each.
  - `+drop` rows never remove clips: their curves fall as dropping rises at low rates.
- `+drop` rows do not shrink the common set; they are shown on their own clips, labelled.
- **Speed is over the same clips and the same points as the BD it is plotted with.**

## 5. Machines and timing

**Timing machine: AWS c8a.large (AMD EPYC 9R45, Zen 5, 2 vCPUs, no SMT), on demand.**

| Decision | Why (study) |
|---|---|
| One encode at a time per c8a.large, confined to vCPU 1 by a cpuset cgroup (not `taskset`, which an encoder can override); vCPU 0 runs the harness | Packing is not valid. Two encodes on the two vCPUs: +4-5 %, encoders moved ±5 %. 48 of 192 cores of a c8a.48xlarge: +6.8 %; full: +81 %, fast encoders slowed most, up to -11/+16 % relative (section 2). |
| c8a.large rather than one encode per big box | Same time (big box alone: 0.997 / 1.011), at a fraction of the price. |
| On demand rather than spot | c8a spot capacity was absent in three regions, placement scores 1-3/10. On demand launched 13/13 at once. A reclaimed timing box would lose its encodes (section 9). |
| One run per encode, no rounds | Single-run sd 0.57-0.94 %. The aggregate over hundreds of encodes per encoder is far tighter than the differences shown (section 3). |
| No paired x264 anchor | It doubles the cost and added noise on 1 box of 5 (section 3). Canary sets detect bad boxes instead. |
| Encodes assigned to boxes at random (seeded) and run in a seeded random order | Spreads box bias (-0.5 to +0.9 % over 5 boxes) and order effects over every encoder alike. |
| CPU time (rusage user+sys of the encoder process, `wait4`) is the time; wall is recorded beside it | Wall/CPU = 1.000-1.012 on a pinned idle core (section 4). CPU time excludes waiting for the harness. |
| The whole process is timed: start-up, init, input, encode, output, exit | Start-up is about 1 ms. Our non-frame time is 0.3-1.4 %. The intercept is the key frame's work, content- and rate-dependent, so it is not subtractable (section 4). |
| Input on tmpfs, verified resident, removed after | Owner decision 2026-11-23. The read cost from RAM is measured in section 5 of the study. |

**Per box (enforced by the box runner):**
1. Record `lscpu`, the CPU model and microcode (`/proc/cpuinfo`), the kernel (`uname -a`) and the
   instance id, type and zone. Refuse a model other than the manifest's (EPYC 9R45).
2. Mount a tmpfs sized to the next clip plus 10 %. On c8a.large (4 GiB RAM) one 1080p clip,
   466 MB, fits.
3. Decompress the clip there. Check its SHA-256 against the manifest. Check it is resident:
   `fincore` reports 100 % of its pages. Refuse otherwise.
4. Run the **canary set** (review M7). It is 12 fixed encodes of 150 frames at 720p from the
   manifest, covering the fastest and slowest classes: x264 ultrafast, openh264, SVT-AV1 M13,
   our H.264 veryfast, x264 medium and x265 medium, each on two clips.
   - The reference table is the median of five c8a.large boxes, with its own box spread stated.
   - Refuse the box if the geometric-mean ratio is outside 0.98-1.02, or any one encoder's
     ratio is outside 0.96-1.04.
   - The limits' false-refusal rate is measured on the pipe-clean run before BP-2 is frozen
     (task T8). The study's single-run sd (0.57-0.94 %, highest for the shortest encodes) puts
     about 1 % of honest boxes past a ±2 % per-encoder limit, hence ±4 %.
   - The set runs again halfway through the box's encodes.
5. Run the box's encodes, one at a time on vCPU 1. The encoder is placed in a cpuset cgroup
   holding vCPU 1 only, not under `taskset`, which an encoder can override. For each, record:
   - CPU user and sys, wall, voluntary and involuntary context switches, major faults, blocks in;
   - the stream's bytes and SHA-256;
   - the steal and idle jiffies of vCPU 1 over the encode (`/proc/stat`);
   - the MHz of vCPU 1 sampled every 100 ms (`/proc/cpuinfo`, median and min);
   - the process's thread count, sampled every 100 ms from `/proc/<pid>/task` while it runs;
   - user and sys CPU separately: the speed is user+sys, and a user-only figure is published as
     a sensitivity column.
6. Refuse an encode whose steal exceeds 0.5 % of its jiffies, whose wall/CPU exceeds 1.03, whose
   median MHz is below 95 % of the box's canary median, or which took any major page fault
   (input and binary are resident).
   - The measured steal was at most 0.07 %, and wall/CPU at most 1.012.
   - A refused encode is re-queued once on another box. A second refusal fails the run.
7. Run the canary set again at the end. Refuse the whole box (all its encodes re-queued) if it
   drifted beyond the limits of step 4.
8. Remove the clip from tmpfs. Return the streams and records. Self-terminate (`aws_session`).

**Single-thread enforcement (review M7: the BP-1 check was vacuous under pinning):**
- The flags are those of the fairness record.
- *Plan stage:* every family runs once unpinned, on a box with free cores, on one canary clip
  per resolution class. A family whose CPU time exceeds its wall time by more than 2 % is
  refused, since a multi-threaded encoder uses more CPU than wall when it can.
- *Every timed encode:* the sampled thread count is recorded. A family whose threads do any work
  (more than one thread with CPU time in `/proc/<pid>/task/*/stat`) is refused. x265 and SVT-AV1
  start idle helpers at one-thread settings; idle helpers pass.
- *Second box:* 5 % of encodes, chosen at random, are timed again on a second box. The observed
  between-box spread per encoder class is published (review M7).

**ISA:**
- Our binary dispatches its DSP tier at run time. On Zen 5 that is AVX-512; it is recorded by
  `NC_DSP_ISA` being unset and `nanocodec --version`'s tier line.
- The references use their own runtime dispatch, recorded from their banners: SVT-AV1's default
  `--asm` level, x264's CPU flags, and x265 with `--asm avx512`. The banner must show the AVX-512
  tier where the record asks for it (V21).
- Every tier of our encoder must code identical streams. `tools/ci/isa_identity.sh` checks it on
  the release build: x86 tiers on the build box, NEON on a Graviton box or the board. It passed
  387/387 x 2 at 0d9f32bc.
- Each encoder runs its best tier on the timing CPU. For x265 this needs `--asm avx512`: x265
  keeps AVX-512 off by default. It is 5.8-7.6 % faster on Zen 5 (response M2), and the
  single-run rule makes its different bytes harmless. Each encoder's tier is recorded from its
  banner.

**Builds (review M3):**
- Ours: LTO release, plus PGO for a release; plain-build speed is published beside the PGO
  speed.
- Every reference: LTO and PGO where its build allows (owner decision 9), built once per version
  and target. Training clips are disjoint from every test set (V3).
- What is measured today (response M3): the current reference builds are 1-6 % faster than plain
  builds (x264 PGO 1.4-5.8 %, SVT PGO 4.5 %, libvpx PGO 1.8-3.4 %, x265 LTO 1.7 %, libaom LTO
  2.8-3.1 %). Ours with PGO is -1.6 % to +3.1 % against plain.
- The record (section 17) lists each build's flags, training set and measured effect.

**Other machine sets** (optional series, same procedure):
- Graviton4: c8g.large, vCPU 1, our aarch64 build and the Graviton reference builds.
- Zen 3: **c6a.xlarge**, vCPU 1, with the harness on another physical core and the encoder's SMT
  sibling idle. c6a.large is one core with two SMT threads (lscpu), and a harness-like sampler on
  the sibling made encodes 7.6 % slower (4-12 % by encoder: libaom 9.8 %, ours AV1 8.6 %, libvpx
  7.4 %, ours H.264 7.0 %, x265 5.4 %; 15 encodes x 6 runs each way, T15). `box.py` refuses to
  run the harness on the timing CPU's core (V8).
- Jetson Orin Nano: core 3 under its timing lock.
- Each series re-runs the encodes on its own machine and **scores its own streams** (review M6).
  - On Graviton (c8g), the x264 and x265 builds code different streams from the x86 encodes
    (chart-retime, 2026-11-23).
  - So every non-x86 series (Graviton, Jetson) has its own quality scores, its chart is drawn
    from them, and a series never borrows another's quality.
  - The hash identity rule (V11) applies to our encoder only, where bit-exactness across tiers
    and machines is a design property.
  - Enforced by V23.
- **Box drift and its correction (BP-3.6, coordinator):**
  - Measured on the first run: 24 of 49 c8a.large boxes drifted -8 % to +14 % over about 30
    minutes (their canaries). A 35-minute diagnosis on 4 boxes, with perf stat on every
    encode, found:
    - no frequency change (4.48-4.50 GHz throughout);
    - no steal;
    - the same instructions per encode;
    - a step change in cycles per instruction on 2 of 4 boxes (-1.7 % to -2.2 %, the same for
      x264 and our AV1).
  - That is neighbour interference through the shared memory system. Cycle counts drift with
    it, so they are no cure.
  - **Two interleaved timing references** are coded on each box after every 20 jobs and at
    the end: x264 medium (lighter on memory) and our AV1 medium (heavier), on the box's first
    clip at the 500 rung.
  - Each job's CPU time is divided by the box's speed factor around it: the geometric mean
    of the two references' time over their box median, interpolated between reference
    points.
  - **A box whose two references diverge by more than 2 % at any point is refused (V6)**:
    interference then hits encoders differently, and normalisation is not valid.
    - The check compares a 3-point moving median of each reference (T8, coordinator). This was
      set after the first c8a.2xlarge re-timing: one 0.5-1 s reference encode carries about 1 %
      of noise (median single-point divergence 1.1 %), and 5 boxes reached 2.1-2.6 % while
      their canaries passed.
  - The report publishes raw and normalised speed. V6's canary limits apply to the normalised
    canaries.
  - **The timing box is c8a.2xlarge (BP-3.7, coordinator).** The same 35-minute loop showed:
    - c8a.large (an 8 MiB slice of its CCD's L3): the same x264 encode took 1.596-1.797 s
      across 4 boxes, a 12.6 % spread, plus 2 % steps within a box;
    - c8a.2xlarge (the whole 32 MiB L3 of one CCD): 1.579 and 1.577 s, with a slow creep of
      +0.4 to +0.9 % over 35 min, the same for x264 and our AV1;
    - c8a.4xlarge: 1.561 s, creep +0.6 %.
  - One encode at a time on vCPU 1; the other cores stay idle (packing stays invalid). The
    BP-3.6 references stay, to correct the creep.
  - **c6a: c6a.4xlarge** (the whole 32 MiB L3 of one Zen 3 CCX). In the same loop it held
    within 0.1 % over 35 min (x264 2.511 s). c6a.2xlarge (half a CCX, 16 MiB) was 2.2 % slower
    with a -0.7 % creep. perf is not available on the c6a kernel; the clock was 3.59-3.60 GHz,
    with no steal.
  - **Re-timing:** a run's points may be re-timed by an encode-only run
    (`fleet.py run --discard-streams`). It keeps each stream's SHA-256 and size, and must
    reproduce every scored stream byte for byte (V11). `report.py --timing` takes the times
    from it.
- **The timing machine is c8i.2xlarge on eu-north-1 spot (BP-3.10, owner, 2026-11-24, after
  the c8a.2xlarge runs).** The BP-3.6 references and V6 are kept. Spot reclaims are filled by
  `fleet.py missing`. The same 35-minute loop, two boxes each:

  | | c8i.2xlarge (Granite Rapids) | c8g.2xlarge (Graviton 4) | c8a.2xlarge (Zen 5) |
  |---|---|---|---|
  | Spread between boxes | 1.4-1.5 % | 0.4-1.1 % | 0.1 % |
  | Worst drift over 35 min | 0.5 % | 1.1 % | 0.9 % |
  | x264 against our AV1, relative shift | ≤ 0.4 % | ≤ 0.7 % | ≤ 0.3 % |
  | Clock, steal | 3.84 GHz, 0 % | 2.78 GHz, 0 % | 4.47-4.50 GHz, 0 % |
  | Cost per unit of encode work | about 1/5.8 of c8a.2xlarge | about 1/4.1 | 1 |

  - Cross-box spread is not corrected by the within-box references, because each clip is on
    one box. It adds per-clip noise that the bootstrap interval carries.
  - **c8g.2xlarge (spot)** is the second CPU family.
  - The c8a.2xlarge results of 2026-11-24 are superseded by the encode-only c8i re-timing,
    which must reproduce every scored stream (V11).
  - **ISA tiers on c8i** (lscpu: avx512f/bw/dq/vl/vbmi2/vnni/fp16): the encoders' AVX-512 paths
    run there, ours and x265's (`--asm avx512`) included. Each encoder's tier is taken from
    its banner in the run's own records (V21) and listed in the fairness record after the
    first c8i run.
- **The budgeted plan (BP-3.8, coordinator for the owner, 2026-11-24):**
  - **VVenC** (about half of every Fixed QP encode stage): its quality points are coded
    untimed on packed spot boxes (`fleet.py run --packed N`). They are deterministic, and the
    timed subset checks their hashes. Its speed is timed on the history subset's clips of
    each dataset only, and labelled "timed on N clips".
  - **Zen 3 (c6a.4xlarge) and Graviton (c8g)** run the history subset only, not the full
    sets.
  - **History** at the current build only for now; the other frames later.
  - **VC-1K** CBR only in this round.
  - The order: "ours" Fixed QP re-time, AOM-CTC CBR and Fixed QP, VC-1K CBR, then the
    history legs.
  - Stop and report before this plan passes $140, or the account $735.
- **The headline machine is c8a (Zen 5)**, stated on every chart. c6a (Zen 3) carries the full
  sets too: two AMD generations. Graviton4 (c8g) carries the history subset at the current
  build; the full Graviton series is a documented later option (section 15). No Intel machine
  carries the full sets.

## 6. Decoding and metrics

**Decoders, pinned:**
- Every stream, ours included, is decoded by the codec's first standard decoder
  (`nceval.conformance`):
  - H.264 and HEVC: ffmpeg 8.0.1.
  - VVC: ffmpeg 8.0.1 native.
  - AV1: ffmpeg 8.0.1 with dav1d.
  - VP9: ffmpeg 8.0.1 native.
  - AV2: avmdec.
- For our streams, the second standard decoder and our own decoder must also produce the same
  per-frame MD5s, or the point is refused. This replaces scoring our reconstruction: the
  2026-11-23 audit, finding 7.
- For the references, a 2 % random sample is cross-decoded by the second standard decoder (JM,
  HM, vpxdec, aomdec) with the same per-frame MD5 check (review, minor).
- Per-frame comparison follows `nceval.conformance`. A stream that changes picture size
  (adaptive resolution, dynamic resize) is decoded frame by frame at each frame's own size; it
  is never read as fixed-size raw output. The 2026-11-23 "AV1 conformance bug" was this mistake
  in a scratch tool: the stream was correct.
- The decoded frames must number exactly the clip's frames.

**Frames (review B1; decision 3):**
- Every encoder codes every input frame. The decoded frame count must equal the input's, for
  everyone.
- The references: openh264 `--frame-skip 0`, libvpx and libaom `--drop-frame=0`; x264, x265 and
  SVT do not drop in these configurations.
- Ours: a frame that hold would not send is coded as a conformant all-skip frame instead (engine
  task T1). Until T1 lands, BP-2 runs ours with `hold.enable=0`.
  - Rate-control frame dropping is off: `--frame-drop` is not passed.
  - Measured hold frequency at BP settings: response B1.
- A stream with fewer decoded frames than the clip is refused. It is never aligned or padded.

**Size-changed frames (decision 2):** a decoded frame smaller than the clip is upscaled to the
clip's size by one pinned filter before scoring, for every encoder: the player model
`nceval.display`, bilinear with centre-aligned samples, the bit-exact twin of `nc_dsp::display`.
How often each encoder changes size is counted per point and published (response Q3).

**Metrics:** libvmaf 3.2.1 (the pinned `anchors/x86_64/bin/vmaf`, SHA-256 in the manifest), one
pass per point, on every frame, at the clip's own size, with no scaling.
- **VMAF v1:** model `vmaf_v1.0.16_3d0h.json` (SHA-256 in the manifest), mean over frames.
- **MS-SSIM:** libvmaf's `float_ms_ssim`, mean over frames.
- **PSNR-YUV:** libvmaf's `psnr` per plane per frame, capped at 60 dB, frame-averaged per plane,
  then (6 Y + U + V) / 8. PSNR-Y is reported beside it.
- **Where:** spot CPU boxes (c7a or any x86), packed, because scoring is not timed. The measured
  cost is 35.3 CPU-s per 720p point at 94 per c7a.24xlarge, about $0.00006 per point (study,
  section 7). The PC's GPU is not used for published results: it would need about 2.2 PC CPU-s
  per point, and the GPU is shared.
- VMAFx CUDA agrees at 6 decimals (docs/results/metric-validation-2026-11-23.md). It stays a
  development accelerator, not the published path.

**Bits (review B4; decision 13):**
- After the timed encode, outside the timed span, every stream (ours included) loses its SEI NAL
  units (H.264 6, HEVC 39/40, VVC 23/24), AV1 metadata OBUs (type 5) and AV2 metadata OBUs
  (types 8/9) (`nceval.streamstrip`).
- The stripped stream must decode to frames identical (per-frame MD5) to the unstripped one, in
  both standard decoders, and in ours for our streams. The bytes removed are recorded per point.
- x265 also runs `--no-info`. x264 has no switch.
- Measured SEI shares before stripping: response B4.
- Bits are then the elementary stream's bytes per frame without the container: Annex B for
  H.264/HEVC/VVC, and the OBU payload for IVF-wrapped AV1, VP9 and AV2 (IVF frame headers
  removed). The rate is bits / (frames / clip fps).

## 7. Rate validity (CBR) (review B3; decision 4)

**One bucket for every encoder:**
- capacity B = 1 s of the target R;
- the decoder buffer starts F full, so the first frames may spend F of credit:
  - F = 1.0 s for every encoder until engine task T2 gives ours an initial-fullness setting;
  - then F = 600 ms for all (the fairness record's phases, coordinator decision 2026-11-23);
- it drains at R (peak = R);
- every counted bit (after section 6's stripping) goes in.

Each encoder is configured to exactly that bucket, as far as its options allow (section 17):
- x264/x265: `--vbv-maxrate R --vbv-bufsize B --vbv-init F` (1.0, then 0.6; x264's default is
  0.9).
- SVT, libvpx and libaom: `--buf-sz 1000 --buf-initial-sz F --buf-optimal-sz 600` (1000, then
  600).
- Ours: `--buffer-ms 1000 --peak-bitrate R --strict-buffer --param rate.key_cap_buffer=F`.
  - Ours has no initial-fullness setting: it plans as if the bucket starts empty. With F =
    600 ms it overflowed on 51-88 % of points even with the key capped (response B3).
  - Hence the interim F = 1.0 s for every encoder, which ours meets with `--strict-buffer` on
    99-100 % of points.
  - After T2, ours adds `--buffer-initial-ms 600` and the phase switches (a version bump).
- **Results from the two phases never share a chart or a comparison** (review 2): the phase is
  part of the procedure version, and the report refuses to mix them.
- **Nothing is published at the interim phase** (review 2, N7). It exists for the pipe-clean
  and design runs. The first published run waits for T1, T2 and T4 and is frozen once.
- openh264, Kvazaar and VVenC: no buffer-size, initial-level or peak options. They are judged
  by the same replay.

**Validity is one external replay** of every stream through that bucket (`bench/report.py`
`bucket_valid`). A point whose bucket overflows at any frame is **over-buffer**.

**The average-rate rule counts the same initial credit for all:** a point is over-rate when its
bits exceed R x duration + F x R (the current phase's F) by more than 2 % (rounding and the last frame). The BP-1 rule
("10 % over the whole clip") flagged an encoder that spent its legitimate initial credit.

**No encoder's own logs are read:** our controller's key-loan log and the
`loan_adjusted_rate_error` field are never used. The study of the eval code (response B3) lists
where they are used today, and the BP-2 scripts do not import them (a test fails if they do).

**The headline uses every point; compliance is published as continuous figures (review 2 N1,
review 3 C1; coordinator decision).**
- Measured on the record's commands (response 2, N1): excluding over-buffer points for all,
  with one clip set, leaves 0 of 20 clips. VVenC's one-pass rate control has no buffer, and
  libvpx and libaom miss the buffer on part of the points at 300 kbps.
- So the headline BD is over every encoder's full curve. Compliance is published beside it per
  encoder, with **no threshold, marker or label**. One rule, one denominator:
  - the rule: the replay of this section, at the run's phase (stated);
  - the denominator: every coded point and frame of the view's clip set (the clips with four
    legal rungs), counted and printed;
  - the figures:
    - the share of frames over the bucket;
    - the share of points with any frame over it;
    - the worst excess, in buffers;
    - the 95th-percentile peak, in buffers;
    - the rate over target.
- Ours is printed "compliant by re-coding", with the share of frames re-coded and their time.
- **Frame-dropping rows:** libvpx, libaom and openh264 are also run with their own frame
  dropping on, the configuration their authors ship, as labelled extra rows. Dropped frames are
  shown as the previous picture, scored and counted.
- Our rate control's re-coding is part of its timed cost, not a validity criterion.

## 8. Aggregation

- **Per clip and pair** (encoder vs zero line): BD-rate on PSNR-YUV, VMAF v1 and MS-SSIM
  (`nceval.bdrate`, PCHIP, overlap only, at least four points). BD-J is the mean of the three.
- **Zero line (review 2, N4; coordinator decision for the owner):** x264 medium, with the tune
  matched to each metric:
  - BD-PSNR against `--tune zerolatency,psnr`;
  - BD-MS-SSIM against `--tune zerolatency,ssim`;
  - BD-VMAF against the default `--tune zerolatency`;
  - the composite BD-J against the default tune.

  Every chart and headline states its zero's tune in the label itself. A headline quoting a
  saving shows the default-tune and PSNR-tune numbers side by side. A reference's own rows follow
  the same rule: its metric twin for that metric, labelled.
- **Set mean (decision 9; review B6, M15):** every clip of a dataset weighs equally.
  - The mean is taken over the view's common set (section 4) of the per-clip log rate ratio,
    mean(log(1 + BD/100)), reported as a percentage. This is the BD code's own per-clip quantity
    and is symmetric: -50 % and +100 % are the same ratio.
  - Per-class means are shown in a table with each class's clip count, never in the headline.
  - Each dataset's headline states "equal weight per clip".
- **One range:** the headline is the full four-rung ladder (300-1200 kbps at 720p30). There are
  no regimes.
- **Speed (review M14):**
  - Per encoder, the geometric mean over the view's clips (equal weight) of the clip's encode
    throughput in megapixels per second: the clip's frames x pixels over the summed CPU time of
    its points (the same points as its BD).
  - Also shown: a per-resolution table of fps at each resolution class.
  - Never a bare "fps" without the picture size.
- **Intervals:**
  - 95 % bootstrap over clips, not stratified, 10,000 resamples, seeded, for every BD and speed
    number. The new report defines its own constants; `nceval.interval`'s 90 % / 2,000 are not
    imported.
  - A cluster bootstrap over source collections is published as a sensitivity figure (review
    M15): clips from one collection, such as 59 Wikimedia clips, are not independent.
  - Speed's interval covers clip sampling. Box noise, measured by the 5 % second-box repeats, is
    reported beside it, not assumed.
- **Calling a difference:** two named encoders differ on a metric when the bootstrap interval of
  their per-clip difference excludes 0. The headline claims are a short list fixed in the
  manifest before the run, and the family-wise error over them is held with a Holm correction
  (review M15). Every other comparison is exploratory and labelled so.
- **Outliers:** none removed. A clip is excluded only by a refused check (section 10), and the
  exclusions are listed.

## 9. Windows, concatenation and other shortcuts (decided)

- **A second window (review M8):** beside the 150-frame headline, the same procedure runs on a
  subset (the history set, section 14) at 600 frames with one key, and at 600 frames with a key
  every 150. The three are shown side by side. The 150-frame number is labelled "5 s, one key
  frame".

- **Each clip is encoded alone,** never concatenated into one long encode. Measured in the study,
  section 6. Clips have their own rate ladders and frame rates. Concatenation carries
  rate-control and adaptive state across clips. A failure would cost a whole set, and the
  per-clip bootstrap needs independent clips.
- **Start-up is not subtracted** (section 5).
- **Packing for timing is not allowed** (section 5).

## 10. Validity checks (all enforced; each refuses)

| # | Check | Where |
|---|---|---|
| V1 | Manifest frozen: procedure version, dataset manifests, ladders, family list, binaries' SHA-256 | plan |
| V2 | One build for all our families; every binary's SHA-256 equals the manifest's on every box | plan, box |
| V3 | Datasets disjoint, by `nceval.content_id` (aliases and shoots), from every PGO training set (ours and the references') and tuning TRAIN/VAL, and from each other | plan |
| V4 | Clip's decoded frames hash = manifest | box (before timing), scorer |
| V5 | Input on tmpfs and 100 % resident before the encode | box |
| V6 | CPU model = manifest; canary sets within limits at start, middle and end (geometric mean ±2 %, each encoder ±4 %) | box |
| V7 | Steal < 0.5 %; wall/CPU <= 1.03; MHz >= 95 % of the canary median; no major page fault | box, per encode |
| V8 | Single thread: unpinned CPU <= 1.02 x wall per family (plan); the encoder confined to its one CPU by a cpuset cgroup, checked from its Cpus_allowed_list during every encode (its threads share that CPU; their count is recorded); the harness never on the timing CPU's physical core | plan, box |
| V9 | Encoder exit 0, stream non-empty, decoded frame count = input frame count for every encoder (no holds, skips or drops); size-changed frames decoded per frame and upscaled by the pinned player model | box, scorer |
| V10 | Our streams: both standard decoders and ours give identical per-frame MD5s; references: a 2 % sample cross-decoded the same way; stripped and unstripped streams decode identically | scorer |
| V11 | Our stream determinism: a 2 % random sample of our encodes re-run on a different box codes byte-identical streams, and every machine set's streams of ours equal the c8a run's. Every series scores its own streams | scorer, series |
| V12 | Our tiers bit-exact: `tools/ci/isa_identity.sh` passed on the run's build (x86, and aarch64 for an Arm series) | plan |
| V13 | Completeness: every planned point has a time, a stream and three metrics; the chart reads only stored points | report |
| V14 | Curves: the numeric rules of section 4; the headline on the common set (BP-3.3), its size stated; each family's lost clips and why, its own-set mean (secondary) and the exclusion check beside it | report |
| V15 | One bucket replay (section 7) for every encoder; compliance (over-buffer, over-rate, 95th-percentile peak, first frame in buffers) published per encoder beside the BD; no encoder's own rate log read | report |
| V16 | Provenance complete for every point (section 11) | report |
| V17 | History subset tracks the full sets on the current build: every rung's subset-minus-full BD-J within 1 point of the median offset, and the same front membership (section 14) | report |
| V18 | Commands: every argv is `nceval.fairness.command`'s for its family (the record), and `eval/tests/test_fairness_record.py` passes | plan |
| V19 | Bits: SEI/metadata stripped from every stream (`nceval.streamstrip`), bytes removed recorded | scorer |
| V20 | Weighting and statistics constants equal section 8's (a test compares them with this text) | report |
| V21 | Each encoder's banner shows the dispatch tier the record asks for (x265 AVX-512) | box |
| V22 | A sealed run's clips include none of `eval/clipset/sealed_exclusions.json` (`tools/bench/plan.py --sealed` refuses) | plan |
| V23 | Every point of a machine series is scored from a stream that series' boxes coded. The score record carries the stream's SHA-256 and the series, and the report refuses a point whose scored stream is not among that series' encode records. Identity across series is never assumed, except for ours (V11) | report |

## 11. Provenance (one record per point)

Each point record holds:
- **Procedure:** the procedure version; the run id and manifest SHA-256; the dataset, mode and
  machine set.
- **Encoder:** the family, its exact argv (placeholders filled), and the encoder binary's
  SHA-256 and version banner.
- **Clip:** the clip id, the decoded-frames SHA-256, the start frame, frames and resolution.
- **Target:** the target kbps or quantizer.
- **Machine:** the instance id, type, region and zone; the CPU model, microcode, kernel and
  `lscpu` digest; vCPU; the DSP tier of ours.
- **Time:** CPU user, sys and wall; context switches; faults; steal; MHz (median, min); the
  canary ratios of the box.
- **Stream:** bytes, SHA-256, per-frame bytes.
- **Decode:** the decoder, its version and SHA-256, the per-frame MD5s' digest, and our
  cross-decode result.
- **Metrics:** libvmaf version and SHA-256, the model SHA-256, per-plane PSNR, VMAF v1, MS-SSIM
  (means), and the per-frame values' file digest.

## 12. Versioning and reproduction

**Versioning and pre-registration (review M12):**
- This document carries the version, and the scripts embed it (`PROCEDURE_VERSION`). A change
  to any normative item (sections 2-10, 17 and the fairness record) bumps it.
- Records of different versions are refused by the report stage in one comparison.
- Order: first build the scripts and pipe-clean them on a throwaway clip set (never a sealed
  one). Then freeze BP-2: its commit hash goes in every manifest. Then draw and seal the top-up.
  Then run once.
- *Deviation rule:* a refused check is fixed and the affected points re-run, never waived. If
  the money for that is short, the run is reported as incomplete, with the missing points named.
  It is never relaxed.
- The seal is logged: every measurement of a sealed set, with who, when and why, goes in
  `docs/results/sealed-log.md` (task T6). An environment variable alone is not the seal.

**Reproduction** by a third party, from a published number (review M13):
- **What a third party can obtain:**
  - AOM-CTC: public sources, URLs and hashes in the manifest.
  - "ours": per-clip public source URLs, the extraction recipe (start, frames, the
    `build_pool.py` command) and hashes, where the source licence allows. The rest are listed
    as not reproducible.
  - VC-1K: numbers only (licence: no frames or streams), so it is not reproducible by a third
    party.
- The timed binaries (ours, PGO, with their profile data) and the reference builds are
  published with their hashes.
- The study's raw records and scratch tools are kept in `~/nanocodec-data/bench-method-records/`
  (retention entry).
1. Read the run's manifest (published beside the chart). It names the build commit and SHA-256,
   the reference builds' versions and SHA-256s, the clips' decoded-frame hashes and every
   command.
2. Build ours at the commit (`cargo build --release`) and check the SHA-256. A different
   toolchain gives a different binary but must give the same streams.
3. Code any point on any x86 machine and compare the stream SHA-256 with the record. The streams
   do not depend on the CPU (V11, V12).
4. Re-score with libvmaf 3.2.1 and the model file: the values must match the record.
5. Re-time on an AWS c8a.large, one encode on vCPU 1. Expect each encode within about ±2 % of
   the record (single-run sd 0.6-0.9 %, box bias up to about 1 %), and the encoder's aggregate
   within a fraction of a percent.

## 13. Scripts

One driver, `tools/bench/bench.py`, with one command per dataset x mode x machine set:

```sh
python3 tools/bench/bench.py run --dataset vc1k --mode cbr --machines c8a --build <commit> [--release X.Y.Z]
python3 tools/bench/bench.py status RUN        # progress, cost so far, refusals
python3 tools/bench/bench.py report RUN        # BD, speed, intervals, charts (reads stored points only)
```

**Retention (BP-3.5, coordinator, pending the owner's answer):**
- **CBR streams are kept.**
- **A Fixed QP stream is deleted from the PC** once it is scored and its SHA-256 and size are
  in the encode record (`fleet.py prune`, path by path through the retention guard). It is
  regenerable deterministically from its recorded command, build and clip, and V11 holds
  ours to that.
- **Staged clips are links to their kept sources**, not copies (`fleet.py stage`;
  `dedupe-stage` for runs staged before this rule).
- The PC keeps at least 50 GB free; downloads pause below that.

The stages are resumable, each refuses on its checks, and each writes under
`~/nanocodec-data/bench/<run-id>/` (durable, in `tools/dev/retention.toml`).

| Stage (module) | Inputs | Outputs | Replaces or wraps |
|---|---|---|---|
| plan (`tools/bench/plan.py`) | dataset manifest, mode, build, `cbr.Family.command`, ladders | `manifest.json` (frozen), `jobs.jsonl` (one line per encode with its random box shard and order) | `anchor_chart_timing.py plan`, `chart_timing.every_job`, `fixedqp_timing.py plan/plan-pool`, `chart_refresh` planning |
| encode (`tools/bench/fleet.py` + box side `tools/bench/box.py`, stdlib only) | jobs, binaries, clip archives | per-encode records + streams, canary records, box records | `aws_timing.py`, `anchor_chart_timing.py time-cloud`, `fixedqp_timing.py run`, `aws_heldout_chart.py run`, `heldout_fleet.py` (its lane and relaunch logic is reused) |
| score (`tools/bench/score.py`, box side) | streams, clip archives, decoders, libvmaf | per-point metric records, decode MD5s | `aws_heldout_chart.py score-cloud`, `nceval.metrics` cloud path |
| report (`tools/bench/report.py`) | records | BD and speed tables with intervals, rate-validity counts, chart data for `nceval.site`, the published manifest | `chart_refresh`'s render, `anchor_chart_timing.py merge`, `fixedqp_timing.py record/merge` |

Built already: `nceval.fairness` (commands from the record), `nceval.streamstrip` (V19), `nceval.content_id` (V3), `tools/ci/isa_identity.sh` (V12). `plan.py` takes every command from `nceval.fairness.command`.

`aws_session.py` stays the launcher: on demand for timing, spot for scoring, tags, ledger,
lifetime and budget caps.

**Measured cost and wall per run** (study, section 10), 720p-equivalent clips, 150 frames, 68
families x 6 points:

| Clips | $ (encode + time + score) | Timing wall (400 c8a.large) |
|---:|---:|---|
| 100 | about $4.6 | about 7 min |
| 200 | about $9.2 | about 9 min |
| 1,000 | about $46 | about 27 min |

## 14. History set

The history graphs show every past release and daily frame, each re-measured under this
procedure with its own build. The subset that makes this affordable is fixed once and never
changed, so the frames stay comparable.

**Composition (written rule, applied once by `tools/bench/bench.py history-select`, recorded in
`history-set.json`):**
- 30 clips: 10 from each of ours, VC-1K and AOM-CTC.
- Chosen by greedy maximum-coverage selection over these strata:
  - content class;
  - resolution band (1080p, 720p, 540p, 360p, 270p/240p);
  - frame-rate band (<=15, 24-25, 29.97-30, >=50 fps);
  - spatial and temporal information tertiles (SI/TI, ITU-T P.910, measured on the decoded
    source);
  - noise and low-light flags (the grade's noise estimate; mean luma under 60);
  - source dataset;
  - rate behaviour: the tertile of the clip's spread of per-clip BD-J across the encoders in the
    published 0.6.0 chart data (measured before BP-2, so the selection does not wait for a BP-2
    run and is never redone; review M12).
- Each pick takes the clip that covers the most still-uncovered strata cells, ties broken by
  SHA-256 of the name.
- No more than 3 clips of one class and 2 of one source within a dataset.
- The script prints the coverage table (each stratum's share in the subset vs the full sets) and
  refuses a subset that leaves any stratum with a full-set share of 10 % or more empty.

**Modes and rungs:** CBR on the full ladder (300-1200 kbps at 720p30, the same scaling)
and Fixed QP, both, on every frame (coordinator, 2026-11-23). The history graph's main line is
the full-range BD.

**What is measured per frame:**
- Our 35 rungs (or that day's rungs) with that frame's own build: the release's PGO build where
  one exists, else the commit's plain release build. The manifest says which.
- Old CLIs are handled by `tools/dev/history_remeasure.py`'s compatibility wrapper.
- The references are coded once per procedure version (their builds do not change) and shared by
  all frames.
- Same single-run rule, same machines.

**Tracking check:** measured on the published 0.6.0 data (study, section 12). The current 28-clip
slice's BD-J for our 35 rungs sits 1.12 points (sd 0.35, max 1.79) below the full 137-clip set,
with rank correlation 0.999. A rank correlation over 35 rungs spanning 60 points cannot fail
(review, minor), so it is not the check. Each BP-2 run checks the history subset against the full
sets for the current build:
- every rung's subset-minus-full BD-J offset within 1 point of the median offset;
- the same front membership;
- speed per rung within 3 %.

A failure refuses the history run (V17). The subset is not changed: the failure is published,
and the history graph is withdrawn until the owner decides.

**History builds:** a frame whose release PGO build is kept (0.3.0-0.6.0, `release/builds/`)
uses that binary. A daily frame uses the commit's plain release build, and its fps are labelled
"plain". No PGO build is regenerated without its original profile (review, minor).

**Frames:** 17 days are recorded so far (2026-11-07 to 2026-11-23: 14 daily frames and releases
0.3.0-0.6.0 among them). One history run is all 17 frames.

## 15. Cost of regenerating everything (re-costed for BP-3, review 2 N7)

Computed by `tools/cost3.py` (kept in bench-method-records) from:
- measured per-encode times: x264 medium 1.85 s and our rungs' mean 1.37 s per 720p 150-frame
  encode on c8a.large;
- every reference's time relative to x264 medium from response 2's run;
- scoring at 35.3 CPU-s per 720p point;
- prices: c8a.large $0.1156/h, c8g.large $0.0853/h on demand; c7a.24xlarge $0.6148/h spot.

Scope:
- 93 families: our 35 rungs; x264 and x265 6 presets x 3 tunes each; openh264 3; SVT-AV1 6;
  libvpx 4; libaom 4; Kvazaar 3; VVenC 2;
- 4 CBR points per clip (the ladder) and 6 base QPs;
- the three datasets (97 + 100 + 34 clips);
- c8a (the headline) and c6a on the full sets, c8g on the history subset, each scoring its own
  streams;
- the history set (30 clips, 17 frames, both modes);
- the two 600-frame windows;
- canaries at start, middle and end, 5 % second-box repeats, and the box overhead.

Estimates, marked:
- the presets between measured ones interpolated;
- Graviton4 at 1.69x Zen 5 (published fps);
- decoding +20 %;
- the A2 1080p scaling 2.25x.

**The plan (owner, 2026-11-23; AWS cap raised to $750):**
- c8a (Zen 5) and c6a (Zen 3) run all three datasets in CBR and Fixed QP;
- Graviton4 (c8g) runs the history subset at the current build only;
- every series scores its own streams (V23);
- VVenC is charted in Fixed QP only: its rate control needs a look-ahead.

| Line | $ |
|---|---:|
| c8a encodes, 3 sets x 2 modes (VVenC Fixed QP only) | 19.3 |
| c8a scoring | 13.7 |
| c6a encodes, the same | 21.8 |
| c6a scoring of its own streams (V23; x264/x265 dispatch differs between Zen 3 and Zen 5) | 13.7 |
| c8g, history subset (30 clips), current build, both modes | 2.3 |
| c8g scoring of its own streams | 1.3 |
| History, 17 frames, both modes, full ladder (c8a) | 7.3 + 9.2 scoring |
| 600-frame windows (two), history subset | 7.7 |
| PGO builds (build box), pipe-clean, plan-stage audit (*estimate*) | about 3 |
| Subtotal | about 99 |
| Contingency 20 % | about 20 |
| **Total** | **about $119** |

- The ladder's rung mix costs 1.108x the encode time of the old 150-1200 mix. Time grows as
  rate^0.32, measured over 23 encoders in the start-up runs; the costs include it.
- VVenC in CBR would add about $21: its two presets take 33x and 68x x264 medium's time.

**Additions from review 3 (estimates):**
- the three frame-dropping rows (CBR only): about +$1;
- c6a.xlarge instead of c6a.large (T15 measured the sibling effect at 7.6 %): +$22, so about
  $141 in all.

**Later option, documented:** the full Graviton (c8g) dataset series, both modes, with its own
scoring, adds about $34.

**The Jetson series:** history subset only (coordinator decision 12), our rungs plus 6
references, CBR: about 9 board-hours per frame (an estimate). Its own streams are scored on the
cloud (V23), at about 0.8 CPU-hours (about $0.01) a frame.

## 16. Known limitations

- **One timing CPU** (Zen 5 in AWS c8a). Other CPUs order encoders differently: the Zen 4 and
  Intel single-encode runs moved encoders by up to ±11 % relative to Zen 5 (study, section 2).
  Other machine sets are separate series, never merged.
- **Nothing above 1200 kbps (720p30-equivalent) is measured** (owner, 2026-11-23: no upper
  range). The 0.6.0 audit (finding 2) saw our gap to the references narrow there (AV1 -24.8 %
  against -47.2 % below 600 kbps); the headline does not cover that range, and says so.
- **Our presets are tuned at these rates and this window** (task T12 moves the screens to the
  benchmark's ladder, scaling, 150-frame window and key structure); no reference is tuned to
  them. Only the clips differ. Stated with every headline (review 3 C2).
- **The "ours" set was audited once:** 84 of its 97 clips were measured by every family in the
  0.6.0 audit and read in response 2's analysis, though never tuned on (sealed log 1b-3).
- **No pan or moving-camera class in "ours"**, and no Intel or Arm machine on the full sets.
- **Variable-frame-rate sources** (some VCD2 webcams and Wikimedia uploads) are decoded by the
  pinned ffmpeg 8.0.1 to a constant rate, which repeats or drops source frames. This departs
  from "no frame-rate change" (section 3). Every encoder gets the identical converted input, so
  it is not a fairness issue, only a question of how representative those clips are.
- **CrowdRun and OldTownCross** (AOM-CTC A2) carry SVT's "standards development only" notice.
  They are measured, and flagged in any publication.
- **The 150-frame unit includes one key frame,** 2-12x a P frame for ours at medium. Speeds on
  long-GOP use are higher for encoders with expensive key frames. Stated, not corrected.
- **c8a.large shares its host's L3 and memory with other tenants.** On 2026-11-23 five boxes
  agreed within -0.5 to +0.9 %. The canary sets watch for change, but a neighbour effect smaller
  than their limits is not detected.
- **Frequency** is recorded but not controlled: the cloud does not expose P-state control. A
  single busy core ran at about 4.5 GHz.
- **Two of the three datasets are not reproducible by a third party** (VC-1K licence; parts of
  "ours"), and "ours" sources are x264 re-encodes (section 3).
- **The headline is equal weight per clip.** Per-class means are shown separately; the classes
  are our own taxonomy and largely follow source collections.
- **Reference coverage:**
  - VVC: VVenC low delay (faster, fast). Its low-delay configs are experimental in v1.14.0 and
    code B slices, and VVenC is not a real-time encoder.
  - Verified from its streams: no reordering and past references only. But its single-pass rate
    control is VBR with a required look-ahead, which no other encoder gets. This is stated beside
    every VVC CBR comparison.
  - HEVC real time: Kvazaar.
  - AV2: no real-time reference.
  - uvg266 is not charted.
  - Claims are limited to "against these configurations".
- **One thread, 8-bit, flat P for all.** Every reference is designed around threads, and 10-bit
  suits x265, SVT and libaom better on the 10-bit A2 sources.
- **VMAF v1 at native size** is an internal relative metric, not comparable with published 1080p
  VMAF.

## 17. Fairness record (rendered from docs/benchmark-fairness.toml)

The tables below are written by `python3 -m nceval.fairness render`; a test fails if they differ
from the record. The scripts build every command from the same record.

### Shared constraints

| Constraint | Value |
|---|---|
| rate_kbps | the only ladder: 300 / 500 / 800 / 1200 kbps at 720p30, target = rung x (pixels / 1280x720)^0.75 x (fps / 30)^0.5, capped at half the source bitrate (owner, 2026-11-23) |
| buffer_ms | 1000 |
| initial_level_ms | 1000 until T2 lands (phase interim), then 600 for all (phase final) |
| optimal_level_ms | 600 |
| peak | equal to the target (no encoder gets a higher drain rate) |
| frames | 150 |
| keyint | 300 |
| bframes | 0: no picture references a later one (no reordering, past references only); VVenC's low-delay B slices reference past pictures only (verified, VVenC entry) |
| lookahead_frames | 0 |
| scene_cut | off |
| threads | 1 |
| frame_skip | no encoder sends nothing for a frame: frame skip/drop off for the references; ours codes a held frame as an all-skip frame (engine task T1; until it lands, hold off) |
| resize | allowed where it is the encoder's own recommended real-time setting: ours on (AV1), the references as their projects' real-time examples set it (off); size-changed frames are scored after one pinned upscale (nceval.display, bilinear centre-aligned) for all |
| sei | every stream loses its SEI NAL units (H.264 6, HEVC 39/40, VVC 23/24) and AV1 metadata OBUs after the timed encode (nceval.streamstrip); decoded frames are checked identical in both standard decoders and ours; bytes removed recorded per point; x265 also runs --no-info |
| zero_line | x264 medium (coordinator for the owner, 2026-11-23): each single-metric BD uses x264 medium's twin tuned for that metric as its zero (BD-PSNR against --tune zerolatency,psnr, BD-MS-SSIM against --tune zerolatency,ssim, BD-VMAF against the default --tune zerolatency); the composite BD-J uses the default tune. Every chart and headline states its zero's tune in the label, and a headline quoting a saving shows the default-tune and PSNR-tune numbers side by side |
| validity | one external replay: 1 s bucket, the phase's initial decoder fullness (1000 ms, then 600 ms), drain at the target, every counted bit; published per encoder as a compliance axis beside the BD (all points count in the BD; BP-3 section 7) |

Phase now: **interim**; values per phase:

| Phase | INIT_MS | VBV_INIT | KEY_CAP |
|---|---|---|---|
| interim | 1000 | 1.0 | 1.0 |
| final | 600 | 0.6 | 0.6 |

### nanocodec-{codec}@{preset} (nanocodec)

- Version: the run's commit (manifest), one binary for every rung
- Build: release, fat LTO, -C target-cpu=x86-64-v3 (workspace .cargo/config.toml); PGO only for a release, trained on clips disjoint from every dataset (nceval.content_id). Measured on 0.6.0: the plain build takes 0.984-1.031x the PGO build's time (response M3). The BP-3 run's PGO build: anchors/x86_64-opt-bp3/nanocodec (BUILD.json: commit, SHA-256, training on eval/clipset/pgo_training_2026-11-23.json)

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--bitrate --buffer-ms 1000 --peak-bitrate {KBPS}` | CBR target; 1 s buffer; drain at the target | the shared rate, buffer and peak | the default peak is 2x the target (rate_control.rs); BP-2 sets it to the target, as x264/x265 --vbv-maxrate | none known |
| `--strict-buffer --param rate.key_cap_buffer={KEY_CAP}` | never pass one buffer (re-codes a frame that would); a key takes at most {KEY_CAP} buffer | the phase's initial credit: 1.0 s now (as x264/x265 --vbv-init 1.0, SVT/libvpx/libaom --buf-initial-sz=1000), 0.6 s after T2 (then with --buffer-initial-ms 600) | our default allows 1.15 buffers and a whole buffer for a key (params.rs); the references are held to 1 buffer and 0.6 s | our controller re-codes to hold the bucket; the references plan against it and may still overshoot. Both are judged by the same replay. Our RC has no explicit initial-fullness setting: an engine task (response, owner question Q2) |
| `--param rate.first_key_lookahead_off=1` | the start-up lookahead (frame 1 read before frame 0 is coded) no longer sizes the first key | off | every reference runs with zero lookahead (--rc-lookahead 0, --lag-in-frames=0) | the CLI still reads frame 1 early (I/O only); measured effect of the cap: response B2 |
| `--param hold.enable=0` | frame hold (a frame that would not change the picture is not coded) | off until the all-skip mode exists, then that mode (owner question Q1) | the references run with frame skipping and dropping off (openh264 --frame-skip 0; libvpx/libaom/SVT without drop-frame); rate-control dropping (--frame-drop) is off by default for ours | measured hold frequency and cost: response B1 |
| `(adaptive coded resolution: default, on for AV1)` | AV1 codes at half size per dimension at very low rates (standard reference scaling, no key frame) | on (owner, 2026-11-23: an allowed coding tool in standard syntax) | each reference uses resize where its project's recommended real-time configuration does: libvpx's and libaom's real-time examples set it off (vpx_temporal_svc_encoder.c rc_resize_allowed = 0; svc_encoder_rtc.cc rc_resize_mode = 0), SVT's RTC default is off; scoring upscales any size-changed frame with one pinned filter for all (section 6) | measured: response Q3 (how often ours switches, its BD effect, and the references with dynamic resize on) |
| `--intra-period {KEYINT} --temporal-layers 1` | one key frame per clip; flat P | the shared key interval and structure | same as every reference (--keyint, --kf-max-dist, -k) | none |
| `--preset {PRESET}` | the rung | every shipped single-layer rung | the references are charted at several presets each | 35 rungs against 2-4 per reference: a front through few reference points is interpolation (review M10) |
| `(no thread flag)` | threads | our encoder is single-threaded | every reference runs one thread | none |
| `(DSP tier: runtime dispatch)` | SIMD tier | AVX-512 on the timing CPU, recorded; tiers are bit-exact (tools/ci/isa_identity.sh) | every reference uses its own best runtime dispatch on the same CPU (x265 --asm avx512, below) | none known |
| `--qp {QP}` | Fixed QP = no rate control, a fixed base QP; ours keeps its own frame-level cadence, key offset and block offsets (rate.constant_qp off) | the codec's base-QP table (section 4) | owner, 2026-11-23: every encoder keeps its own frame- and block-level QP behaviour in fixed-QP mode (x264/x265 --ipratio, SVT and the others as listed in their tables) | measured key-frame offsets per encoder: response M4 |

### x264-{preset}[~{tune}] (x264)

- Version: 0.165 (anchors build_anchors.sh, X264_COMMIT in tools/anchors/versions.env)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): -O3, LTO (x264 configure --enable-lto), PGO through x264's own CFLAGSPROF/LDFLAGSPROF hooks (gcc -fprofile-generate / -fprofile-use -fprofile-partial-training), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Measured on the earlier x86_64-opt build (its own fprofiled training): the plain build takes 1.051 / 1.058 / 1.014x the time (medium / veryfast / ultrafast; response M3)

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--tune zerolatency[,psnr|,ssim]` | low-delay settings (no B-frames, no lookahead, no mb-tree, sliced-threads off at 1 thread); the twins turn psycho-visual tuning to the metric | x264's own real-time tune (x264 --fullhelp: 'zerolatency'); twins as x264 documents for metric runs | the twin that suits each metric is charted (review M9: the rule per metric is fixed in the manifest) | --tune psnr disables AQ, which is not x264's best for VMAF/MS-SSIM: the default-tune family is charted beside it |
| `--bitrate --vbv-maxrate {KBPS} --vbv-bufsize {KBPS} --vbv-init {VBV_INIT}` | ABR inside a VBV: peak = target, 1 s buffer, decoder buffer {VBV_INIT} full at start | the shared bucket in the current phase (1.0, then 0.6) | same bucket as everyone; x264's default --vbv-init is 0.9 | measured: 0.9 -> 0.6 costs x264 medium 1.4 % BD-PSNR-YUV (response B3); 0.9 -> 1.0 not measured |
| `--bframes 0 --rc-lookahead 0 --no-scenecut --keyint/--min-keyint {KEYINT}` | flat P, no lookahead, no scene-cut keys, one key | the shared structure | same for all | none |
| `--threads 1` | one thread (also no lookahead thread) | the shared thread count | same for all | x264 is designed around threads (review M10): stated |
| `(SEI, post-processing)` | x264 writes a ~0.6 kB user-data SEI with its options; x264 0.165 has no switch to omit it (x264 --fullhelp) | every SEI NAL is stripped after the timed encode (nceval.streamstrip), the decoded frames checked identical, the bytes removed recorded | the same post-processing strips SEI and metadata from every encoder's stream, ours included. Ours runs with --param stream.encoder_info=0 (its encoder-information SEI/metadata, about 135 B per key since 117de821a, is charged by our rate control), as x265 runs --no-info. Asymmetry, stated: x264 cannot omit its SEI, so its rate control may spend bits on it that are then stripped; measured (response 2) 662 B median per stream, 0.8 % of the stream median, up to 15 % on the smallest streams | none |
| `--qp {QP}` | CQP: no rate control, fixed base QP; key frame at QP - 6 log2(ipratio 1.4) = about 3 QP finer; AQ and MB-tree are switched off by x264 itself in CQP | x264's own CQP mode | Fixed QP = each encoder's no-rate-control mode with its own frame and block QP behaviour (BP-3 section 4) | verified in x264 source at the pinned commit (encoder/encoder.c lines 951-966: i_aq_mode = 0, b_mb_tree = 0; qp_i = qp_p - 6*log2f(f_ip_factor)) and measured (key QP 29 at --qp 32, response M4). Ours keeps block offsets where x264 has none in this mode: stated |

### x265-{preset}[~{tune}] (x265)

- Version: 4.2 (X265_COMMIT)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): LTO (CMake CMAKE_INTERPROCEDURAL_OPTIMIZATION), PGO by gcc's generic -fprofile-generate / -fprofile-use -fprofile-partial-training (x265 documents no route), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Measured on the earlier LTO-only build: the plain build takes 1.017x the time (response M3); plain vs this PGO build not yet measured

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--tune psnr / --tune ssim at ultrafast and superfast` | x265's metric tunes | measured (30 frames, 600 kbps, superfast): the two tunes code byte-identical streams; x265 reports AQ strength 0.0 for --tune ssim at these presets. The first BP-3 run's BDs agree (ultrafast -4.77 % both, superfast -21.28 % both) | at these two presets the PSNR and SSIM twins are one encoder, shown once and labelled | none |
| `--tune zerolatency|psnr|ssim (+ --no-cutree with a metric tune)` | low delay; metric twins (x265 takes one tune, so --no-cutree restores the rest of zerolatency) | x265's own real-time tune | as x264 | as x264 |
| `--vbv-maxrate {KBPS} --vbv-bufsize {KBPS} --vbv-init {VBV_INIT}` | the shared bucket | as x264 | as x264 | measured: response B3 |
| `--frame-threads 1 --pools none --no-wpp` | one thread | the shared thread count | same for all | x265 is designed around WPP threads: stated |
| `--no-info` | drops x265's 1.5-2.4 kB user-data SEI | off | SEI is not counted for any encoder anyway; this removes it from the stream too | none |
| `{X265_ASM}: --asm avx512 on x86_64; nothing on aarch64` | x265's AVX-512 kernels (off by default even on AVX-512 CPUs); x265 refuses --asm avx512 on aarch64, where it picks its own NEON/SVE tier | on x86_64: on, the timing CPU has AVX-512 and ours uses it; on aarch64: x265's own dispatch (found by the Graviton build, decb36704) | every encoder runs its best tier (review M2); measured speed effect: response M2 | the AVX-512 kernels can code different bytes; the run's own stream is the one scored (single-run rule) |
| `--qp {QP}` | CQP: fixed base QP, key about 3 QP finer (ipratio); AQ, hevc-aq, AQ-motion and CU-tree switched off by x265 itself in CQP | x265's own CQP mode | as x264 | verified in x265 source at the pinned commit (source/encoder/encoder.cpp lines 4049-4056; ratecontrol.cpp 345-350) and measured (key QP 29 at --qp 32) |

### openh264-baseline[~cabac|~aq] (openh264-harness (tools/openh264-harness, SHA-256 in the manifest; the harness source is published))

- Version: openh264 v2.7.0 (OPENH264_COMMIT 1bca6231, tools/anchors/versions.env); harness commit 745b0166 (tools/openh264-harness), SHA-256 recorded in the manifest
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): libopenh264.a -O3 with gcc -flto=auto (archived with gcc-ar; the harness, -O2, links with -flto) and gcc's generic -fprofile-generate / -fprofile-use -fprofile-partial-training (its Makefile offers neither), trained through the harness, trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Plain vs PGO not yet measured Plain-vs-PGO speed not measurable: the plain harness predates --bitrate

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--usage camera-realtime --complexity medium|high --cabac 0|1` | openh264's real-time camera mode; CAVLC (baseline) or CABAC (~cabac twin) | openh264's own usage type for live camera; both entropy coders charted | the CABAC twin is about 17 % better (audit finding 3) and is the H.264-to-H.264 comparison | none |
| `--adaptive-quant 1 (the ~aq twin)` | openh264's adaptive quantisation (bEnableAdaptiveQuant) | measured on the first BP-3 run and on a 30-frame check at 600 kbps: the ~aq twin codes byte-identical streams to the baseline (same SHA-256), so openh264 applies no AQ in this mode | the twin is the same encoder: it is shown once, labelled 'AQ has no effect in openh264's camera real-time rate control' | why openh264 ignores the flag here is not traced |
| `--bitrate {KBPS}` | openh264's rate control | the shared rate | openh264 exposes no buffer size, initial level or peak: it is judged by the same replay | its buffer cannot be set to the shared bucket: stated; measured compliance: response B3 |
| `--frame-skip {SKIP}` | openh264's frame skipping | 0. No '+drop' row yet: the harness (tools/openh264-harness) exits when openh264 skips a frame ('every frame must be coded'), and its Annex B output carries no timestamps to place a skipped frame (task T16) | the main rows match every encoder | openh264's rate control is designed with skipping on, and its '+drop' row is missing until T16: stated beside openh264 wherever it is named |

### svtav1-m{PRESET} (SvtAv1EncApp)

- Version: v4.3.0 (SVTAV1_COMMIT)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): LTO (SVT_AV1_LTO, its default) + PGO by SVT's own route (SVT_AV1_PGO: PGOCompileGen / PGOCompileUse), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Measured on the earlier x86_64-opt build: the plain build takes 1.045 / 1.047x the time (M12 / M13)

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--rtc 1 --pred-struct 1 --hierarchical-levels 0` | SVT's real-time mode, low-delay P, flat | SVT-AV1's documented RTC configuration (Docs/Parameters.md --rtc) | SVT's flat P scores 3.5-4.5 % better than its default hierarchy here (audit finding 3) | none |
| `--rc 2 --tbr --buf-sz 1000 --buf-initial-sz {INIT_MS} --buf-optimal-sz 600` | CBR with the shared bucket | the shared bucket | same as all | SVT has no peak setting separate from the target: CBR drains at the target |
| `--lp 1` | one thread | shared | same for all | none |
| `--scd 0 --keyint {KEYINT}` | no scene-change keys; one key | shared | same for all | none |
| `--rc 0 --qp {QP}` | SVT's fixed base quantizer with its own default adaptation (--aq-mode at its default 2; SVT's own key and layer qindex assignment) | coordinator decision on review 3 C5: in Fixed QP every encoder keeps its own default block adaptation. SVT's help calls --rc 0 with AQ on 'CRF'; in --rtc mode its AQ is inactive: --qp 40 with and without --aq-mode 0 gives byte-identical streams at M12 and M8 (measured, 30 frames of a 720p clip; aom-inspect shows no delta-q in either) | Fixed QP = each encoder's no-rate-control mode with its own frame and block behaviour | key offset measured in response 2 (N3): key qindex 67 against 160 |

### libvpx-vp9-cpu{PRESET}[~ssim][+drop] (vpxenc)

- Version: v1.16.0 (LIBVPX_COMMIT)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): no LTO (its configure offers none), PGO by libvpx's own route (configure --use-profile after a -fprofile-generate build), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Measured on the earlier x86_64-opt build: the plain build takes 1.034 / 1.018x the time (rt 9 / 7)

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--rt --cpu-used --aq-mode=3 --noise-sensitivity=0 --static-thresh=1 --gf-cbr-boost=0 --frame-boost=0 --undershoot-pct=50 --overshoot-pct=50` | libvpx's real-time controls | as libvpx's own real-time example sets them (examples/vpx_temporal_svc_encoder.c, VP9 branch: AQ 3, denoiser off, static threshold 1, GF CBR boost 0, periodic boost 0, 50/50 under/overshoot) | the project's own recommended real-time configuration (review M5); measured against the example program: response M5 | every example setting, kept or dropped (examples/vpx_temporal_svc_encoder.c): KEPT with the example's value: undershoot/overshoot 50, buffer 1000 / initial and optimal levels (the shared bucket's), VP8E_SET_MAX_INTRA_BITRATE_PCT 1000 (lines 939-943), CPUUSED, AQ_MODE 3, GF_CBR_BOOST_PCT 0, FRAME_PERIODIC_BOOST 0, NOISE_SENSITIVITY off, STATIC_THRESHOLD 1, resize off (rc_resize_allowed 0); DEFAULT already: FRAME_PARALLEL_DECODING 0, TUNE_CONTENT 0, DISABLE_LOOPFILTER 0, DISABLE_OVERSHOOT_MAXQ_CBR 0, ROW_MT 0 at one thread; KEPT since BP-3.1 (coordinator decision 4: the example minus frame dropping): rc_min_quantizer 2 / rc_max_quantizer 52 (lines 811-813), with a labelled +drop row; DROPPED: rc_dropframe_thresh (frame dropping off for every encoder), POSTENCODE_DROP (a drop mechanism), TILE_COLUMNS (log2 of threads = 0 at one thread), SVC (one layer) |
| `--end-usage=cbr --target-bitrate --buf-sz=1000 --buf-initial-sz={INIT_MS} --buf-optimal-sz=600` | CBR with the shared bucket | the shared bucket in the current phase (the example uses 1000/600/600; the optimal level stays 600 ms, the rate controller's target level) | same as all | none |
| `--drop-frame={DROP} --resize-allowed=0` | frame dropping (buffer-level threshold, %), no dynamic resize | drop 0 on the main rows; 30 on the labelled '+drop' row: the threshold libvpx's own example test passes (libvpx v1.16.0 test/vpx_temporal_svc_encoder.sh:43 frame_drop_thresh=30, read as rc_dropframe_thresh by examples/vpx_temporal_svc_encoder.c:810); resize off | the main rows match every encoder; the '+drop' row is the configuration its authors ship, dropped frames shown as the previous picture and counted | ours holds the bucket by re-coding: its re-coded share and time are printed beside it |
| `--threads=1 --lag-in-frames=0 --passes=1` | one thread, no lookahead, one pass | shared | same for all | none |
| `(file reader)` | vpxenc reads the input with 4 KB stdio reads | as shipped | the CLI is the program a user runs | up to about 4 % of its time is input reading (study section 5): stated |
| `--end-usage=q --cq-level={QP}` | libvpx's own constant-quality mode: a base quantizer with its own key and golden-frame offsets, no bitrate target | libvpx's native fixed-quality mode (review 2, N3: BP-2's min = max pin removed its offsets) | Fixed QP = each encoder's no-rate-control mode with its own frame behaviour | key offset: measured in the BP-3 response (N3) |

### libaom-av1-cpu{PRESET}[~ssim][+drop] (svc_encoder_rtc (CBR: libaom's real-time example program) and aomenc (Fixed QP))

- Version: v3.15.3 (LIBAOM_COMMIT)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): LTO (CMake CMAKE_INTERPROCEDURAL_OPTIMIZATION), PGO by gcc's generic -fprofile-generate / -fprofile-use -fprofile-partial-training (libaom documents no route), one profile for svc_encoder_rtc (CBR) and aomenc (Fixed QP), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Measured on the earlier LTO-only aomenc: the plain build takes 1.031 / 1.028x the time (rt 10 / 8) Measured (BP-3.1, c8a.large, 3 clips x 5 rounds, the record's CBR command at the 800 rung): the PGO build takes 0.937x the plain build's time

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `(CBR) svc_encoder_rtc -sl 1 -tl 1 -lm 0 -sp {PRESET} -aq 1 -th 1 -k {KEYINT}` | libaom's own real-time example program, one spatial and one temporal layer (layering mode 0: LAST is the only reference) | review 3 C4 / coordinator decision 4: the libaom project's own real-time configuration is its example, used as it is except frame dropping. Its settings (examples/svc_encoder_rtc.cc lines 1907-1913, 2036-2085): min/max q 2/52, undershoot/overshoot 50, buffer 1000 ms with initial and optimal level 600 ms, CDEF on, warped/OBMC/global motion/order hint/TPL off, deltaq 0, cost updates every 3, CfL/smooth/angle-delta/filter intra off, default-tx-only intra, CDF update mode 1, loop-filter control 1, auto tiles, AQ 3, GF CBR boost 0, max intra rate 300 % | the program the libaom project ships as its real-time reference. The CLI with the same flags was measured 6-11 % slower (response 2, N6; the stream inspection attributes it to the CLI's wider reference set) | the example fixes its own bucket: initial and optimal level 600 ms, the final phase's value; in the interim phase (1000 ms for the others) it starts with less credit: stated. It is given the exact timebase (-t {FPS_DEN}/{FPS_NUM}), but its rate control uses the integer rate den/num (examples/svc_encoder_rtc.cc:1985: 29 for 30000/1001), so on NTSC clips it budgets about 3.4 % more bits per frame than the target; the replay uses the clip's true rate for every encoder, and the excess shows in its rate over target. Its -f frame count is refused with these arguments, so the box feeds it exactly N frames (box.py refuses an input of any other size). It has no --tune, so libaom has no SSIM twin in CBR (~ssim is Fixed QP only) |
| `--drop-frame={DROP}` | the example's frame dropping (buffer-level threshold, %) | 0 on the main rows; 30 on the labelled '+drop' row: the threshold libaom's own real-time SVC rate tests use (test/svc_datarate_test.cc:1376, cfg_.rc_dropframe_thresh = 30, in the reference tree at b2347b8); the example itself defaults to 0 (examples/svc_encoder_rtc.cc:407-408 sets it only from --drop-frame) | the main rows match every encoder (no drops); the '+drop' row is the configuration its authors ship, dropped frames shown as the previous picture and counted | ours holds the bucket by re-coding instead: its re-coded share and time are printed beside it |
| `(Fixed QP) aomenc --end-usage=q --cq-level={QP} with the example's real-time tool flags` | libaom's constant-quality mode with the real-time controls of the example (review 3 C4) | the example has no fixed-quality mode, so the CLI is used with the example's tool set: --enable-cdef=1 --enable-warped-motion=0 --enable-obmc=0 --enable-global-motion=0 --enable-order-hint=0 --enable-tpl-model=0 --deltaq-mode=0 --*-cost-upd-freq=3 --enable-cfl-intra=0 --enable-smooth-intra=0 --enable-angle-delta=0 --enable-filter-intra=0 --use-intra-default-tx-only=1 --cdf-update-mode=1 --loopfilter-control=1 --resize-mode=0 | the same tool set as the CBR rows | the CLI's reference set is wider than the example's (6-11 % slower in CBR): stated on the Fixed QP rows |
| `(file reader)` | aomenc reads with 4 KB stdio reads | as shipped | as libvpx | stated |
| `--end-usage=q --cq-level={QP}` | libaom's own constant-quality mode, as libvpx | libaom's native fixed-quality mode | as libvpx | key offset: measured in the BP-3 response (N3) |

### kvazaar-{PRESET} (kvazaar)

- Version: v2.3.2 (KVAZAAR_COMMIT 6040962b, tools/anchors/versions.env)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): LTO (CMake CMAKE_INTERPROCEDURAL_OPTIMIZATION), PGO by gcc's generic -fprofile-generate / -fprofile-use -fprofile-partial-training (Kvazaar documents no route), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Plain vs PGO not yet measured

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--preset ultrafast|superfast|veryfast` | Kvazaar's speed presets | its real-time range (coordinator, 2026-11-23: the real-time HEVC reference) | Kvazaar is a real-time HEVC encoder; its fast presets are its live-encoding settings | not yet measured in this procedure |
| `--gop 0 --period {KEYINT} --no-open-gop` | flat P (no GOP structure), one intra picture per clip | the shared structure | same as all | none |
| `--bitrate {KBPS}000` | Kvazaar's rate control (lambda domain); its unit is bits per second (kvazaar --help: 'N: Target N bits per second') | the shared rate. Until BP-3.1's pipe-clean run (2026-11-23) the record passed kbps, a target 1000x too low: every Kvazaar CBR point measured before then (response 2's N1 table, 75-100 % valid) undershot by construction and is void | Kvazaar has no VBV size, initial level or peak option: judged by the same replay, like openh264 | its buffer cannot be set to the shared bucket: stated |
| `--threads 0 --owf 0 --no-wpp --no-psnr --no-info` | no worker threads or frame parallelism; no wavefront substreams (as x265 --no-wpp); no PSNR computed inside the timed run (Kvazaar's --psnr is on by default); no information SEI | one thread, no in-encoder metric pass | same for all: no other encoder computes a metric while timed | none |
| `--qp {QP}` | Fixed base QP with Kvazaar's own frame/block behaviour | its defaults in CQP | owner rule: every encoder keeps its own frame/block QP behaviour | key offset not measured |

### vvenc-{PRESET} (vvencFFapp)

- Version: v1.14.0 (VVENC_COMMIT 9428ea86, tools/anchors/versions.env; the build the CTC run used)
- Build: x86_64: anchors/x86_64-opt-bp3 (built 2026-11-23 by tools/anchors/build_anchors.sh --opt on the build box, gcc 15.2; SHA-256s in its SHA256SUMS, flags in its build-flags.json): LTO (VVENC_ENABLE_LINK_TIME_OPT, its default), PGO by gcc's generic -fprofile-generate / -fprofile-use -fprofile-partial-training (VVenC documents no route), trained on the PGO training set eval/clipset/pgo_training_2026-11-23.json (NASA/NOAA, disjoint from every dataset, nceval.content_id) with this record's own commands, every family but the +drop rows, CBR 600 kbps and Fixed QP at the middle of the tool's CTC table (tools/anchors/pgo_train.py). Plain vs PGO not yet measured

| Flags | Controls | Value | Why fair | Remaining asymmetry |
|---|---|---|---|---|
| `--TicksPerSecond {VVENC_TICKS}` | VVenC's timing clock; it must be a multiple of the frame rate (vvencFFapp: 'TicksPerSecond must be a multiple of FrameRate/Framescale') | the largest multiple of the rate's numerator not above 27000000: 27000000 itself for NTSC (VVenC's own advice), and a valid clock for any rate num/den. Found by the first BP-3 Fixed QP run: VCD2 webcams at 17, 23 and 28 fps and Wikimedia uploads at 24.39, 29.089 and 29.833 fps were refused with the default | timing metadata only: the coded pictures are unchanged | none |
| `-c experimental/lowdelay_faster.cfg | lowdelay_fast.cfg` | VVenC's low-delay configuration at its fastest presets | VVenC's own low-delay configs (cfg/experimental/ in the v1.14.0 tree, as the CTC lens used: nceval.ctc.reference_encoders VVENC_CONFIG); the fastest two | the coordinator's VVC reference (2026-11-23); the same build as the AOM-CTC run | the low-delay configs are marked experimental in v1.14.0; low delay codes B slices (no P-only mode); VVenC has no real-time speed class: stated |
| `(coding order and references; evidence)` | whether the low-delay configs reorder pictures or reference future ones | verified on v1.14.0 streams, 2026-11-23: with lowdelay_faster and lowdelay_fast (cfg/experimental, PicReordering 0, GOPSize 8, every RPL entry a positive POC delta), at fixed QP and with single-pass rate control. The encoder's per-picture log (--Verbosity=6) shows coding order = display order (POC 0, 1, 2, ... for 24 of 24 pictures) and every L0/L1 entry a past picture (GPB: L1 = L0). Its temporal filter (MCTF, BIM) is set to past pictures only (MCTFFutureReference 0). Logs and configs: bench-method-records/vvenc-lowdelay/ | no picture reordering and no future reference, like every other encoder | none in the stream structure |
| `-c rc1p.cfg --LookAhead=1 --TargetBitrate {KBPS}000 --MaxBitrate {KBPS_X1500}` | VVenC's single-pass rate control: a VBR controller with a pre-analysis look-ahead (its log: 'VBR single-pass', 'LookAhead:1') | the shared rate (bits/s). VVenC refuses one-pass rate control without the look-ahead ('Look-ahead encoding must be used with one-pass rate control') | the only single-pass rate control VVenC offers. --MaxBitrate ('approximate maximum instantaneous bitrate', vvencFFapp --fullhelp) is set to 1.5x the target, the lowest VVenC accepts ('MaxBitrate must be at least 1.5*TargetBitrate', tested 2026-11-23); every other peak is the target. VVenC has no buffer size or initial level, so it is judged by the same replay | VVenC's CBR points have a rate-control look-ahead and no buffer model, an advantage to VVenC that no other encoder has (depth not measured): stated beside every VVC comparison. VVenC's fixed-QP view has none |
| `--Threads=1 --MaxParallelFrames=0` | one thread, no frame parallelism | one thread | same for all | VVenC is designed around threads: stated |
| `--IntraPeriod {KEYINT}` | one intra picture per clip | the shared structure; tested with GOPSize 8: v1.14.0 accepts 300 (its log: 'Intra period (keyframe): 300'), as it does 296 and 304, and codes one intra picture (bench-method-records/vvenc-lowdelay) | same as all | none |

## 18. Tasks before the first BP-3 run

| # | Task | Owner | Done when |
|---|---|---|---|
| T1 | **All-skip on hold** (engine): when hold would not send a frame, code a conformant all-skip inter frame instead. That is P_Skip macroblocks / `mb_skip_run` (H.264 §7.3.4), skip CUs (HEVC §7.3.8.5, VVC), skip blocks (AV1 §5.11.5, AV2) and skipped blocks (VP9), referencing the last coded picture. A param `hold.code_skip` (default 0); BP-2 sets it to 1. The frame's analysis is skipped as hold does now, a decision each encoder makes cheaply, and stated. | engine agent (assigned) | every codec decodes 150/150 frames with holds firing; the bytes per skip frame are recorded; landing conformance passes |
| T2 | **Initial fullness** (engine): `--buffer-initial-ms` (decoder buffer at start) for our rate control, replacing `rate.key_cap_buffer` as the BP-2 setting for "F" | engine | the replay at F = 600 ms shows no over-buffer point caused by the start |
| T3 | **Information SEI / metadata** (engine, owner request): ours writes encoder name, version and settings. H.264/HEVC/VVC: user_data_unregistered SEI with a fixed UUID. AV1/AV2: a metadata OBU of type ITU-T T.35 or unregistered. VP9: none. Benchmarks strip it like everyone's | engine | streams decode identically with and without it; `nceval.streamstrip` removes it |
| T4 | **Reference PGO** for x265, libaom, openh264 and Kvazaar (an x86_64-opt Kvazaar build too) (generic gcc `-fprofile-generate/-use` on the chart's commands), and x264 retrained on the chart's commands. Built once per version and target, kept with logs and hashes | anchors | **built 2026-11-23** (x86_64): `anchors/x86_64-opt-bp3` holds every reference with LTO + PGO trained on the T5 set with the record's commands (`tools/anchors/pgo_train.py`), SHA256SUMS, build-flags.json and logs; plain-vs-PGO speed not yet measured |
| T5 | **PGO training set** moved to sequences in no CTC class and no dataset's collection, for ours and every reference; V3 passes | release | **done 2026-11-23**: `eval/clipset/pgo_training_2026-11-23.json` (NASA, NOAA); `test_pgo_training_set_is_disjoint_from_every_dataset` finds no shared content, source or collection |
| T6 | **Redraw and seal: done** (`heldout_2026-11-23b`, 97 clips, sealed-log entries 2 and 2a). No unused pan collection exists. Per-class results only for classes with at least 8 clips; pan (1), lowlight (11) and drone (13) are stated as thin | done | - |
| T7 | **Source-pipeline bias**: a few pristine CTC sequences coded directly and through `build_pool.py`; compare the encoders' BD | measurement | the number is in the response doc |
| T8 | **Canary limits**: false-refusal rate on the pipe-clean run | measurement | limits confirmed or widened |
| T9 | **Reference coverage** (decided): pin and build Kvazaar v2.3.2 and VVenC v1.14.0 with PGO into the reference store; time and pipe-clean their record commands. uvg266 only once a pinned build exists | anchors | both in the store with hashes; their commands pass the pipe-clean |
| T10 | **tools/bench scripts**: `plan.py` exists (commands from the record, sealed exclusions refused); encode (box), score and report remain, every check of section 10 enforced | bench | pipe-clean run passes |
| T11 | **Upscaler sensitivity:** our AV1 adaptive-resolution gain, and the references' resize, scored with bilinear (pinned), bicubic and Lanczos | measurement | the table is in the response |
| T12 | **Screens' rate scaling:** `eval/nceval/cbr.clip_targets` to pixels^0.75 x (fps/30)^0.5, the BP-3 rule, so tuning and results use the same rates; re-baseline the screen caches (points are keyed by rate) | eval | screens and BP-3 plan give equal targets |
| T13 | **VVenC is charted in Fixed QP only** (coordinator, 2026-11-23) unless its RC look-ahead latency is measured as negligible | measurement | latency measured |
| T14 | **libaom CLI against example speed:** closed for CBR (libaom runs its example program, BP-3.1); the CLI's 9-14 % gap is not attributed (reference-limiting flags do not close it) and is stated on libaom's Fixed QP rows | - | done |
| T15 | **c6a harness on the encoder's SMT sibling: done.** +7.6 % (4-12 % by encoder) on c6a.large: c6a.xlarge with the sibling idle, enforced by `box.py` | - | done |
| T16 | **openh264 `+drop` row:** the harness to write skipped frames' timestamps (or a frame map) instead of exiting, and score.py to place them | eval | the row is charted |

## Appendix A. Every angle, decided

Each row gives the decision, why, the measured effect (study section, or "not measured") and
the check that enforces it (section 10).

| # | Angle | Decision | Why / measured effect | Enforced by |
|---|---|---|---|---|
| 1 | What is timed | Whole encoder process, start to exit: user+sys CPU from `wait4`; wall beside it. The same for every encoder | Process start 0.7-1.5 ms. Our non-frame time 0.3-1.4 %. The intercept is key-frame work, content- and rate-dependent, so not subtractable (§4) | box runner records it; V7 |
| 2 | Input path | Raw I420 on tmpfs, decompressed on the box, 100 % resident before each encode | Cold input adds up to 1.3 s wall and +12 % CPU (x264 ultrafast). tmpfs = page cache within noise. Read cost from RAM 0.3-4.3 % of CPU, stated (§5) | V4, V5 |
| 3 | Single thread | The flags of §2 for each encoder; unpinned audit per family; thread count / CPU <= wall per encode | Not measured: the audit runs in the plan stage | V8 |
| 4 | Frequency, turbo, throttling, steal | Recorded per encode (MHz every 100 ms, steal jiffies); refuse steal > 0.5 % or MHz < 95 % of the canary median | Steal at most 0.07 %. A single busy core ran at 4.52-4.54 GHz on c8a. Under-load frequency not separated (§2) | V7 |
| 5 | Neighbours, SMT, cache, packing | One encode per c8a.large (no SMT) on vCPU 1; no packing | Packing +6.8 % (1/4) to +81 % (full), fast encoders hurt most. SMT siblings +66 %. Five boxes within -0.5 to +0.9 % (§2, §3) | plan (one slot per box), V6 |
| 6 | Warm-up, order | Seeded random order and random box per encode; canaries first warm the box | Rotated rounds showed no order effect beyond the 0.6-0.9 % noise (§3) | plan |
| 7 | Timer and precision | CPU time (rusage, μs resolution); one run per encode | Single-run sd 0.57-0.94 %. An encoder's aggregate over hundreds of encodes is under 0.1 % (§3) | report gives intervals |
| 8 | ISA dispatch | Our tiers bit-exact (checked); the timed tier is what the CPU offers for every encoder, recorded | 387/387 x 2 identical at 0d9f32bc. No machine or tier dependence on 7 configs (§8) | V12, provenance |
| 9 | Builds | Ours: release LTO (+PGO at a release), one build per run, by SHA-256. References: pinned `build_anchors.sh` builds. PGO training disjoint from every dataset | The 2026-11-23 mismatch was a mixed-build record (§8). PGO effect 1-4 % (BOLT trial) | V2, V3 |
| 10 | Source frames | Pinned ffmpeg 8.0.1 decode, no scaling or cropping, 4:2:0 8-bit (10-bit A2 converted once, without dither), the clip's own frame rate, frames hashed | ffmpeg 7.1.1 and 8.0.1 decode 3 of 38 VC-1K clips differently (PROCEDURES) | V4 |
| 11 | Metrics on a standard decoder's output | Every stream decoded by the codec's first standard decoder. Ours also cross-decoded by the second decoder and ours. libvmaf 3.2.1 with the model hash; PSNR-YUV 6:1:1, 60 dB cap | Audit finding 7 (self-reported PSNR) is removed | V9, V10 |
| 12 | Frame alignment, drops | No encoder skips or drops; ours codes held frames as all-skip frames (T1); decoded frame count = input for all | Hold frequency: response B1 | V9 |
| 13 | Bits | SEI and metadata stripped from every stream after the timed encode (verified); elementary bytes; one bucket replay with the same initial credit for all; over-buffer points excluded for all | SEI share and buffer asymmetry: response B3, B4 | V15, V19 |
| 14 | Encoder configs | The fairness record: every flag with what, why, fairness and remaining asymmetry; one bucket (1 s, 600 ms initial, peak = target), one thread, no lookahead (ours' start-up lookahead off), each project's own real-time tools (libaom/libvpx example flags) | libaom 1.8x faster with its own RT flags: response M5 | V18 |
| 15 | Fixed QP | A fixed base QP from the CTC table; each encoder keeps its own frame/block QP behaviour (decision 5), recorded per encoder | Key offsets: response M4 | V1, V18 |
| 16 | Datasets | Manifests frozen and sealed, a written selection rule, source-bitrate rule, licences recorded, disjoint from tuning and PGO | OldTownCross collision found (§3) | V3, V4 |
| 17 | Ladders, monotonicity, overlap | Fixed before the run; low rungs on every clip; at least 4 points; monotone; overlap only | - | V14 |
| 18 | Statistics | Per-clip BD (log ratio), equal weight per clip, unstratified bootstrap 95 % (cluster bootstrap by source as sensitivity), Holm over the pre-declared claims, no outlier removal | - | V20 |
| 19 | Determinism | The same stream on every machine and run, hash-checked (2 % sample re-run on other boxes; every machine series) | 8,046 encodes identical across 7 configs (§1) | V11 |
| 20 | Provenance | §11, per point | - | V16 |
| 21 | Pre-registration | Versioned procedure, frozen manifest, no manual steps; different versions refuse to compare | - | V1, report |
| 22 | Costs | Measured per encode and per box; §15 | §10 of the study | `bench.py status` prints the spend |
| 23 | Mixed builds per family (added) | Exactly one binary per run for our families | It caused the "Zen 4" stream mismatch (§8) | V2 |
| 24 | Spot reclaims during timing (added) | Timing on demand; scoring on spot | c8a spot: no capacity in 3 regions (§9) | fleet |
| 25 | Concatenated clips (added) | Never | 0-2 % speed gain; bits per clip change by -14 to +10 % in CBR (§6) | plan |
| 26 | Clip length vs key frame (added) | 150 frames with one key frame, stated | The key frame is 2-12x a P frame for ours at medium (§4) | stated with results |
