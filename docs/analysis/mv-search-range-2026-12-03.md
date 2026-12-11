# How far the analysis motion search needs to reach, 2026-12-03

Owner (2026-12-03): "please have your 'offline model' collect stats on required MV search
range; the bigger picture will be to improve the analysis code". This note is evidence for that
redesign (a static check first, a dense search around smooth motion, the wide search cut). It
collects and tabulates. It designs nothing.

## Method

Tool: `tools/dev/mv_range.py` (test `eval/tests/test_mv_range.py`), tables
`tools/dev/mv_range_report.py`.

- **Clips:** every clip of the graded dev pool that the adoption draw can take, 162 clips in
  142 families, none sealed or held out (`fit_gate.clip_entries`, the whole graded dev pool). Frames are subsampled.
  Clips are not.
- **Encodes (`record`, build box, 1 min):** H.264 medium (the shared analysis at its default
  search), the benchmark's CBR command at rung 800's ladder rate, the preset's own layers, the
  first 30 frames. The reconstruction is kept, with the label dump. Per macroblock of every
  inter frame, the dump has:
  - the analysis superblock's search path: static bypass, one position, window at zero or
    hierarchical, i.e. which zero-vector gate (1.0 / 1.33 / 2.0 per pixel) fired;
  - the gated zero-vector SAD per pixel;
  - the quarter-level window's centre (zero, last frame's vector or camera);
  - the quarter-level vector, and the HME vector after the half level;
  - the camera model's vector at the superblock;
  - the 16x16 field's vector and SAD;
  - the coded vector;
  - each frame's temporal layer and reference distance.

  The new label columns are exact: streams are unchanged (`sb/analysis_search`,
  `sb/gated_per_sample`, `frame/reference_distance`; `nc_analysis::motion::HmeTrace`).
