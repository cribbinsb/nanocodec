# Key-frame size against the reference encoders (2026-11-29)

**Question (owner).** Are our I frames, the first key and the periodic keys, much larger than
the reference encoders' keys? Large keys cost latency, cause buffer spikes and weaken error
resilience.

**Scope.** Offline only: no new encodes and no AWS. The per-frame bytes come from the BP-4
benchmark and history runs already stored (`frame_bytes`, the series `report.py` replays for
the buffer). This fills the one gap in the 11-24..11-28 key work: comparing sizes with the
references at the same clip and rate. The size and quality findings from that work still hold
and are cited, not re-measured:
- `first-key-summary-2026-11-25.md` / `first-key-2026-11-25.md`: a smaller first key costs
  +3..+7 % J;
- `periodic-key-cap-study-2026-11-27.md`: the cap binds only where the key is inherited;
- `av1-key-intra-2026-11-28.md`: AV1 key efficiency at equal quality against SVT-AV1 v4.3.

## Answer

- **The first key is "vastly larger" in H.264, HEVC and AV1, and in VVC and AV2 (against
  proxies).**
  - Against the typical reference (x264, x265, SVT-AV1), our first key is 2.7-4.0x at the same
    clip and rate (medians, 0.9.0).
  - Measured in its own stream's mean inter frame, our first key is 10-14 inter frames (VP9
    13-17). x264 uses 3.0-3.4 (ultrafast 4.6), x265 2.1-2.4, SVT-AV1 2.4-2.7 (M11 4.0) and
    libaom 2.1-2.3.
  - **VP9 is not larger:** 0.88-1.21x libvpx, whose keys are large too (6.7-7.1 inter frames).
  - **H.264 and HEVC are the same size as the large-key references:** openh264 0.75-0.80x,
    kvazaar 0.65-0.70x (the ref-max column).
- **The p90 is beyond every reference in AV1, AV2 and VP9.**
  - AV1 p90 is 5.3-6.6x the reference median. The highest reference p90 is 3.6x (SVT-AV1 M11)
    and libaom's is 2.2x.
  - AV2 is 4.3-5.9x against the AV1 references.
  - VP9 is 1.7-2.6x, where libvpx is 1.0-1.05x.
  - H.264 (3.4-3.7x) and HEVC (4.0-4.5x) are beyond x264 and x265 (≤ 1.8x and ≤ 1.0x), but
    within openh264 (7.9x) and kvazaar (8.9x).
- **Periodic keys (0.9.0) are in line in H.264, HEVC and VVC, but not in AV1, AV2 and VP9.**
  - H.264 is 1.0-1.1x x264 and HEVC 0.83-0.89x x265: the stillness-adaptive cap,
    e0b983f17, 11-27, did this.
  - AV1 is 3.4-3.8x SVT/libaom, AV2 3.2-3.8x and VP9 2.1-2.3x libvpx. Their p90 (4.5-6.0x, and
    3.2x for VP9) is beyond every reference.
- **Buffer.**
  - **Worst case:** ours never exceeds 1.01 buffers (the strict CBR buffer). Every reference
    except x264 and x265 overshoots: SVT-AV1 up to 1.2-1.4 buffers; libaom, libvpx and openh264
    up to 5-13 buffers.
  - **Typical case:** our first key fills 0.67-0.90 of the 1 s buffer in its first second
    (median, 0.9.0 clips), against 0.10-0.15 for x264, x265 and SVT-AV1. **That is 0.5-0.8 s of
    extra first-frame latency at the target rate.**
- **0.9.0 against 11-25:** the first key shrank by about a third between 11-25 and 11-26 (R2
  first-key refinement, e16600efe, 11-26). Periodic keys shrank in H.264, HEVC, VVC, AV1 faster
  and fast, and AV2 fast between 11-26 and 0.9.0 (the stillness-adaptive cap). The first key
  is still about 3x the typical reference.

