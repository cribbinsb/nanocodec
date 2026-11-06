# AV1 backend (`crates/nc-av1`) — handoff

Last updated 2026-11-06, at branch tip `89d325d`.

## Where things are

- **Worktree:** `/home/mark/nanocodec-data/worktrees/av1` (detached; rebase onto `phase0-harness`).
- **Build dir:** `CARGO_TARGET_DIR=/home/mark/nanocodec-data/targets/av1`. Harness: `NC_NANOCODEC_BIN=/home/mark/nanocodec-data/targets/av1/release`.
- **Diagnostics:**
  - libaom `inspect` with bit accounting: `~/nanocodec-data/anchors/x86_64/build/libaom-inspect/examples/inspect <ivf> --limit=12 -a -bs -s -m -mv`. It is built with `CONFIG_INSPECTION=1 CONFIG_ACCOUNTING=1` and `-D_FORTIFY_SOURCE=0`; with fortify on, its snprintf use aborts. Each length-3 entry in `symbols` is `[symbol index, bits × 8, count]`.
  - Summariser script: `~/nanocodec-data/work/diag/summarize.py <json>...` (block-size area, skip area, modes, bits per symbol per P frame).

## What the backend does

- **Stream:** AV1 Main 8-bit 4:2:0, SB64.
- **Partitions:**
  - Key frames: DC_PRED intra at a fixed block size.
  - Inter frames (single reference, LAST): blocks of 64/32/16, chosen by the engine's VLPD0 planner. NEAREST/NEAR/GLOBAL/NEW signalling.
- **Transforms:** DCT_DCT only, transform size = block size, no RDOQ. 64×64 transforms code only the top-left 32×32.
- **SVT light-PD1 shortcuts (`mds3`):** coefficient shaving and the chroma energy skip.
- **CDEF:** strength chosen SVT level-9 style, SIMD in nc-dsp; the loop-filter agent owns `cdef.rs`. No deblocking (as SVT does at M11+); no loop restoration.
- **Entropy:** adaptive CDFs (`cdf.rs`, commit `c60b990`) with frame-end update. `primary_ref_frame` = LAST on inter frames; key frames start from the default tables.
- **Key frames:** quantiser step × 0.24 (SVT fixed-QP rule).

## Numbers

Quick clips, 10 s intra period, flat P, at tip `ac3cd9d`. All streams bit-exact on dav1d and aomdec.

**BD-rate vs svtav1-m12:**

| Metric | Bodycam | Crowd | Low-light | Dashcam | Static | Overall |
|---|---|---|---|---|---|---|
| PSNR-YUV | unreliable | −1.3% | +39.9% | +14.5% | +77.3% | **+32.6%** |
| VMAF-NEG | +35.4% | −0.9% | +26.3% | −4.0% | +9.6% | **+13.3%** |

**BD-rate vs openh264-baseline:**

| Metric | Bodycam | Crowd | Low-light | Dashcam | Static | Overall |
|---|---|---|---|---|---|---|
| PSNR-YUV | −23.8% | −13.1% | −36.9% | −36.6% | −57.1% | **−33.5%** |
| VMAF-NEG | −48.9% | −32.0% | −51.1% | −40.1% | −42.3% | **−42.9%** |

**Trajectory, overall vs svtav1-m12 (PSNR-YUV / VMAF-NEG):**

| Stage | PSNR-YUV | VMAF-NEG |
|---|---|---|
| Step 3 (`2ba6107`) | +59% | +43% |
| Static skip (`bb5cd71`) | +57% | +42% |
| CDF adaptation | +31.7% | +15.7% |
| Skip removed | +32.6% | +13.3% |

**Speed** (callgrind, crowd 720p, qindex 180–200, per inter frame):
- 182 M instructions before SIMD CDEF; CDEF then fell from 52 M to 18.5 M (`5c2927a`).
- openh264-baseline is about 44 M on the PROCEDURES command, and about 22 M on our earlier command.
- Jetson wall time, 45.8 ms/frame on bodycam (SVT M12: 9.0), is **stale**: it predates the SIMD CDEF, the 64-point transform savings and the CDF work. Re-time on a quiet machine.

## Findings

- **λ calibration.** Scaling the engine λ by ×2 or ×4 is worse overall:

  | λ scale | PSNR-YUV vs SVT | VMAF-NEG vs SVT |
  |---|---|---|
  | ×1 | +57.0% | +42.0% |
  | ×2 | +57.5% | +45.3% |
  | ×4 | +65.2% | +51.6% |

  λ stays at `LAMBDA_PER_STEP_SQUARED = 0.135` per step². (The earlier hypothesis that our λ was 4× too small came from comparing unit conventions, and measurement didn't confirm it.)
- **Static content.** The main AV1 loss was unadapted CDFs. On static_chirla P frames:

  | Bits per P frame | Before CDF adaptation | After |
  |---|---|---|
  | inter_mode | 667 | 35 |
  | ref_frames | 158 | 2 |
  | partition | 807 | 299 |
  | P frame total | 6148 | 4396 (−28%) |

- **The forced static skip was removed** (`ac3cd9d`). See `engine.md`.
- **Rejected after measurement** (details in the `mds3` module docs):
  - SVT's transform-skip score: +2.8%.
  - SVT's block-skip RD with the linear EOB rate: unstable on high motion.
- **XPSNR looks unreliable on near-static clean clips** (bodycam, static). Against openh264 it reads +93% on bodycam while PSNR says −24%. Don't trust XPSNR there until it's investigated.

## Next steps

1. **Static (+77% PSNR, +10% VMAF vs SVT) and low-light (+40%).**
   - Use the per-frame data (`frames` table) to compare quality over time and the key-frame vs P-frame bit split with SVT.
   - Earlier, at a matched rate, our P-frame PSNR decayed (41.8 → 36.2 dB over 300 frames) while SVT's held (37.9 → 37.6).
2. **Speed:**
   - SIMD (or auto-vectorised across columns) for the 64-point forward transform: `fdct64_low` is still about 16 M per frame.
   - Profile `encode_block` again now that CDFs are in.
   - The loop-filter agent is reusing `choose_luma` work in `apply`.
3. **Re-time on PC and Jetson against openh264 and SVT** (quiet machine only).

## Gotchas

- **Never touch the shared working tree.** No checkout/restore/reset/stash there; work in your worktree and land with `git update-ref refs/heads/phase0-harness <new> <old>`. A checkout there wiped another agent's edits once.
- **The results DB keys curves by encoder name.** Sweeping a different nanocodec build overwrites the "nanocodec-av1" curves. Re-sweep the tip build after experiments.
- **`inspect` needs `-D_FORTIFY_SOURCE=0`.**
