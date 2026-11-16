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
| b2402c8eb | **`nc_common::SplitMix64`**: one seeded RNG; `DebugRng` is an alias, checkasm `Rng` wraps it, the H.264 CABAC tests use it |
| 46e7fe1b4 | **`nc_common::{fnv1a, fnv1a_step, FNV1A_OFFSET}`**; checkasm golden tests share `Rng::pattern_plane` / `plane_fnv1a`; VVC unit and integration tests include one `pinned_ffmpeg.rs` |
| fc1a08b21 | every FNV-1a test fingerprint (VVC decoder blocks, AV2, nc-dsp) through the shared helper; AV2 CDF `trace` test helper once |
| b9ba21b0f | VP9 SIMD128 MC `load_row`/`store_row` shared by the plain and relaxed row kernels (checkasm under node, both builds) |
| 80465f7fb | VP9 high-depth tests reuse the AV1 tests' `pattern`/`samples`/`widened` |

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
- HEVC/VP9/AV1 decoders' `shown`/`recycle` wrappers: looked at again
  (2026-11-16 pm), left as they are: each delegates to its own
  `Instance` enum; sharing needs a generic depth-instance type.
- Per-ISA "identical" bodies in nc-dsp (`i420_to_rgba_rows`,
  `sad_grid_best_64x64`, `constant_add::add`, `vp9_intra::predict`,
  `cdef::block4/8`, the I16x4/I16x8 lane impls in `simd/avx2.rs`) are
  `#[target_feature]` entry points or lane-trait impls over different
  types: sharing them needs macros; not worth it.
- Test-picture generators (`moving` in HEVC dec tests and AV2 backend,
  `picture_with` in encoder decision/partition_plan) are copied; a shared
  home needs a test-support crate or feature (decision/partition_plan are
  the light pipeline's, owned elsewhere).
- `propagate_carry` (AV1 `range_coder`, AV2 `entropy`): 9 identical lines,
  no natural shared home yet.
- `ParamOverrides` test helper `overrides(&[(name, value)])` in
  effort_class/frame_role (and many `let mut o = ...; o.set(..)` runs):
  a `FromIterator<(&str, f32)>` would remove them (files near the planner
  and rate control: owned elsewhere).
- Nursery clippy (`redundant_clone`, `needless_pass_by_ref_mut`,
  `equatable_if_let`, `or_fun_call`, `useless_let_if_seq`) over the
  workspace gives ~70 findings; the useful ones are landed. Ignore
  `needless_pass_by_ref_mut` on `trellis::quantize_single` (wrong: the model
  is mutated through the closure in another cfg), on AV1
  `Core::successor` and on VVC `decode_into` (the `analysis` build mutates
  them). The lints do not see other cfgs: check `--all-features`.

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
- The build box has no `wasm32-wasip1` target: SIMD128 changes are checked
  locally (`cargo-capped`, own `CARGO_TARGET_DIR`), both the plain and the
  `+relaxed-simd` checkasm builds under `node tools/ci/wasi-run.mjs`.
- nc-checkasm tests are one target: `cargo test -p nc-checkasm --test
  integration <filter>` (`autotests = false`).
- `rustfmt` is in `~/.cargo/bin`, not on the default PATH.
- `land.sh` refuses an unclean tree: set other work aside as a patch.
