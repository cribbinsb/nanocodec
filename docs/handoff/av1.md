# AV1 backend (`crates/nc-av1`) — handoff

Last updated 2026-11-06 evening, at branch tip `906b43f`.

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

**Latest (tip `906b43f`)**, fast check (`tools/dev/fastbd.py av1 <anchor> <binary>`,
quick clips, 10 s IP, PSNR-YUV BD from our verified reconstruction, qindex
40..240). The fast check reads different rate points from the harness, so
compare only like with like:

| vs | Static | Crowd | Dashcam | Bodycam | Low-light | Mean |
|---|---|---|---|---|---|---|
| svtav1-m12, this round's start (`2b78b74`) | +61.9% | +3.2% | +11.8% | ~+690% (low overlap) | +54.7% | — |
| svtav1-m12, now | **+28.9%** | **+1.2%** | **+8.5%** | **+159%** | **+45.8%** | **+48.7%** |
| openh264-baseline, now (before the planner change) | −58.9% | +3.7% | −25.2% | −46.5% | −50.5% | −35.5% |

The harness numbers (earlier round, tip `ac3cd9d`, vs svtav1-m12) were PSNR-YUV +32.6% / VMAF-NEG +13.3%;
re-sweep the tip with `nceval sweep` for official figures.

**Speed** (callgrind, crowd 720p, qindex 180, 20 frames): 123 M (round start) → 132.8 M
(sub-pel refinement on every block) → **113.7 M instructions/frame** (64x64 transforms
on nc-dsp SIMD). SVT M12 on the same command: 57 M (at a lower rate).

## Findings

**This round (2026-11-06 evening):**
- **Bodycam/static "decay" was not drift.** P-frame PSNR falls from the key frame's to the base
  quantiser's steady state in both encoders; the gap was P-frame *efficiency*: at equal total rate
  SVT ran a finer quantiser (qindex 128 vs our 153 on static) with fewer P bits (1.7 k vs 2.7 k),
  94% skip area vs our 70%, and 64x64 blocks vs our 32x32.
- **Sub-pel early exit blocked all refinement on clean content** (SVT's `var < 10·area` at
  46–50 dB): we coded only whole-sample vectors where SVT uses (2,−6)/8-pel ones. Fixed by
  `CodecBackend::subpel_skip_variance` (default 0; H.264 keeps 10). See `engine.md`.
- **Luma residual RD check** (`drop_unprofitable_luma_residual`): coefficients priced exactly
  with the current CDFs (`CoeffCdfs::cost`, a `BitCounter` sink over the real writer) against
  the SSE they remove; near-static blocks (|mv| ≤ 1 sample) only. Static −36 points, bodycam
  −120. Measured and rejected: chroma too (worse everywhere, static +11), any vector (dashcam
  +10), λ×2 (dashcam/crowd/low-light much worse), zero-vector only (bodycam worse), gated on
  pre-analysis `is_static` (almost never set on these clips).
- **Planner λ ×2** (`PLAN_LAMBDA_SCALE`): our VLPD0 split low-light into 79% 32x32 where SVT
  keeps 78% 64x64. AV1 −3.2 points, HEVC −3.2 points.
- **A provable all-zero test before the forward transform** (`gain·SAD` bound) never fired on
  real content: rejected, not committed.

**Earlier:**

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

1. **Bodycam (+159%) and low-light (+46%) vs SVT.** On low-light frame ~100 SVT spends
   22% NEW / 21% NEAR with quarter-pel vectors and 94% skip area; we spend 50% more P bits,
   mostly coefficients (`coeffs_reverse_2d` 4.4 k vs 2.4 k bits/frame) at the same base Q.
   Candidates: SVT's tx-skip score on low-variance frames only, its light-PD1 NEAR count,
   checking our sub-pel ranking (bilinear vs regular filter mismatch), and λ for the
   NEW/NEAR decision.
2. **Speed**: `encode_block` self time (~26 M/frame incl. coefficient writing and the RD check's
   cost estimate), `mode_bits` (6.7 M), CDEF (~13 M), sub-pixel variance.
3. **Official numbers**: re-sweep `nanocodec-av1` on the quick suite with the harness; re-time on PC
   and Jetson against openh264 and SVT on a quiet machine.

## Gotchas

- **Never touch the shared working tree.** No checkout/restore/reset/stash there; work in your worktree and land with `git update-ref refs/heads/phase0-harness <new> <old>`. A checkout there wiped another agent's edits once.
- **The results DB keys curves by encoder name.** Sweeping a different nanocodec build overwrites the "nanocodec-av1" curves. Re-sweep the tip build after experiments.
- **`inspect` needs `-D_FORTIFY_SOURCE=0`.**
