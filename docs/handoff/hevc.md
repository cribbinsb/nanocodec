# HEVC handoff (nc-hevc)

Last updated 2026-11-06, branch tip `89d325d` (HEVC work up to `0d9c7a9`).

## Where things are

- **Worktree:** `/home/mark/nanocodec-data/work/hevc-wt3` (detached; rebase on
  `phase0-harness`, land with `git update-ref refs/heads/phase0-harness <new> <old>`).
- **Builds:**
  - `CARGO_TARGET_DIR=/home/mark/nanocodec-data/targets/hevc` is the measured binary
    (`NC_NANOCODEC_BIN=.../targets/hevc/release`).
  - `.../targets/hevc-prof` is for callgrind (`CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`).
- **Mini-eval:** `/home/mark/nanocodec-data/work/hevc-exp/mini_eval.py <label> <binary> <ip-seconds> [--flag=v] [ENV=v]`.
  - Covers 3 quick clips (bodycam, crowd, static) at 5 QPs and reports PSNR-YUV BD-rate against the DB's
    openh264-baseline and svtav1-m12 curves.
  - It deletes its YUVs, uses 6 workers and takes about 5 minutes; a quick decision check, not a substitute for a sweep.

## Stream and coder

- **Stream:**
  - Main 8-bit 4:2:0, CTU 64, CU 8..64 (2Nx2N), TU = CU (64 split to 32).
  - IDR_W_RADL + TRAIL_R P slices, one reference (POC-1), RPS in the SPS.
  - Merge (2 candidates) / skip / AMVP, TMVP, quarter-pel MC via `Dsp::predict`.
  - DC intra only.
  - Deblocking and SAO edge offset; sign data hiding.
- **Entropy coding:**
  - Deferred: the backend records `Item`s and `end_frame` codes the slice after
    `filter_frame` (deblock, SAO decide/apply), so SAO syntax can precede each CTU.
  - CABAC and residual coding are ported from kvazaar (`THIRD_PARTY.md`).
- **Key frames:** QP − `key_frame_qp_offset(intra_period)`: 12 at 60 frames, 15 at
  300, 3 QP per factor of 5, clamped to 9..=15. Override with `--key-qp-offset D`.
- **λ:** HM's 0.57·2^((QP−12)/3), SSE units (the engine uses the same units).

## Numbers

**BD-rate**, full quick suite, PSNR-YUV, at `baeb4ec` (SAO fix, before the
adaptive key offset):

| Intra period | vs openh264-baseline | vs svtav1-m12 | vs svtav1-m12, XPSNR-Y | vs svtav1-m12, VMAF-NEG |
|---|---|---|---|---|
| 10 s | −39.0% | **+1.8%** | −5.7% | +19.8% |
| 2 s | −40.3% | +10.3% | +0.9% | +16.3% |

Per class vs svtav1-m12 (PSNR-YUV, bodycam / crowd / lowlight / pan / static):

| Intra period | bodycam | crowd | lowlight | pan | static |
|---|---|---|---|---|---|
| 10 s | +0.7 | −4.1 | +17.6 | +3.6 | −8.9 |
| 2 s | +12.3 | +0.5 | +20.2 | +9.8 | +8.6 |

Weak spots are low-light, and VMAF-NEG on bodycam (+45–49%).

Since then (mini-eval only, mean of 3 clips vs svtav1-m12 at 10 s):
- the 15 key offset at 10 s and the engine's no-split-static commit give −3.9%;
- 2 s is unchanged.
A full sweep at the current tip is still owed.

**Speed:**
- **Instructions:** crowd 720p, 20 frames, QP 36, intra period 300, per
  `callgrind`:

  | Stage | Instructions |
  |---|---|
  | Before the dsp kernels | 6.50G (2.48G for 4 frames earlier) |
  | SIMD SAO | 3.99G |
  | Sign-hiding gate | 3.82G |
  | Residual via nc-dsp | 2.98G |
  | Raster sub-block flags | 2.87G |
  | Loop-filter SIMD (`5c2927a`, not re-counted) | lower still |