## Data and method

- **References.** Stored CBR runs (`~/nanocodec-data/bench/bp4-{ours,vc1k,aomctc}-refs-*`).
  The c8i (x86) streams are used, with c8g filling the gaps. About 25 % of reference streams
  differ between the two architectures (x264); the ratios move by at most 0.03. 907 first-key points per family:
  603 of 150 frames, 136 of 130 frames and 168 of 600 frames.
  - The 600-frame streams have periodic keys at 150, 300 and 450 (key interval 150 in every
    family).
  - `+drop` and the x264 `~psnr` / `~ssim` tunes are left out: `+drop` streams have zero-byte
    slots.
  - The benchmark has **no VVenC or AVM CBR runs** (VVenC appeared only in the Fixed QP
    comparison, removed 11-25). VVC is therefore compared with the HEVC references and AV2 with
    the AV1 references, as proxies for "a normal key at this rate". Read their ratios that way.
- **Ours.**
  - **0.9.0:** history day 2026-11-28, `bp4-fasthist-2026-11-28-c8i`. 118 first keys per
    preset; 48 streams of 600 frames give 144 periodic keys.
  - **11-25:** `bp4-fasthist-c8i`, family `~2026-11-25`.
  - **"11-26 rec":** the BP-4 record itself, `bp4-{ours,vc1k,aomctc}-ours`, encoded 11-26, 907
    points per preset like the references.
  - **Key interval 600:** the `~k600` families. No reference was run at key interval 600, so
    these give key/P only.
- **Measures, per stream.**
  - key bytes at frame 0 and at 150/300/450;
  - P = the mean of every non-key frame (our hold frames are included, as they are in the
    stream's rate);
  - key ÷ ref = our key over the reference key at the same clip, rate and length.
- **Reference group per codec, and what "ref-med" means.**
  - H.264: x264 ultrafast..medium and openh264 (CAVLC and CABAC).
  - HEVC: x265 ultrafast..medium and kvazaar (ultrafast..veryfast).
  - AV1: SVT-AV1 M8..M13 and libaom cpu8/cpu10.
  - VP9: libvpx cpu7/cpu9.
  - **ref-med** is the median of the group at that point. In practice that is x264, x265 or
    SVT-AV1, because they make up most of each group.
  - **ref-max** is the group's largest key at that point (openh264, kvazaar, libaom or SVT
    M11).