- **Oracle (`oracle`, this PC's GPU, about 1.5 h):** every 4th inter frame (7 a clip,
  1,134 frames) is searched exhaustively over whole samples against the reference's
  reconstruction (what the analysis searches against). The window is +-128 x +-64 luma per
  frame of reference distance, with edges replicated. Kept per 16x16 block:
  - the best vector and SAD;
  - the SAD of each free candidate: zero; last frame's 16x16 vector, scaled to this distance;
    the camera model (last frame's); the left, top and top-right neighbours' vectors and
    their median; and today's vector;
  - the best SAD within radius r of each candidate (0, 1, 2, 4, ... 128; the larger of the two
    directions).

  Per 64x64 superblock: the best single vector and SAD, and the SAD at today's HME vector.
- **Terms:** a window is *enough* for a block when its best SAD is within 2 % (and 16) of the
  oracle's. The *reach needed* from an origin is the oracle vector's distance from it, counted
  as 0 where the origin is already enough. Without that rule, a far vector that beats the
  origin by a sample of noise would count as motion. The *best free predictor* is the free
  candidate (today's excluded) with the lowest SAD.
- **Limits:** SAD only (no bits). It is whole-sample, with one codec's reconstruction at one
  rate and 30 frames. A candidate or today's vector past the oracle window is left out (0.2 %
  of one pan clip's blocks).

## Results

162 clips, 1,134 frames, 3.45 M 16x16 blocks. The full tables are below: pooled, per reference
distance and per content class, per direction. They come from
`python3 tools/dev/mv_range.py report <records> --json`. Kept:
`~/nanocodec-data/scratch/skip-analysis/mv-range.{md,json}`.

Column guide for the table:
- *today*: the analysis' 16x16 vector.
- *radius needed*: around the best free predictor, until within 2 % of the oracle's SAD
  (cumulative %).
- *SAD over oracle*: the best SAD within radius r of the best free predictor, as % over the
  oracle's total.
- *static check*: gated zero-vector SAD per pixel under 1. *neighbours agree*: left, top and
  top-right within a sample. For each, *cover* is its share of blocks and *precision* is the
  share of those where radius 2 is enough.

| group | blocks | today SAD over oracle % | today misses % | radius needed <=0 / <=2 / <=8 / <=32 / >32 (%) | SAD over oracle at r 0 / 2 / 8 / 32 | hierarchical % | r<=2 enough among hierarchical % | static check cover / precision | neighbours agree cover / precision |
|---|--:|--:|--:|---|---|--:|--:|---|---|
| pooled | 3452036 | +14.7 | 45.7 | 49 / 64 / 73 / 85 / 15 | +17.8 / +11.2 / +7.6 / +3.8 | 82 | 61 | 28 / 80 | 49 / 86 |
| distance 1 | 2455400 | +11.3 | 39.7 | 57 / 71 / 79 / 90 / 10 | +12.6 / +7.4 / +4.6 / +1.8 | 77 | 68 | 38 / 81 | 57 / 86 |
| distance 2 | 79788 | +8.8 | 51.7 | 40 / 58 / 68 / 83 / 17 | +11.5 / +6.6 / +4.5 / +2.1 | 97 | 59 | 8 / 28 | 34 / 83 |
| distance 4 | 916848 | +22.5 | 61.1 | 30 / 48 / 58 / 70 / 30 | +29.5 / +19.8 / +14.3 / +8.2 | 96 | 48 | 5 / 54 | 27 / 81 |
| bodycam | 185220 | +28.1 | 63.5 | 27 / 45 / 58 / 76 / 24 | +39.6 / +24.9 / +16.1 / +6.8 | 86 | 38 | 17 / 78 | 23 / 80 |
| crowd | 573377 | +11.1 | 38.6 | 55 / 71 / 79 / 88 / 12 | +15.2 / +9.2 / +6.2 / +3.3 | 86 | 70 | 23 / 80 | 54 / 89 |
| drone | 157080 | +2.1 | 16.9 | 84 / 91 / 95 / 98 / 2 | +2.5 / +1.2 / +0.6 / +0.2 | 59 | 92 | 76 / 91 | 86 / 93 |
| lowlight | 284620 | +23.3 | 47.5 | 49 / 63 / 72 / 84 / 16 | +28.6 / +18.7 / +12.7 / +6.6 | 73 | 55 | 42 / 79 | 48 / 85 |
| pan | 682780 | +17.9 | 51.7 | 44 / 60 / 69 / 82 / 18 | +17.3 / +10.0 / +6.5 / +2.9 | 83 | 60 | 23 / 66 | 49 / 76 |
| static | 600026 | +3.3 | 25.0 | 74 / 84 / 90 / 96 / 4 | +3.9 / +2.0 / +1.2 / +0.5 | 68 | 86 | 52 / 86 | 76 / 90 |
| texture | 117908 | +24.6 | 69.1 | 26 / 38 / 43 / 53 / 47 | +31.1 / +22.6 / +16.7 / +9.1 | 93 | 33 | 12 / 93 | 24 / 85 |
| videocall | 756000 | +18.0 | 61.8 | 29 / 48 / 60 / 78 / 22 | +23.1 / +15.0 / +10.3 / +5.3 | 98 | 47 | 6 / 48 | 23 / 82 |
| (no class in the pool) | 95025 | +3.3 | 25.2 | 73 / 84 / 90 / 97 / 3 | +4.3 / +1.8 / +1.0 / +0.3 | 72 | 86 | 53 / 82 | 71 / 89 |

64x64 superblocks (209,335): the HME vector's SAD is +9.6 % over the oracle's best single
vector, and it is enough on 53.6 % of superblocks.

What the numbers say (measured, not designed on):
- At reference distance 1 (71 % of the blocks), radius 2 around the best free predictor is
  enough on 71 % of blocks. It is within 7.4 % of the oracle's total SAD, against today's
  +11.3 %. Radius 8 gives +4.6 % and radius 32 gives +1.8 %.
- 77 % of distance-1 blocks take the hierarchical search. On 68 % of those, radius 2 around a
  free predictor is enough.
- Neighbour agreement predicts "radius 2 is enough" better than the static zero check:
  - at distance 1, agreement covers 57 % of blocks at 86 % precision;
  - the static check covers 38 % at 81 %;
  - on video calls and pans, the static check's precision is 48-66 %.
- Frames at reference distance 4 (27 % of the blocks: H.264 medium's shipped structure on
  these clips) are where today is furthest from the oracle (+22.5 %, misses 61 %). Their
  window is +-512 x +-256, and part of the oracle's gain there is noise matches (next caveat).
- Caveats:
  - The SAD-only oracle finds far matches on texture and noise that bits would not pay for:
    texture needs radius > 32 on 47 % of blocks.
  - "Enough" (2 %, 16 SAD) is a threshold, not an RD decision.
  - The class "(no class)" is 4 pool clips without a `content_class`.