- **Wall time:** 2026-11-06, quiet machine (load ≈ 6), one pinned core, 3 runs, the point nearest 500 kbps:

  | Clip | nanocodec-hevc | openh264-baseline | kvazaar-ultrafast | svtav1-m12 |
  |---|---|---|---|---|
  | bodycam | 7.39 ms/frame | 2.28 | 17.2 | 2.60 |
  | crowd | 7.44 ms/frame | 2.64 | 16.6 | 7.02 |

  So about 3× openh264-baseline.

**Conformance:** `tools/ci/nanocodec_conformance.sh` is bit-exact with HM and ffmpeg (HEVC
intra and inter matrices).

## History worth knowing

- **SAO reuse bug (fixed in `336527d`).**
  - SAO classes are searched on key frames and every 4th frame (`SEARCH_INTERVAL`) and reused in between. On reuse frames only the reused class's statistics were gathered, so a merge-left/up candidate with a *different* class was costed against all-zero stats (zero distortion change) and won on rate. Its offsets raised SSE on every reuse frame.
  - On static content the reference drifted from 47 to 35.7 dB, 2–3 dB *worse than repeating the key frame*. The static class was +254% vs SVT.
  - The fix gathers missing class stats on demand when costing merges (`cost_with`). Static went to −7% (mini-eval). This logic must survive any SAO speed work.
  - **Diagnosis tip:** log luma SSE before/after `sao::apply` per frame; SAO must never increase it.
- **Key-QP offset sweep** (mini-eval, mean vs svtav1-m12, after the SAO fix):

  | Offset | 6 | 9 | 12 | 15 | 18 |
  |---|---|---|---|---|---|
  | 10 s | +17.7 | +4.6 | −2.3 | **−5.2** | −4.8 |
  | 2 s | +13.3 | +8.7 | **+5.9** | +7.7 | +12.4 |

  Static wants 18, bodycam 9. Content adaptation needs lookahead or
  history (only one key frame per 10 s clip), so the offset is period-only.
- **Tried and rejected:**
  - **RD zero-out of inter TUs** (SSE + λ·bits vs uncoded, crude bit estimate): crowd +6–9%, no net gain.
  - **Engine `skip_residual`** (`bb5cd71`, since removed in `ac3cd9d`): bodycam +30 points at 10 s. Its λ/8-per-sample floor was far too lax at HEVC λ.
  - **Energy early-out before the transform:**
    - per-sample SSE < t·Qstep² costs +30–110% BD, because structured residuals concentrate energy in one coefficient;
    - the whole-block version is near exact but saves only 1.6%.
  - About 60% of forward transforms still quantise to all zero; no cheap exact predictor was found.

## Next steps

1. Full quick-suite sweep at the current tip (10 s and 2 s) to refresh the numbers above.
2. Low-light (+18–20%) and bodycam VMAF-NEG: no intra modes beyond DC, no
   AMVP/merge search beyond the engine's vector, no RDOQ. Intra angular modes are the
   obvious compression item for key frames.
3. Speed: per-block allocations (the TU `levels` Vec and the CU `tus` Vec), and a
   table-driven sig-ctx in `residual.rs`. Transform kernels (`hevc_fdct32`) are with the
   speed agent; SAO stats and deblock are with the loop-filter agent.

## Gotchas

- The shared tree is never checked out or reset; land with update-ref only.
- `pkill -f` patterns can match your own shell (exit 144). Use exact process matches.
- `targets/hevc/release` is the measured binary. Don't rebuild it while a sweep that uses it is running.
- `cargo` is not on PATH: `export PATH=$HOME/.cargo/bin:$PATH`.
- Clip widths need not be multiples of 64 (static is 1080 wide). Edge CTUs force 8x8/16x16 CUs.