- **Scene cuts.** x264 and openh264 move the IDR to scene cuts. A reference periodic sample
  whose frame at the grid position is below 2x its P mean is dropped (about 19 % of x264's,
  13 % of openh264's). x265 (`--no-scenecut`), SVT-AV1 (`--scd 0`), libaom, libvpx and kvazaar
  key exactly on the grid; their `structure` probe counts 4 keys.
- **Buffer.** `report.replay` at the target rate with a 1 s buffer starting empty
  (the benchmark's `INIT_MS` 1000). "Fill" is the highest level in the second after the key, in
  buffers; "worst" is its maximum over points.
- **Scripts.** `~/nanocodec-data/scratch/key-size-vs-refs/` (`extract.py` → `frames.json`,
  `analyze.py` → `tables.md`, `devscreen.py`). This is scratch and not kept; `tables.md` holds
  every table in full. Run time was about 30 s on the PC.

## 1. Headline: 0.9.0 (history day 2026-11-28), key interval 150

Medians and p90 over points. "first÷ref" is our first key over the codec's reference median
at the same clip and rate.

| codec | preset | first/P med | p90 | first÷ref med | p90 | first÷ref-max med | per/P med | per÷ref med | p90 | fill after first key med |
|---|---|---|---|---|---|---|---|---|---|---|
| H.264 | veryfast | 11.6 | 15.1 | 2.96 | 3.66 | 0.77 | 11.0 | 1.02 | 1.66 | 0.47 |
| H.264 | faster | 11.5 | 15.7 | 2.91 | 3.69 | 0.80 | 11.2 | 1.00 | 1.62 | 0.72 |
| H.264 | fast | 11.5 | 15.7 | 2.91 | 3.69 | 0.80 | 11.2 | 1.02 | 1.60 | 0.73 |
| H.264 | medium | 11.5 | 15.7 | 2.91 | 3.69 | 0.80 | 11.4 | 1.08 | 1.68 | 0.69 |
| H.264 | slow | 10.7 | 14.5 | 2.72 | 3.36 | 0.75 | 11.6 | 1.01 | 1.63 | 0.69 |
| H.264 | slower | 10.8 | 14.7 | 2.72 | 3.36 | 0.75 | 11.6 | 1.00 | 1.63 | 0.67 |
| HEVC | faster | 10.7 | 13.3 | 3.03 | 4.01 | 0.68 | 10.7 | 0.83 | 2.17 | 0.67 |
| HEVC | fast | 10.4 | 13.9 | 2.87 | 4.05 | 0.65 | 10.4 | 0.86 | 2.01 | 0.65 |
| HEVC | medium | 11.3 | 15.7 | 3.17 | 4.53 | 0.70 | 10.6 | 0.87 | 1.92 | 0.76 |
| HEVC | slow | 10.6 | 14.5 | 3.00 | 4.05 | 0.67 | 10.7 | 0.87 | 2.17 | 0.72 |
| HEVC | slower | 10.4 | 14.3 | 2.97 | 4.00 | 0.65 | 10.8 | 0.89 | 2.16 | 0.75 |
| HEVC | veryslow | 10.4 | 14.4 | 2.97 | 4.02 | 0.66 | 10.8 | 0.88 | 2.27 | 0.71 |
| AV1 | veryfast | 13.4 | 18.7 | **3.97** | **6.42** | 1.66 | 9.0 | **2.96** | 4.50 | 0.82 |
| AV1 | faster | 13.8 | 19.2 | **3.99** | **6.57** | 1.69 | 12.0 | **3.77** | 5.55 | 0.83 |
| AV1 | fast | 13.9 | 19.2 | **3.98** | **6.56** | 1.68 | 12.0 | **3.80** | 5.55 | 0.87 |
| AV1 | medium | 12.0 | 17.0 | **3.52** | **5.76** | 1.46 | 11.4 | **3.68** | 5.78 | 0.85 |
| AV1 | slow | 11.7 | 17.3 | **3.42** | **5.47** | 1.39 | 11.8 | **3.75** | 5.80 | 0.83 |
| AV1 | slower | 11.5 | 17.1 | **3.37** | **5.34** | 1.37 | 11.7 | **3.77** | 5.62 | 0.82 |
| VP9 | veryfast | 17.4 | 21.9 | 1.21 | 2.60 | 1.16 | 11.1 | **2.21** | 3.21 | 0.69 |
| VP9 | faster | 14.5 | 20.1 | 0.99 | 1.95 | 0.97 | 10.7 | **2.16** | 3.16 | 0.66 |
| VP9 | fast | 13.9 | 19.5 | 0.95 | 1.86 | 0.93 | 10.8 | **2.10** | 3.22 | 0.90 |
| VP9 | medium | 13.4 | 19.0 | 0.92 | 1.80 | 0.90 | 11.2 | **2.25** | 3.26 | 0.89 |
| VP9 | slow | 13.0 | 18.3 | 0.90 | 1.73 | 0.88 | 11.4 | **2.26** | 3.25 | 0.89 |
| VP9 | slower | 12.7 | 18.0 | 0.88 | 1.68 | 0.87 | 11.4 | **2.27** | 3.23 | 0.88 |
| VVC* | faster | 10.7 | 15.3 | 3.07 | 4.21 | 0.67 | 10.0 | 0.85 | 2.17 | 0.75 |
| VVC* | fast | 10.7 | 15.6 | 3.10 | 4.22 | 0.67 | 10.7 | 0.89 | 2.36 | 0.78 |
| VVC* | medium | 10.6 | 15.5 | 3.01 | 4.16 | 0.65 | 10.8 | 0.90 | 2.25 | 0.75 |
| VVC* | slow | 10.4 | 15.0 | 2.98 | 4.13 | 0.65 | 10.2 | 0.85 | 2.01 | 0.73 |
| VVC* | slower | 9.7 | 14.6 | 2.78 | 3.81 | 0.61 | 10.7 | 0.92 | 2.27 | 0.74 |
| VVC* | veryslow | 9.8 | 14.7 | 2.78 | 3.79 | 0.61 | 10.7 | 0.92 | 2.26 | 0.73 |
| AV2* | faster | 12.1 | 16.1 | 3.56 | 5.75 | 1.52 | 9.7 | 3.22 | 5.38 | 0.79 |
| AV2* | fast | 12.0 | 16.5 | 3.51 | 5.88 | 1.46 | 11.4 | 3.76 | 5.40 | 0.77 |
| AV2* | medium | 10.3 | 14.0 | 2.98 | 4.48 | 1.26 | 11.2 | 3.67 | 5.98 | 0.80 |
| AV2* | slow | 10.0 | 13.6 | 2.89 | 4.36 | 1.19 | 11.3 | 3.72 | 5.70 | 0.80 |
| AV2* | slower | 9.8 | 13.5 | 2.87 | 4.28 | 1.17 | 11.3 | 3.68 | 6.02 | 0.80 |

\* VVC against the HEVC references and AV2 against the AV1 references (proxies; see Data).
Bold: the cells that break a reference envelope (section 3).

**Worst-case buffer level over all points.** In every row, after the first key and after
periodic keys: 0.90-1.01 buffers.

## 2. The references, same points (key interval 150)

| reference | first/P med | p90 | first÷group med | p90 | per/P med | per÷group med | p90 | fill after first key med | worst | fill after periodic med | worst |
|---|---|---|---|---|---|---|---|---|---|---|---|
| x264 ultrafast | 4.55 | 8.17 | 1.47 | 1.81 | 8.8 | 1.00 | 1.23 | 0.15 | 0.71 | 0.62 | 0.87 |
| x264 superfast..medium | 3.03-3.42 | 4.5-5.3 | 0.93-1.04 | 0.97-1.09 | 10.0-11.1 | 0.99-1.02 | 1.04-1.12 | 0.10-0.11 | 0.60-2.43 | 0.51-0.57 | 0.82-1.93 |
| openh264 (CAVLC / CABAC) | 9.65 / 8.84 | 28.9 / 28.3 | 3.09 / 2.70 | 7.86 / 7.15 | 9.6 / 8.4 | 1.01 / 0.94 | 2.15 / 1.96 | 0.36 / 0.30 | 8.25 / 5.92 | 0.34 / 0.29 | 13.1 / 6.8 |
| x265 ultrafast..medium | 2.11-2.39 | 4.57-4.59 | 0.89-1.00 | 1.00-1.01 | 8.3-9.0 | 0.96-1.00 | 1.00-1.11 | 0.10-0.11 | 0.51-1.15 | 0.60-0.63 | 0.88-0.98 |
| kvazaar ultrafast..veryfast | 8.16-8.39 | 32.9-33.6 | 3.12 | 8.83-8.85 | 14.0-17.5 | 1.30-1.49 | 3.34-3.95 | 0.28-0.30 | 2.81-3.79 | 0.66-0.69 | 4.56-5.96 |
| SVT-AV1 M8-M10, M12-M13 | 2.35-2.66 | 3.23-4.96 | 0.99-1.00 | 1.05-1.25 | 2.9-3.2 | 0.94-1.01 | 1.01-1.10 | 0.12-0.15 | 1.20-1.32 | 0.20-0.29 | 0.98-1.04 |
| SVT-AV1 M11 | 3.98 | 12.37 | 1.26 | 3.63 | 3.2 | 1.01 | 1.31 | 0.18 | 1.37 | 0.34 | 1.13 |
| libaom cpu8 / cpu10 | 2.27 / 2.13 | 6.41 / 6.07 | 0.92 / 0.90 | 2.21 / 2.03 | 3.3 / 3.2 | 1.09 / 1.05 | 1.43 / 1.35 | 0.36 | 5.45 / 5.12 | 0.88 / 0.86 | 3.88 / 3.50 |
| libvpx cpu7 / cpu9 | 7.05 / 6.68 | 19.9 / 19.1 | 1.02 / 0.98 | 1.05 / 1.00 | 4.5 / 4.2 | 1.02 / 0.98 | 1.25 / 1.12 | 0.39 / 0.38 | 5.73 / 4.91 | 0.77 / 0.71 | 12.0 / 11.2 |

Readings:

- **Periodic keys are cheap relative to P in SVT-AV1 and libaom.**
  - SVT-AV1's periodic keys are about 3 inter frames. In 52-74 % of its points (by preset), a
    frame 2-10 frames before the key is larger than the key itself. Those are the periodic
    larger frames of its low-delay structure.
  - In libaom the frame after a periodic key is often larger than the key (296 of 504 points):
    a moderate key followed by a refining inter frame, as `first-key-2026-11-25.md` §2 found
    for libaom's first key.
  - Our AV1/AV2 periodic keys are 9-12 inter frames, which is the 3.4-3.8x.
- **x264 and x265 refill the buffer to about 0.5-0.6 before a periodic key.** So their
  fill after a periodic key (0.52-0.63) is close to ours (0.47-0.71). Their **first** key
  starts empty and stays at 0.10-0.15, where ours fills 0.67-0.90.
- **openh264, kvazaar, libvpx and libaom have large keys and also overshoot the buffer**, by
  up to 5-13 buffers in the worst case. Our keys are as large as or larger than theirs, but our
  buffer never exceeds about 1.0.

## 3. Which codecs and presets are "vastly larger"

The test: median above 1.5x the reference median, or a p90 beyond the highest reference
family's p90 for that codec.

| | First key: median > 1.5x | First key: p90 beyond every reference | Periodic key: median > 1.5x | Periodic key: p90 beyond every reference |
|---|---|---|---|---|
| H.264 (all six presets) | **yes** (2.7-3.0x x264) | no: openh264 7.9x (beyond x264's 1.8x) | no (1.0-1.1) | no: openh264 2.15 (beyond x264's 1.23) |
| HEVC (all six) | **yes** (2.9-3.2x x265) | no: kvazaar 8.9x (beyond x265's 1.01x) | no (0.83-0.89) | no: kvazaar 3.95 (beyond x265's 1.11) |
| AV1 (all six) | **yes** (3.4-4.0x) | **yes** (5.3-6.6x against 3.6x) | **yes** (3.0-3.8x) | **yes** (4.5-5.8 against 1.43) |
| VP9 (all six) | no (0.88-1.21x) | **yes** (1.7-2.6x against 1.05x) | **yes** (2.1-2.3x) | **yes** (3.2 against 1.25) |
| VVC* (all six) | **yes** (2.8-3.1x) | no (3.8-4.2x, kvazaar 8.9x) | no (0.85-0.92) | no (2.0-2.4, kvazaar 3.95) |
| AV2* (all five) | **yes** (2.9-3.6x) | **yes** (4.3-5.9x) | **yes** (3.2-3.8x) | **yes** (5.4-6.0) |

**By rung (0.9.0; all presets pooled; first key ÷ reference median).**
- The excess falls with rate in HEVC, AV1, VVC and AV2:
  - AV1 from 4.3x at the 300 rung to 2.8x at 1200;
  - HEVC from 3.6x to 2.4x.
- H.264 is flat: 2.6-3.0x.
- VP9 is flat: 0.95-0.99x.
- The BP-4 record shows the same pattern, flatter: AV1 3.9 to 3.3x.

| codec | rung 300 | 500 | 800 | 1200 |
|---|---|---|---|---|
| H.264 | 2.72 | 3.03 | 2.99 | 2.62 |
| HEVC | 3.55 | 3.19 | 2.74 | 2.39 |
| AV1 | 4.31 | 3.97 | 3.43 | 2.76 |
| VP9 | 0.95 | 0.98 | 0.97 | 0.99 |
| VVC* | 3.40 | 3.16 | 2.79 | 2.40 |
| AV2* | 3.56 | 3.35 | 2.99 | 2.56 |

**At key interval 600** (0.9.0, first key over P, median / p90): our first key is 9-16 inter
frames, the same as at interval 150. H.264 is 10.5-11.3 / 13.5-14.0; HEVC 9.9-10.9 / 12.2-13.9;
AV1 10.9-13.2 / 14.2-16.6; VP9 12.1-16.3 / 15.6-19.5; VVC 9.3-10.3 / 12.5-13.3; AV2 9.6-11.6 /
12.2-15.0. There are no reference runs at this interval.

## 4. 0.9.0 against 11-25 (and the 11-26 record): matched points

The same 95 points (clip, rate, length) in all three runs. Medians; "per" is over the 132
periodic keys of 44 streams of 600 frames. Medium preset, plus the range over presets:

| codec | first/P 11-25 → 11-26 → 0.9.0 | first÷ref 11-25 → 11-26 → 0.9.0 | per÷ref 11-25 → 11-26 → 0.9.0 |
|---|---|---|---|
| H.264 medium | 19.1 → 12.9 → 12.4 | 4.34 → 3.14 → 2.98 | 1.71 → 1.67 → 1.04 |
| HEVC medium | 17.5 → 11.3 → 12.0 | 4.50 → 3.09 → 3.22 | 1.19 → 1.14 → 0.84 |
| AV1 medium | 19.9 → 12.9 → 12.5 | 5.35 → 3.67 → 3.57 | 4.87 → 4.82 → 3.62 |
| VP9 medium | 21.6 → 14.4 → 14.2 | 1.31 → 0.92 → 0.91 | 2.70 → 2.69 → 2.15 |
| VVC medium | 17.5 → 11.4 → 11.3 | 4.37 → 3.07 → 3.08 | 1.30 → 1.28 → 0.87 |
| AV2 medium | 19.6 → 10.6 → 10.6 | 5.31 → 3.04 → 3.04 | 4.61 → 4.52 → 3.62 |
| all presets, first÷ref | | 11-25 4.1-6.1, 0.9.0 2.8-4.1 (VP9 1.26-1.61 → 0.88-1.12) | |
| AV1 faster / fast, per÷ref | | | 6.11 / 5.49 → 3.73 / 3.73 |

- **First key.** The whole reduction came between 11-25 and 11-26, when the R2 first-key
  refinement became the default (e16600efe).
- **Periodic keys.** The reduction came between 11-26 and 11-28, from the stillness-adaptive
  key cap (e0b983f17, 11-27) and its replays.
- **0.9.0 and 11-25 differ clearly.**
  - The first key ÷ reference is 28-43 % smaller in every codec (AV2 the most).
  - The periodic key ÷ reference is 29-40 % smaller in H.264, HEVC and VVC, 20-26 % smaller in
    VP9 and AV1/AV2 medium, and about 40 % smaller in AV1 faster/fast and AV2 fast.

## 5. Current main (dev-screen streams)

- The dev screens store `frame_bytes` for their base streams
  (`~/nanocodec-data/bench/devscreen/runs/20261129-*`). But they code pool draws at their own
  rates, so no reference stream exists for those points. Only key/P can be read there, and it
  comes from a different clip mix.
- Each newest 11-29 run's base is the chain head at that run, not one commit.
- The 48-point base sets give first-key medians of:
  - 9.2-12.6 inter frames for HEVC;
  - 11.3-16.0 for H.264;
  - 10.6-15.5 for AV1;
  - 12.6-19.2 for VP9;
  - 11.5-13.8 for VVC;
  - 8.7-15.5 for AV2.
- Periodic-key medians are 10.3-15.0 inter frames.
- That is the 0.9.0 range, with a wider spread from the different draws. **Nothing in today's
  replay chain has brought our keys toward the references' 2-4 inter frames.** A
  reference-ratio check on current main needs reference streams on the same points, which
  only the benchmark and history clips have (section 6).

## 6. Why the keys are this size, from the earlier studies

- **The large first key buys quality we score.**
  - Capping the first key at 6 mean frames costs +5.0..+7.8 % J across codecs. At 10 frames
    the cost is +3.1 % (AV1 medium) and +3.6 % (H.264 medium) (`first-key-summary-2026-11-25.md`).
  - A 150-frame clip scores every frame equally. The references' 3-frame keys start 4-6 dB
    below their own steady state on static, texture, videocall and drone content
    (`first-key-2026-11-25.md` §2).
- **Our keys are not inefficient per bit.**
  - AV1 medium's key is level with SVT-AV1 v4.3 preset 8 on J at equal quality
    (`av1-key-intra-2026-11-28.md`).
  - x264 and x265 veryslow keys are 5-10 % cheaper at equal quality
    (`periodic-key-cap-study-2026-11-27.md` §7).
  - So the 3x is allocation (a much finer key quantizer), not coding efficiency.
- **Capping periodic keys loses quality only where the key is inherited**
  (`periodic-key-cap-study-2026-11-27.md`). After the stillness-adaptive cap, H.264, HEVC and
  VVC periodic keys match x264 and x265. Why AV1, AV2 and VP9 periodic keys stay at 2-4x in
  0.9.0 is not established here. The cap's VP9 and AV2 replays (d1e50625f, d32773b5b,
  cd58b2c4e, 841c5ef6c and others) landed on 11-29, after 0.9.0, and their effect is not
  measured against references yet.
- **What those studies did not include** was a price for latency and resilience. Under the
  benchmark's equal-weight J, the large key always wins. The owner's latency/resilience
  argument is outside the J score, so the size bound has to be set as a policy, not found by
  screening.

## 7. Proposed routine key-size check (not built)

A `key_size_check` would read the `frame_bytes` already stored by every benchmark and history
run, and by the fast-front subset once its points carry reference streams.
- For each codec and preset it computes, at matched points (clip, rate, length), the median
  and p90 of our first key and our periodic key over the codec's reference median. The
  reference group is H.264 x264 + openh264, HEVC x265 + kvazaar, AV1 SVT-AV1 + libaom, VP9
  libvpx; VVC uses HEVC's group and AV2 uses AV1's until VVenC and AVM CBR runs exist.
- It flags a preset whose median exceeds a per-codec bound B, or whose p90 exceeds the
  highest reference family's p90.
- It also reports the median fill of the 1 s buffer in the second after the first key, against
  the x264/x265/SVT-AV1 median, as a latency figure.
- B is an owner decision, because J alone always prefers the large key (section 6).
  - B = 1.5x would flag every codec except VP9 today. Meeting it costs about +4..+7 % J
    (cap 6-8 mean frames).
  - B = 3x for first keys, with 1.5x for periodic keys, would pass H.264 and HEVC today and
    flag AV1, AV2 and VP9 periodic keys.
- The check needs no encodes. The whole extraction here took about 30 s on the PC. It could run at
  each history day and at release, and print beside the BP-4 compliance figures (`report.py`
  `compliance_figures` already replays the same series).
