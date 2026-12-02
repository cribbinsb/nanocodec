# Skip fast paths on the fast rungs (fast-paths agent, 2026-11-20)

Owner question: is there a dedicated skip fast path that works for every
codec at the fast rungs, and can analysis be skipped conditionally on
static or smoothly moving content? Worktree
`~/nanocodec-data/worktrees/fast-paths`, data `~/nanocodec-data/work/fast-paths/`
(`prof/run.sh`, `prof/parse.py`, `prof/pdelta.py`: callgrind 31 minus 1
frames, CBR 600 kbps, the five `quick` clips; `jpc/`: Jetson pcsample
reports, 90 frames).

## What exists (audit at b92959618)

| codec | static skip (`try_static_skip`) | noise skip (`decision.noise_skip`) | `decision.static_zero_vector` | frame hold |
|---|---|---|---|---|
| H.264 | yes, `decision.static_skip` 1 in every preset (4x4 zero test, any pre-analysis-static MB) | accepted; off in every preset (on only with `--still-camera`) | Faster, Veryfast | yes (engine, `hold.enable` 1) |
| HEVC | the shared test (`decision.static_skip`), off in every preset | accepted; off (`--still-camera` only) | off | yes |
| AV1 | the shared test (`decision.static_skip`), off in every preset | accepted; off (`--still-camera` only) | off | yes |
| VP9 | declines (default hook) | declined: `--still-camera` skips nothing | off (Veryfast: on, below) | yes |
| VVC | declines | declined | off | yes |
| AV2 | declines | declined | off | yes |

Motion search: SVT-M12 zz gates per 64x64 SB (static bypass, one
position, HME skip at zero), plus `analysis.hme_from_seed` (disposable
frames of H.264 Fast/Veryfast only).

## Where fast-rung time goes

x86 callgrind, share of a P frame (analysis = `analyze_written_*` +
next-frame pre-analysis; search = `motion::search`; decision =
`choose_inter_mode`; coding = `encode_block`): analysis 5-20 %, search
2-15 %, decision 7-37 %, coding 25-62 %. Jetson pcsample (self time,
I/O excluded): analysis 4-20 %, search 1-13 %, the HME window scans only
0-4 % (pan 2-4 %, bodycam and static ~0).

## Results

1. **Static skip in VP9 / VVC / AV2: not built.** The same mechanism on
   today's HEVC/AV1 fast rungs (still_skip on, since removed; 31 f CBR 600) costs
   +0.0..+0.7 % P instructions at limit scale 1 and saves only
   -0.5..-1.6 % at scale 4 (scale 4 lost J +7 on crowd, static-detect.md).
   The whole still-block decision is a small ceiling: `static_zero_vector`
   saves -0.6..-1.4 % of VP9/VVC/AV2 P instructions on static_chirla.
   Wiring them would only make `--still-camera`'s noise skip act in these
   three codecs (a feature gap, not a speed lever).
2. **Noise skip on the fast rungs: rejected.** `decision.noise_skip` 4 /
   chroma 2: P instructions +4..+20 % (H.264 Veryfast +11..+20 %, AV1
   +1..+8 %, HEVC +4..+8 %); `NoiseMap::update` + `explains` cost ~4.4 M
   instructions per 1080x720 frame, a fifth of an H.264 Veryfast P frame.
3. **Predicted-motion skip: not rebuilt.** It is the early skip of
   early-skip.md (closed by the owner 2026-11-11, code removed): H.264
   Veryfast -5..-12 % instructions for crowd/lowlight class losses of
   +6..+9 %; HEVC Faster +3..+7 % instructions (the merge test costs more
   than it saves).
4. **Conditional analysis (seed-gated HME skip): rejected.** A moving SB
   whose last-frame vector or camera-motion seed already matches (zz-gate
   SAD at the seed, full resolution) skips HME. Whole-encode instructions,
   gate 4: pan -0.5..-1.0 %, crowd / bodycam / lowlight ~0, and +0.1..+0.7 %
   where seeds rarely settle (H.264 Veryfast). Branch `fast-paths-seed-gate`.
5. **`decision.static_zero_vector` on the fast rungs** (the engine's shared
   still-block shortcut: zero vector, no candidate / sub-sample / intra
   trial). VP9 Veryfast: Jetson cycles pan -1.1 %, crowd +0.6 %, bodycam
   -6.1 %, lowlight -0.9 %; CBR pool at k 0.6 (dCPU -1.7 %) L1 -0.92 %,
   L2 -0.90 %, L3 -1.09 % [-1.34, -0.88] BETTER, n=108, no guards.
   final-check (600 f, keys every 10 s, 33 clips): J +0.03 % [-0.37, +0.25]
   ambiguous, no guards: quality unchanged on long windows for the CPU
   saved: landed.

   Per rung (Jetson cycles 90 f CBR 600; CBR pool at k 0.6, dCPU from Jetson
   and x86 instruction counts on the five quick clips, 2:1; final-check 600 f,
   keys every 10 s):

   | rung | Jetson cycles pan / crowd / bodycam / lowlight | L3 J | final-check J | commit |
   |---|---|---|---|---|
   | VP9 Veryfast | -1.1 / +0.6 / -6.1 / -0.9 % | -1.09 % [-1.34, -0.88] | +0.03 % [-0.37, +0.25] | 389476712 |
   | VP9 Faster | -0.8 / +0.1 / -5.2 / +0.2 % | -1.29 % [-1.37, -1.00] | -0.01 % [-0.35, +0.38] | cc7368dd7 |
   | HEVC Fast | -1.2 / -0.2 / -4.7 / -1.3 % | -1.00 % [-1.11, -0.89] | -0.14 % [-0.37, +0.04] | 9926ede7e |
   | AV2 Fast | -0.6 / 0.0 / -4.6 / +0.6 % | -0.54 % [-0.70, -0.39] | -0.04 % [-0.27, +0.16] | 72e3bf6ef |

   No guards on any of them. Not adopted: AV2 Faster (Jetson -0.7 / -0.5 /
   -4.1 / -0.5 %; L3 -0.03 % [-0.73, +0.24] with the drone class guard
   +4.88 %, final-check +0.13 % [-0.04, +0.26]); VP9 Fast (L1 static class
   guard +4.06 %); AV1 Faster (L1 -0.41 %), AV1 Veryfast (-0.07 %) and VVC
   Fast (-0.33 % [-0.79, +0.15]) too weak at L1.
