# Overnight continuation (Codex, 2026-11-06)

User requested autonomous continuous optimization overnight. Work branch:
`overnight`, worktree `/home/mark/nanocodec-data/worktrees/overnight`.
Main checkout remains untouched. Build directories are `targets/overnight`
(frozen round-six binary used by the running screens) and
`targets/overnight-base` (branch baseline). Logs and scripts:
`/home/mark/nanocodec-data/work/overnight/`.

## Validated so far

- Cherry-picked `av1-round6-wip` (`d0dd165`) onto `2e1d875`, as `e23eaa5`.
- Corrected formatting and two clippy documentation warnings (`b6c80fb`).
- Host clippy/tests/layering, AArch64 and WASM clippy pass; AVX2, native NEON and SIMD128 checkasm each pass 248,600 cases.
- All 36 default stream comparisons match the baseline byte for byte:
  three codecs, all six quick clips, two quantizers, 60 frames, IP 30.
- The full default standard-decoder conformance matrix passes.
- `fastbd.py` now gates **each** point using both standard decoders and
  the encoder reconstruction, before metrics (`d0fe3b1`). Previously it
  assumed reconstruction correctness from separate conformance tests.

- `9c89791`: configurable H.264 inter rounding (default divisor 6), with
  offsets cached once per QP. Defaults remain byte-identical on all 36
  comparisons; default and experimental conformance matrices pass.
  Zero-SAD safety tested across all QPs and five rounding divisors, on
  host and native NEON.
- Deterministic two-TRAIN-clip cost: **64.23693M → 63.78659M instructions
  per P frame (−0.70%)**, frozen binaries and all cost streams decoder-gated.
  Source/logs: `work/overnight/smoke-and-cost.py`, `quant-cost.json`.
- `4ea2ad7`: tuner now verifies every quality/cost stream, fingerprints
  anchors, rejects missing quality overlap and enforces scratch limits.
  Three new guard tests and the existing evaluation tests pass; real
  gated tuning smoke runs passed for all three codecs (four points each).

## Running / pending

- Completed the 150-frame screens in `screen-CODEC-SETTING.log` (8 workers,
  each point verified by two decoders). Mean PSNR-YUV / VMAF-NEG vs full
  external anchors; these **approximate** figures are screening only:

  | Codec | Default | Nonzero subpel bias 1.0 | Intra planner |
  |---|---|---|---|
  | AV1 vs SVT | +17.7 / +6.0 | +14.7 / +5.2 | +16.5 / +4.2 |
  | HEVC vs SVT | +0.7 / +10.8 | −0.6 / +9.7 | −2.2 / +6.2 |
  | H.264 vs openh264 | −7.1 / −18.6 | −9.6 / −18.4 | identical |

- AV1 intra planning harms crowd/pan/bodycam/low-light despite its static
  gain; do not adopt globally. H.264 subpel bias hurts VMAF, especially
  low-light; keep its old default. AV1 and HEVC subpel need full confirm.
- Exec session **5771** runs `confirm.sh` after the completed cost job:
  full baseline + subpel comparisons for AV1 and HEVC; then H.264
  150-frame baseline + rounding divisors 4/3. Frozen binary:
  `targets/overnight-next/release/nanocodec`. It must not be rebuilt.
- Fastbd JSON export/replay is prepared (uncommitted until exercised by
  those comparisons). Saved anchors permit direct equal-length A/B,
  avoiding shortened-clip vs full-anchor bias. JSON includes binary SHA.
- Native Jetson source: `/home/mark/nanocodec-tools/src/overnight-codex`,
  target: `/home/mark/nanocodec-tools/targets/overnight-codex`.
  Logs: `next-neon.log`; local full checks: `next-*.log`,
  `nondefault-conformance.log`.
- Start a **new** H.264 joint-search study using the frozen next binary;
  old un-fingerprinted studies are deliberately rejected. Include the
  rounding divisor along with the original ten parameters. TRAIN only;
  choose front points and validate full-length VAL. TEST remains sealed.

## Next

1. Finish cross-codec screens, then full-length confirm subpel winners;
   measure instructions and official curves before changing defaults.
2. Build/check H.264 rounding experiment separately; default byte-compare,
   both-metric screen, conformance. Adopt only measured winners.
3. Run a fresh H.264 TRAIN joint search with verified streams, stable
   binary and new study name, choose Pareto points, full VAL validation.
4. Continue measured optimization (AV1 intra set/CfL, CDEF, HEVC SAO,
   fused H.264 kernels). TEST remains sealed.

## Later progress (21:55)

- Landed the validated neutral-default changes through `8fe33fe` on
  `phase0-harness` and refreshed the clean main mirror with `read-tree`.
- `deacc52` commits the exercised saved-curve fastbd support.
- Full-length equal-curve AV1 subpel confirmation: **−2.1% PSNR-YUV /
  −1.2% VMAF-NEG**, every clip improves both. HEVC: **−1.0% / −1.1%**,
  four clips improve; static regresses +0.1/+0.2%. Logs/points in
  `full-{av1,hevc}-{base,subpel}.{log,json}`.
- Session 5771 has advanced to H.264 rounding screens (divisors 4/3).
- Uncommitted next performance experiment in this worktree: cache zero-SAD
  limits per QP, plus `Dsp::h264_forward_quantize_mb` (four 8x8 transforms
  and quantisation in one dispatch, respecting every proven-zero quadrant).
  Composed scalar reference, checkasm coverage and a benchmark added;
  **not compiled or measured yet**. `validate-fused.sh` builds into
  `targets/overnight-fused` and checks all platforms/matrices/parity.
- Separate preparation worktree/branch `overnight-defaults` at
  `/home/mark/nanocodec-data/worktrees/overnight-defaults`: measured
  codec-specific parameter defaults through `CodecBackend::PARAM_DEFAULTS`,
  explicit user overrides preserved; `params --codec NAME` and tuner
  codec-effective default listing; AV1 subpel defaults to 1.0, H.264 and
  HEVC unchanged. Tests added but Rust not compiled yet. Python tests pass.
  Do not land until official metrics and candidate/default equivalence pass.
- `official-subpel.sh` is prepared (not started): full quick-suite official
  default/candidate curves for AV1 and HEVC with frozen next binary.
  Candidate preset is `presets/candidates/subpel-nonzero.toml` (uncommitted).
- Only one heavy job at a time: let 5771 finish, then validate fused path,
  measure against frozen next binary, native NEON checks, official metrics,
  and start the fresh H.264 TRAIN search. Keep TEST sealed.
