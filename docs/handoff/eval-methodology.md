# Evaluation methodology: J_real (real-use objective)

Owner: evaluation-methodology agent (worktree `~/nanocodec-data/worktrees/eval-real`).
Spec: `docs/PROCEDURES.md`, "Adoption rule: J_real". Code: `eval/nceval/jreal.py`
(terms, aggregation, guards, decision), `eval/nceval/realuse.py` (runner, screen,
board, compliance check), `eval/nceval/cbr.py` (anchor families, CBR bench,
`metric_set="real"`), `eval/nceval/metrics.py` (`real_metrics`).

## State (2026-11-09)

- `nceval.screen` defaults to `--mode real` (CBR ladder 150/300/600/1200 kbps at
  720p30, J_real). `--mode cqp` is the labelled fixed-QP proxy.
- J_real = class-balanced (Q_full + Q_low)/2 + 0.6 dCPU, Q = mean BD of PSNR-YUV,
  VMAF NEG, MS-SSIM. Guards: class > +3 %, worst-1 % BD > +2 %, flicker > +0.05 dB,
  periodic-key pulse > +0.25 dB, more buffer-non-compliant points than the anchor.
  First-key pulse is report only.
- TRAIN has a `texture` class (pristine AOM CTC / Xiph, `clips/pristine/*.y4m`,
  registered in the inventory); three texture clips are in `tune.PROXY_CLIPS`.
  The adversarial 12 are the held-out robustness set (`board --clipset adv12`).
- Baseline page (frozen build 938eb78 with its own presets):
  `~/nanocodec-data/reports/realboard-2026-11-09-0134.md`; rows in
  `~/nanocodec-data/work/realuse/board/*.json`.

## Baseline headline (J_real vs the bar; class-balanced)

| Row | Bar | J_real | NEG BD | VMAF v1 BD | non-compliant pts (ours / bar) |
|---|---|---|---|---|---|
| H.264 Default | openh264 RC | -21.0 % | -26.7 % | -30.3 % | 10 / 15 |
| HEVC Default | SVT M12 CBR | -10.3 % | +1.4 % | -23.4 % | 5 / 1 |
| HEVC Fast | SVT M12 CBR | -9.4 % | +1.3 % | -21.3 % | 6 / 1 |
| AV1 Default | SVT M12 CBR | -10.0 % | -2.4 % | -21.9 % | 5 / 1 |
| AV1 Fast | SVT M12 CBR | -10.2 % | -6.2 % | -21.1 % | 6 / 1 |
| VP9 Default | our HEVC | +4.9 % | -3.8 % | +11.8 % | 4 / 5 |
| AV2 Default | our AV1 | -2.2 % | -3.5 % | +25.5 % | 5 / 5 |

## Gotchas

- Rows need `--presets-dir` with the build's own commit's presets when the build
  is frozen (a later preset change re-keys the row: av1-fast.toml in ad3a648).
- Board rows of a clip set go to `work/realuse/board-<set>/`; a different binary on
  the default board overwrites `work/realuse/board/<row>.json`.
- `clipset/extract.py` rewrites `clips/<set>.json` from the selection alone and drops
  the `*_noise_*` clips: back up and merge (clipset/README.md).
- Load ~25–35 on 32 threads: a full row costs 25–40 min of points; anchors are cached.
- Screen stage sigmas are the fixed-QP ones, provisional for J_real until 20
  `--all-stages` real screens exist in `screen-cache/history-real.jsonl`.
- `realuse compliance` (encode only) answers floor-vs-burst questions in ~15 min.

## Next

- Run `--all-stages` real screens to learn the J_real stage sigmas.
- Board the current build (the adversarial reviewer runs `board-valreview` on
  319694e) and adv12 at milestones.
- Consider whether `realuse` should own the scoreboard section of STATUS.md.
