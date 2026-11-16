# Polish sweep (small, exact cleanups)

Owner request (2026-11-16): small self-contained improvements, each too small
to measure: less code, cleaner code, fewer branches, narrower types. Every
change leaves streams identical (`tools/dev/preset_identity.py`) or the
decoder's output identical (conformance suites); no speed proof needed.

Worktree `~/nanocodec-data/worktrees/polish` (branch `feature/polish`); base
builds for identity in `~/nanocodec-data/worktrees/polish-base` (detached at
the parent commit, built on the box under job name `polish-base`).

## Landed (2026-11-16)

| Commit | What |
|---|---|
| cfea79df3 | H.264 `Intra_4x4` predictor: generic fill instead of `&dyn Fn` per sample, redundant `has_corner` gone; HEVC intra copies reference runs as slices; VP9 extractor's unused `extract_spatial_layer` gone |
| cb5e77f45 | index loops to iterators, `&mut` that never mutates to `&`, one redundant clone |
| 49cf1149f | 90 redundant `#[allow(clippy::too_many_arguments)]` removed (the workspace allows it); `rank_cached_exact` doc back on its function |
| 2064271a0 | H.264 key-frame SPS/PPS through `write_parameter_sets`, no `Vec` per key frame; stale `large_enum_variant` allow gone |
| e88cb502c | still-map dilation and noise estimate without per-call `Vec`s; H.264 elimination docs back on their functions |
| d9b747bd5 | C API encoder controls share one null-check-and-guard helper; `replicate_beyond` copies within the plane |
| 0321b8d57 | AV1 `drl_context`, `REF_CAT_LEVEL`, `MAX_REF_MV_STACK_SIZE`, `tile_log2` written once |
| e54680048 | why the AV1 encoder and decoder keep separate CDF sets (owner decision: no generic merge) |
| 6b8ce970e | `PlaneIndex::size_in` / `is_subsampled` replace three AV1 `plane_size` copies; H.264 `predicted_nc` once |
| 45eb0d2c7 | **`nc_common::cabac_encoder`**: one CABAC range coder for HEVC and VVC. Callgrind (box, synthetic 720p, 10 f, QP 32): HEVC fast −1.45 %, medium −0.53 %; VVC fast −1.87 %, medium −1.02 % instructions; streams identical |
| 2b1c0673d | unused nceval helpers removed |
| ea417cd06 | AV2 decoder: one tx1d name table |
| 999713ce1 | HEVC intra `LumaLeaves` without `Option` slots |
| f13f72d21 | HEVC `reference_set_index` doc restored and no `Vec` per P picture; H.264 `MbKind` doc order |
| 0d2ce68cb | AV1 `save_cdfs` once, as a provided `ResetCounters::saved`; `choose_key_cfl` doc and `#[inline]` restored |

## Decided not to do

- Generic AV1 encoder/decoder CDF struct: the types differ on purpose (cost
  caches vs compact decoder state for WASM); reason now in both module docs.
- Engine-owned rate-control flag (`FramePlan::rate_controlled` replacing six
  `set_rate_control_enabled` setters): ~−30 lines but 24 `FramePlan`
  construction sites and files under active AV1 work (coordinator: dropped).
- VP9/AV1 `coding_from_base_only`: only a 3-line field read is shared; their
  `BackendSpatial` structs differ.

## Open candidates

- `nc-dsp` simd: `add_transposed_u8` (avx2/neon), `mul_round` (VP9 packed
  inverse, three ISAs) and the HEVC MC `*_family` tables look identical
  across files; check whether a macro or generic over the lane trait reads
  better.
- `nc-encoder` `random_decisions::next_u64` equals `nc-checkasm` `rng::next_u64`.
- HEVC/VP9/AV1 decoders' `shown`/`recycle` wrappers are parallel (thin
  delegations; probably fine as they are).

## Method and gotchas

- Finders: identical function bodies across files (hash of the normalised
  body), unreferenced `pub fn`s (token counts over `crates/`, `fuzz/`,
  `tools/`), doc blocks split by an attribute (`///` then `#[...]` then
  `///`): three drifted docs were found that way.
- Busy check before editing a file: other worktrees' uncommitted changes
  (`git -C <wt> status --porcelain -- <file>`), counting only files written
  today; ~25 stale `overnight-*` and older worktrees hold old uncommitted
  edits to the hot backends.
- `preset_identity.py` needs local clips; build both binaries on the box
  (`nc-remote run --fetch target/release/nanocodec`), copy them aside (the
  next fetch overwrites), run identity locally under `nice`.
- `tools/ci/conformance.py` streams must be fetched on the box first
  (`tools/dev/conformance_fetch.py --suite hevc-v1|av1-libaom|...`).
- `eval/tests` runs from `eval/` (`python3 -m pytest tests -q -n 4`).
