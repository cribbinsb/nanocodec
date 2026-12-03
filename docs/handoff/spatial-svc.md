# Spatial scalability (spatial SVC) — AV1 (`L2T1` / `L2T2` / `L2T3` and `480p30 + 720p5`)

Branch `feature/spatial-svc` (worktree `~/nanocodec-data/worktrees/spatial-svc`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/spatial-svc`, rebased onto
`variance-integration` at `765243b6`).

Related context: [adaptive-resolution.md](adaptive-resolution.md) (`§7.11.3.3`
scaled references, `frame_size_override_flag` / `frame_size_with_refs`, player
display scaling) and [hierarchical-p.md](hierarchical-p.md) (`L1T2` / `L1T3`
temporal layers, `obu_extension_header`, `operating_point_idc`).

---

## 1. What was built

Two-layer spatial scalability (`S0` base + `S1` full-resolution enhancement) in
the shared encoding engine (`nc-encoder`), backed by normative AV1 bitstreams
with single and compound inter-layer/temporal prediction (`nc-av1`), general
SIMD scaled prediction and Lanczos-3 resampling (`nc-dsp` + `nc-checkasm`),
operating-point decoding (`nc-av1`, `nc-cli`, `nc-capi`, `nc-web`), web player
display scaling (`web/`), and evaluation / per-layer packet-loss harnesses
(`eval/`, `tools/ci/`).

### 1.1 Configuration (`spatial.*`, `av1.compound`, and CLI)

Registered via `param_group!` in [params.rs](../../crates/nc-encoder/src/params.rs)
and [backend.rs](../../crates/nc-av1/src/backend.rs):

| Parameter | Default | Range | Meaning |
|---|---:|---:|---|
| `spatial.layers` | `1` | `1–2` | Number of spatial layers (`1` = single-layer fast path, byte-identical to `variance-integration`). |
| `spatial.base_scale` | `0.5` | `0.25–1.0` | Base layer linear scale relative to full stream dimensions (`0.5` = `2:1` half-resolution base; `0.6666667` = `1280×720 → 854×480`, both via the SIMD Lanczos-3 polyphase resampler). |
| `spatial.base_rate_share` | `0.35` | `0.1–0.8` | Nominal CBR target bitrate share for `S0`; adapted per TU by `SpatialRateCoordinator` down to `0.14` on static scenes and weighted by inter-layer reliance on moving scenes. |
| `spatial.inter_layer` | `1` | `0–1` | Allow `S1` to predict from the same temporal unit's `S0` reconstruction upscaled via AV1 `§7.11.3.3` (`LAST2_FRAME`) and `S1`'s previous enhancement reference (`LAST_FRAME`). |
| `spatial.enhancement_interval` | `1` | `1–30` | Code `S1` in every `N`-th temporal unit (`1` = every unit; `6` on a `30 fps` stream = `480p30` base + `720p5` enhancement). |
| `av1.compound` | `1` | `0–1` | Enable per-block compound prediction (`reference_select = 1`, `AV1 §5.9.23`, `§5.11.25`) averaging `LAST_FRAME` and `LAST2_FRAME` on inter frames that carry a secondary reference. |

CLI flags ([main.rs](../../crates/nc-cli/src/main.rs)):
- `nanocodec encode --scalability L1T1|L1T2|L1T3|L2T1|L2T2|L2T3`: maps onto
  `spatial.layers` (`1` or `2`) and `temporal_layers` (`1..=3`).
- `nanocodec encode --layer-md5 <path>` and `--spatial-stats <path>`: write
  per-picture `(tu, spatial_id, temporal_id, w, h, md5)` digests and per-layer
  byte / reference-selection statistics without writing YUV files.
- `nanocodec decode --operating-point N` and `--all-layers 0|1` (plus
  `nanocodec session --operating-point N`, `BrowserDecoder::set_operating_point(N)`):
  select sequence-header operating point `N` (`0` = highest quality, default) or
  emit every decoded spatial layer in OBU order (`--all-layers 1`).

### 1.2 Engine structure and 8-slot AV1 DPB map

Implemented in [spatial.rs](../../crates/nc-encoder/src/spatial.rs) and
[spatial_encode.rs](../../crates/nc-encoder/src/spatial_encode.rs). When
`spatial.layers == 1`, `SpatialConfig::from_encoder_config` returns `Ok(None)`
and the single-layer engine path runs untouched.

AV1's 8 reference slots (`AV1 §7.20`) are partitioned once by named constants in
[spatial.rs](../../crates/nc-encoder/src/spatial.rs):

| Slot(s) | Constant | Owner & lifecycle |
|---|---|---|
| `0, 1` | `BASE_TEMPORAL_SLOTS` (`0b0000_0011`) | `S0` temporal hierarchy (`0` in `L2T1`/`L2T2`; `0, 1` in `L2T3`). `S1` never writes them. |
| `2, 3` | `ENHANCEMENT_TEMPORAL_SLOTS` (`0b0000_1100`) | `S1` temporal hierarchy (`2` in `L2T1`/`L2T2` and when `enhancement_interval > 1`; `2, 3` in `L2T3`). |
| `4` | `INTER_LAYER_SCRATCH_SLOT` (`0b0001_0000`) | Refreshed by disposable top-temporal-layer `S0` pictures (`references.refresh == 0` in single-layer) whenever the same TU also codes `S1` with `spatial.inter_layer = 1`, giving `S1` a valid slot to reference `S0` without disturbing `S0`'s temporal slots `0, 1`. |
| `5, 6` | — | Free, kept for future per-layer LTR (`ltr.interval > 0` is rejected with `ConfigError::LongTermReference`). |
| `7` | — | Unused (`SPATIAL_POOL_SLOTS = 5`). |

Every `S0` `KEY_FRAME` refreshes **all 8 slots** (`AV1 §7.20` requires it of a
shown key frame), so right after a key TU slots `2..7` also hold the `S0` key
picture until `S1` (key TU) rewrites `2, 3`.

Incompatible single-layer tools rejected cleanly at `Encoder::new` when
`spatial.layers == 2`:
- `ltr.interval > 0` (`ConfigError::LongTermReference`)
- `refresh.period > 0` (`ConfigError::IntraRefresh`)
- `refs.second >= 0.5` (`ConfigError::SecondReference` — `S1` uses the second
  reference slot (`LAST2_FRAME`) for temporal `S1` or upscaled `S0` prediction)
- `resolution.adaptive >= 0.5` (`ConfigError::SpatialScalability`)
- Non-AV1 codecs (`ConfigError::SpatialScalability("not supported by this codec yet")`)

### 1.3 Key temporal units, static-aware rate split, and S1 reference ordering

- **Key temporal units (`tu_index == 0`, periodic `intra_period`, scene cut, or `request_keyframe`):**
  - `S0` codes a normative `KEY_FRAME` (`frame_type = 0`, refreshing all 8 slots
    with `S0`, `AV1 §5.9.2`, `§7.20`).
  - When `spatial.inter_layer = 1`, `S1` codes an S-frame-like normative
    `INTER_FRAME` (`frame_type = 1`) whose sole reference (`LAST_FRAME` through
    `ALTREF_FRAME` all pointing at slot `0`) is the same TU's `S0` reconstruction
    upscaled via `AV1 §7.11.3.3`, refreshing only `ENHANCEMENT_TEMPORAL_SLOTS`
    (`0b0000_1100`).
  - **Scene-adaptive `TU 0` `S1` anchor (`startup_scene_profile`):** A single
    startup lookahead pass on `S0` (scaled and reused for `S1`) classifies whether
    frame 0 is stationary (`static_fraction >= 0.20 && peak_displacement < 1.5`)
    or immediately moving/panning:
    - On **stationary startups** (`wildtrack`, `kristen_sara`, `otw_homes`, `chad`,
      `smoke_sauna`), `TU 0` `S1` is anchored to `[s0_q - 4, s0_q + 24]` with
      `keyframe_boost * 0.5` so frame 0 establishes crisp `720p` background detail
      that persists across the entire GOP via `S1` temporal skip/copy.
    - On **moving/translating startups** (`ducks_take_off`, `handheld_mot17`,
      `pan_bdd100`, `pan_jaad`), `TU 0` `S1`'s key loan is cleared and its
      quantizer is floored at `[s0_q + 28, s0_q + 56]` so `S1` does not spend a
      keyframe burst on a background that translates away on frame 1.
- **Static-aware & reliance-aware `S0 → S1` rate split (`SpatialRateCoordinator`):**
  - On **stationary scenes** (`static_fraction >= 0.50`), `S0`'s effective bitrate
    share scales down from `base_rate_share` (`0.35`) toward `0.14` in proportion to
    `active_fraction = 1 - static_fraction`, `S0` inter quantizer is floored at
    `q_s1 - 4`, and unspent `S0` bits below `S0`'s nominal frame budget are
    deposited into `S1`'s rate controller (`reallocate_unspent_s0_bits`).
  - On **moving/translating scenes** (`static_fraction < 0.50`), `S0`'s share is
    weighted by `S1`'s EMA inter-layer area reliance (`il_reliance`), flooring `S0`
    at `q_s1 - (14 + 12 * il_reliance + 6 * low_rate_guard)` when `S1` relies
    primarily on temporal `S1` prediction (`il_reliance < 0.50`), and transferring
    unspent `S0` budget to `S1`.
- **`S1` primary/secondary reference assignment & gating:**
  - On `L2T1` / `L2T2` / `L2T3` (`enhancement_interval == 1`), `S1` assigns its
    previous `S1` temporal reference to `Primary` (`LAST_FRAME`)—preserving full
    motion search, `try_static_skip`, and `CDF` continuity on `720p` detail—and
    the upscaled same-TU `S0` luma proxy to `Secondary` (`LAST2_FRAME`), gated by
    `secondary_worth_trying` (`1.25` refine margin) and `ExactPrune`.
  - When `enhancement_interval > 1` (`480p30 + 720p5`), where `S1` temporal
    references are `N` frames (`200 ms`) old, `S1` assigns upscaled `S0` to
    `Primary` and the `N`-unit-old `S1` reference to `Secondary`.
  - The upscaled `S0` luma proxy (`Picture::new(full_w, full_h, border)`) is
    built once per `S1`-bearing TU via `scaled_reference::upscale_plane` (`AV1
    §7.11.3.3` step-by-step subpel kernel) and reused across all `S1` leaf
    decisions without re-allocating.
- **Equal-weight compound inter prediction (`AV1 §5.9.23`, `§5.11.25`, `§7.10.2`, `§7.11.3.4`):**
  - On `S1` inter frames with two references, `Av1Backend` enables
    `reference_select = 1` and codes per-block `comp_mode`, `comp_ref_type`
    (unidirectional), `uni_comp_ref = (LAST_FRAME, LAST2_FRAME)`, and
    `compound_mode` (`NEAREST_NEARESTMV` .. `NEW_NEWMV`) with full `AV1 §7.10.2`
    `find_compound_mv_stack` candidate lists.
  - `ModeInfo` remains 10 bytes per 4×4 cell (`COMPOUND_INTER_TAG` stored in the
    otherwise-unused `intra_mode` byte on inter blocks, and secondary vectors
    stored in a lazy `ModeInfoGrid::mv2_cells` table untouched on single-layer
    frames).
  - `choose_compound_mode` trials `(primary_mv, secondary_mv)` via
    `Dsp::predict_compound` (`InterRound1 = 7` `i16`) + `Dsp::average_compound`
    whenever both single-reference winners are inter and within `25%` RD cost of
    each other.

---

## 2. AV1 signalling, DSP kernels, and operating-point decoding

### 2.1 Normative AV1 bitstream layout ([obu.rs](../../crates/nc-av1/src/obu.rs))

- **Temporal unit ordering (`AV1 §7.5`):** Every TU starts with
  `OBU_TEMPORAL_DELIMITER`, optional `OBU_SEQUENCE_HEADER` on key TUs, `S0`'s
  `OBU_FRAME` with `obu_extension_header(temporal_id, spatial_id = 0)`
  (`AV1 §5.3.3`), and—when scheduled and not dropped—`S1`'s `OBU_FRAME` with
  `obu_extension_header(temporal_id, spatial_id = 1)`.
- **Operating points & Annex A.3 compliance (`AV1 §5.5.1`, `§6.4.1`, `Annex A.3`):**
  `select_seq_level_idx` checks `MaxPicSize`, `MaxHSize`, `MaxVSize`,
  `MaxDisplayRate`, multi-layer `MaxDecodeRate`, `MaxHeaderRate`, `MaxBitrate`,
  and `MinCompRatio` (`uncompressed_bps >= max_bitrate_bps * min_comp_ratio`) for
  every operating point.

### 2.2 General scaled prediction & Lanczos-3 source resampler (`nc-dsp`)

- **Normative AV1 `§7.11.3.3`–`§7.11.3.4` scaled prediction**
  ([scaled.rs](../../crates/nc-dsp/src/av1_mc/scaled.rs)):
  Exact fixed-point `1/1024`-pel subpel stepping (`steps` in `1..=2048`) across
  all valid ratios `[1/2×, 16×]` and block widths `4..=128` (`4, 8, 16, 32, 64, 128`),
  with AVX2, AArch64 NEON, and WASM SIMD128 (+ relaxed-SIMD) kernels.
- **Zero-allocation Lanczos-3 polyphase source resampler**
  ([resample.rs](../../crates/nc-dsp/src/resample.rs) +
  [generic.rs](../../crates/nc-dsp/src/resample/kernels/generic.rs)):
  `PlaneResampler` precomputes horizontal/vertical `Q14` tap tables and row byte
  offsets (`ra * out_w`, `rb * out_w`) once at construction, reuses scratch row
  buffers across frames with zero per-frame heap allocations, and specializes
  `groups == 1` (`4` taps) and `groups == 2` (`8` taps) SIMD horizontal/vertical
  kernels across AVX2, NEON, and WASM SIMD128. Both `2:1` (`0.5`) and `1.5:1`
  (`0.6666667`) spatial base layers use `PlaneResampler`.
- **`nc-checkasm`** ([check_av1_scaled.rs](../../crates/nc-checkasm/src/check_av1_scaled.rs)):
  **`1,220,830`** randomized bit-exact scalar-vs-SIMD checks (including `w = 64`
  and `w = 128` scaled prediction and multi-ratio Lanczos-3 resampling) pass on
  host AVX2, WASM SIMD128, and WASM relaxed-SIMD.

### 2.3 Decoder and per-layer loss resilience ([decoder/mod.rs](../../crates/nc-av1/src/decoder/mod.rs), [session.rs](../../crates/nc-cli/src/session.rs))

- `Av1Decoder::set_operating_point(op)` validates `op` against
  `operating_points_cnt_minus_1 + 1` (returning `DecodeError::Unsupported` when
  out of range), filters OBUs by `operating_point_idc[op]` (`AV1 §6.2.1`, `§7.18`),
  and provides `decode_optional`, `decode_with_layer`, `decode_all_layers`, and
  `decode_shown`.
- **Per-layer loss feedback & `S1`-only repair:**
  - `Encoder::report_layer_loss(tu_index, spatial_id)` and
    `Encoder::acknowledge_layer(tu_index, spatial_id)` track `S0` and `S1`
    delivery independently (`nanocodec session` commands `loss N [S]` / `ack N [S]`).
  - When `S0` arrives (`base-only` / `enh-frozen`) while `S1` is lost, the
    receiver reports `loss N 1` (`ack N 0`). The encoder sets
    `force_s1_repair_next = true` and codes the next scheduled `S1` frame as an
    S-frame-like inter frame referencing **only** the same TU's `S0`
    reconstruction (`repair=s1`), recovering `720p` `S1` playback within one RTT
    without forcing a base `S0` keyframe.

---

## 3. Verification and conformance matrix

All commands run from `~/nanocodec-data/worktrees/spatial-svc` with
`CARGO_TARGET_DIR=~/nanocodec-data/targets/spatial-svc`:

```sh
# 1. Unit, integration, checkasm (host + WASM SIMD128 + relaxed-SIMD) & lint gates
cargo test -j8 --workspace --exclude nc-web
cargo run -j8 -p nc-checkasm
cargo fmt --all --check
cargo clippy -j8 --workspace --all-targets -- -D warnings
cargo clippy -j8 --target aarch64-unknown-linux-gnu --workspace --all-targets -- -D warnings
RUSTFLAGS="-C target-feature=+simd128" cargo clippy -j8 --target wasm32-wasip1 -p nc-dsp -p nc-av1 -p nc-encoder -p nc-cli --all-targets -- -D warnings
RUSTFLAGS="-C target-feature=+simd128" cargo build -j8 --release --target wasm32-unknown-unknown -p nc-dsp -p nc-web
tools/ci/browser_smoke.sh

# 2. AV1 spatial SVC landing conformance (L2T1, L2T2, L2T3 + 480p30/720p5 across dav1d, aomdec, ffmpeg-dav1d, nanocodec)
python3 tools/ci/landing_conformance.py --codecs av1 --workers 8

# 3. AV1 syntax stress: every seed a spatial mode; even seeds sweep all 21
#    scale (1.25x/1.5x/2x) x interval (2..8) pairs; 4 geometries incl. 1884x64
python3 tools/ci/syntax_stress.py --codecs av1 --spatial --seeds 1-48 --workers 8
python3 tools/ci/syntax_stress.py --quick

# 4. Loss simulation (base operating-point subscriber, S1-only loss & 1-RTT S1 repair)
pytest eval/tests/test_losssim.py eval/tests/test_display.py
```

| Verification gate | Scope | Result |
|---|---|---|
| `spatial.layers = 1` byte-identity (§3.2) | vs `variance-integration` (`765243b6`), 6 codecs × (`default`, `<codec>-fast`), 60 frames: CBR, LTR, LTR + reported loss, intra refresh, `refs.second`, 3 temporal layers + `--frame-drop`, adaptive resolution at exact (`1280×720`) and odd (`1278×718`) halves, superres `denom` 10 and 16, `--resize`, `--rate-change` | **104 / 104 supported combinations SHA-256 byte-identical** |
| `landing_conformance.py --codecs av1` (§3.3, §2.6) | Single-layer presets + `L2T1`, `L2T2`, `L2T3` (3 clips × 2 rates) + `480p30 + 720p5` (2 clips × 2 rates) + two `--frame-drop` cases at ~30 kbps. Operating points parsed directly from the bitstream (`parse_av1_operating_point_count`) and verified in `dav1d` (`--alllayers 0/1`), `aomdec` (`--all-layers`), and `nanocodec decode --operating-point N --all-layers 0/1` | **39 / 39 streams bit-exact in every decoder** |
| `syntax_stress.py --codecs av1 --spatial --seeds 1-48` (§3.5, §2.6) | 48 seeds × 4 geometries (`192` streams): 24 seeds `spatial-sparse` covering all 21 scale × interval pairs, 24 seeds cycling `L2T1`, `L2T1` `inter_layer=0`, `L2T2`, `L2T3` | **192 / 192 streams bit-exact in every decoder** |
| `nc-checkasm` (§2.6, §3.4) | Scaled `§7.11.3.3` MC (`w = 4..=128`) + Lanczos-3 polyphase + existing DSP on AVX2, WASM SIMD128, WASM relaxed-SIMD | **1,220,830 cases PASS** |
| Closed-loop `losssim.py` (§3.6) | `external_nyc_crowd_720p` & `fit_pan_jaad_0127` (`90 f`, `800 kbps`), plus `S1`-only loss + 1-RTT `S1` repair (`test_losssim.py`) | **0 decode errors, 0 mismatches, 1-RTT S1 recovery without S0 keyframe** |

---

## 4. Streamed evaluation (`nceval` GPU metrics + Callgrind CPU)

Stratified 10-clip draw across all 7 classes in `~/nanocodec-data/clips/pool.json`
(`150` frames, 3 area-scaled CBR rungs `250 / 500 / 1000 kbps` at `720p`, `30`
points total; `J_real` = `PSNR-YUV`, `VMAF v1`, `MS-SSIM` on every frame via
`nceval` GPU scorer):
- `crowd`: `pool_wildtrack_cam1` (`1280×720@30`), `pool_chad_1_093` (`1280×720@29.97`)
- `pan`: `pool_pan_jaad_video_0194` (`1280×720@30`), `pool_pan_bdd100_bdd_00ce8219_d0b5582e` (`1280×720@29.97`)
- `static`: `pool_kristen_sara_pristine` (`1280×720@30`), `pool_otw_homes_00004` (`1280×720@30`)
- `lowlight`: `pool_smoke_sauna_pristine` (`1280×720@25`)
- `texture`: `pool_ducks_take_off_pristine` (`1280×720@25`)
- `bodycam`: `pool_handheld_mot17_10_540p` (`960×540@30`)
- `drone`: `pool_drone_rounda_roundabouthd_c004` (`1280×720@15`)

### 4.1 Progression from initial baseline to final (`10` clips × `3` rates)

| Stage | `L2T1` (`op=0`) vs `single_full` PSNR-YUV | `L2T1` (`op=0`) vs `single_full` VMAF v1 | `L2T1` (`op=0`) vs `single_full` MS-SSIM | `L2T2` (`op=0`) vs `single_full` PSNR-YUV | `op=1` base vs `single_half` (Lanczos-3) PSNR-YUV | `L2T1` Callgrind CPU vs `720p30` |
|---|---:|---:|---:|---:|---:|---:|
| **Initial baseline** (`6c972c45`, fixed `0.35` split, `2×2` box `2:1`, single-ref only) | `+44.61%` | `+45.79%` | `+45.50%` | `+47.12%` | `+11.67%` | `1.54×` |
| **Step 3** (`216c094f`, static-aware rate split, `S1` secondary ref + luma proxy, Lanczos-3 `2:1`) | `+22.88%` | `+21.52%` | `+21.66%` | `+24.30%` | `-6.54%` | `1.50×` |
| **Step 4 (Final)** (`d9726a42`, compound `LAST+LAST2`, moving-scene split, specialized SIMD Lanczos-3) | **`+19.01%`** | **`+17.83%`** | **`+18.51%`** | **`+19.64%`** | **`-5.20%`** | **`1.31×`** |
| **Net improvement** | **`-25.60 pp`** | **`-27.96 pp`** | **`-26.99 pp`** | **`-27.48 pp`** | **`-16.87 pp`** | **`-0.23×`** |

### 4.2 Final summary BD-rates (negative = test uses fewer bits at equal quality)

| Comparison | Clips | PSNR-YUV BD-rate | VMAF v1 BD-rate | MS-SSIM BD-rate | Interpretation |
|---|---:|---:|---:|---:|---|
| `480p30` base (`op=1`) vs standalone `480p30` at base rate (matched Lanczos-3) | 6 (`720p30`) | **+1.15%** | **-1.17%** | **+1.54%** | True bitstream overhead of carrying base inside SVC (~`1 B` extension + ~`4 B` size override/frame). |
| `L2T1` base (`op=1`, Lanczos-3) vs standalone half-size (Lanczos-3) at base rate | 10 | **-5.20%** | **-4.12%** | **-5.65%** | `S0` in SVC slightly outperforms standalone `360p` at the same average bitrate due to static-aware rate shaping (`-3.99%` PSNR / `-7.37%` MS-SSIM when upscaled to `720p`). |
| `L2T1` full (`op=0`) vs single-layer full-size at **total** bitrate | 10 | **+19.01%** | **+17.83%** | **+18.51%** | Meets the `<= 20%` target across all three metrics (`+4.88%` on `ducks_take_off`, `+8.88%` on `smoke_sauna`, `+12.91%` on `wildtrack`). |
| `L2T1` single-ref (`av1.compound=0`) vs single-layer full-size at **total** bitrate | 10 | +19.73% | +18.04% | +19.34% | Compound `(LAST_FRAME + LAST2_FRAME)` saves `-0.72 pp` mean PSNR BD-rate (`-3.98 pp` on `ducks_take_off`, `-2.13 pp` on `drone`, `-1.23 pp` on `smoke_sauna`). |
| `L2T2` full (`op=0`) vs single-layer full-size at **total** bitrate | 10 | **+19.64%** | **+21.88%** | **+16.91%** | Adds 2 temporal layers (`4` operating points) for `+0.63%` PSNR BD-rate over `L2T1` (`-1.60%` MS-SSIM). |
| `L2T1` `inter_layer = 0` vs `inter_layer = 1` | 10 | **+31.84%** | **+33.96%** | **+32.99%** | Disabling inter-layer prediction costs **`+31.8%`** more bits for the same quality (up to `+54.06%` on `ducks_take_off` and `+41.41%` on `smoke_sauna`). |
| `L2T1` `base_rate_share = 0.25` vs `0.35` (`op=0` full) | 10 | +1.39% | +1.02% | +2.16% | With adaptive static/reliance rate splitting active, `0.35` beats `0.25` on `op=0` while giving `op=1` higher base quality. |
| `L2T1` `base_rate_share = 0.45` vs `0.35` (`op=0` full) | 10 | +1.62% | +2.73% | +2.33% | `0.35` remains the optimal default. |

### 4.3 Per-clip `L2T1` (`op=0`) vs `single_full` BD-rate progression

| Clip (`class`) | Baseline (`6c972c45`) PSNR / VMAF | Step 3 (`216c094f`) PSNR / VMAF | Step 4 Final (`d9726a42`) PSNR / VMAF / MS-SSIM | Total PSNR BD-rate change |
|---|---:|---:|---:|---:|
| `pool_ducks_take_off_pristine` (`texture`) | `+3.60%` / `+23.45%` | `+7.37%` / `+25.49%` | **`+4.88%`** / `+24.66%` / `+15.99%` | `+1.28 pp` |
| `pool_smoke_sauna_pristine` (`lowlight`) | `+30.18%` / `+25.73%` | `+10.97%` / `+10.92%` | **`+8.88%`** / **`+9.99%`** / **`+6.93%`** | **`-21.30 pp`** |
| `pool_wildtrack_cam1` (`crowd`) | `+46.16%` / `+40.42%` | `+14.08%` / `+11.21%` | **`+12.91%`** / **`+10.73%`** / **`+4.90%`** | **`-33.25 pp`** |
| `pool_kristen_sara_pristine` (`static`) | `+59.35%` / `+56.11%` | `+20.26%` / `+10.89%` | **`+20.17%`** / **`+9.42%`** / `+24.38%` | **`-39.18 pp`** |
| `pool_pan_bdd100_bdd_00ce8219_d0b5582e` (`pan`) | `+46.84%` / `+48.72%` | `+35.36%` / `+36.53%` | **`+20.53%`** / **`+21.02%`** / `+22.13%` | **`-26.31 pp`** |
| `pool_chad_1_093` (`crowd`) | `+52.66%` / `+53.20%` | `+22.37%` / `+14.54%` | **`+21.64%`** / **`+13.99%`** / **`+15.09%`** | **`-31.02 pp`** |
| `pool_handheld_mot17_10_540p` (`bodycam`) | `+53.18%` / `+55.44%` | `+40.98%` / `+41.12%` | **`+23.20%`** / `+23.75%` / `+23.41%` | **`-29.98 pp`** |
| `pool_otw_homes_00004` (`static`) | `+70.82%` / `+73.18%` | `+21.17%` / `+13.31%` | **`+23.53%`** / **`+16.21%`** / `+22.68%` | **`-47.29 pp`** |
| `pool_drone_rounda_roundabouthd_c004` (`drone`) | `+36.89%` / `+33.21%` | `+21.53%` / `+16.71%` | **`+24.73%`** / **`+16.55%`** / `+23.63%` | **`-12.16 pp`** |
| `pool_pan_jaad_video_0194` (`pan`) | `+46.42%` / `+48.46%` | `+34.72%` / `+34.50%` | **`+29.66%`** / `+32.04%` / `+25.97%` | **`-16.76 pp`** |
| **10-clip mean** | **`+44.61%` / `+45.79%`** | **`+22.88%` / `+21.52%`** | **`+19.01%` / `+17.83%` / `+18.51%`** | **`-25.60 pp`** |

---

## 5. Required §2.6 case: `480p30` base + `720p5` enhancement (`1.5×` scale) & Callgrind CPU

### 5.1 `480p30 + 720p5` BD-rates (6 `1280×720@30` pool clips × 3 rates)

| §2.6 Comparison (6 `720p30` clips × 3 rates) | PSNR-YUV BD-rate | VMAF v1 BD-rate | MS-SSIM BD-rate | Summary |
|---|---:|---:|---:|---|
| **Base (`op=1`, `480p30`) vs standalone `480p30`** at `S0` bitrate | **+1.15%** | **-1.17%** | **+1.54%** | Near-zero syntax overhead (`-1.4%` to `+4.5%` across clips). |
| **`720p5` frames vs Simulcast `720p5`** at `S1` enhancement bitrate | **-4.81%** | **-7.41%** | **-3.66%** | **SVC beats simulcast across all three metrics** (`-17.0%` PSNR on `kristen_sara`, `-10.2%` on `pan_bdd100`, `-7.5%` on `pan_jaad`). |
| **`720p5` frames vs Single-layer `720p30`** at **total** stream bitrate | **-5.08%** | **-11.64%** | **-1.08%** | Concentrating `S1` bits into `5 fps` `720p` bursts yields sharper `720p` snapshots (`-29.8%` PSNR on `kristen_sara`, `-23.8%` on `wildtrack`). |

### 5.2 Encode CPU (`valgrind --tool=callgrind`, `500 kbps`, `30` frames, x86M Ir / input frame)

| Mode | `pool_wildtrack_cam1` (`crowd`) | `pool_pan_jaad_video_0194` (`pan`) | `pool_kristen_sara_pristine` (`static`) | Mean vs `720p30` (previous) | Mean vs `480p30` (previous) |
|---|---:|---:|---:|---:|---:|
| Single-layer `360p30` | `55.2M` | `77.0M` | `69.4M` | `0.51×` (`0.51×`) | `0.74×` (`0.74×`) |
| Single-layer `480p30` | `76.6M` | `102.0M` | `95.2M` | `0.69×` (`0.69×`) | `1.00×` (`1.00×`) |
| Single-layer `720p30` | `119.1M` | `142.8M` | `132.6M` | `1.00×` (`1.00×`) | `1.45×` (`1.45×`) |
| `L2T1` (`inter_layer = 0`) | `159.5M` | `188.2M` | `164.7M` | `1.30×` (`1.18×`, box `2:1`) | `1.88×` |
| `L2T1` (`inter_layer = 1`, `compound = 0`) | `140.5M` | `201.5M` | `173.3M` | **`1.30×`** (`1.54×`) | `1.88×` (`2.24×`) |
| **`L2T1` (`inter_layer = 1`, `compound = 1`)** | **`141.7M`** (`1.19×`) | **`202.2M`** (`1.42×`) | **`175.2M`** (`1.32×`) | **`1.31×`** (`1.54×` / `1.81×`) | **`1.89×`** (`2.24×`) |
| **`L2T2` (`inter_layer = 1`, `compound = 1`)** | **`138.0M`** (`1.16×`) | **`202.5M`** (`1.42×`) | **`167.9M`** (`1.27×`) | **`1.28×`** (`1.56×` / `1.83×`) | **`1.85×`** (`2.26×`) |
| **`480p30 + 720p5` (`1.5×`)** | **`132.1M`** (`1.11×`) | **`140.4M`** (`0.98×`) | **`124.5M`** (`0.94×`) | **`1.01×`** (`1.89×`) | **`1.46×`** (`2.77×` / `3.72×`) |

Why `L2T1` dropped from `1.54×` to **`1.31×`** (and `480p30 + 720p5` from `1.89×` to **`1.01×`**):
1. **Specialized SIMD Lanczos-3 kernels (`generic.rs`, `resample.rs`):**
   Precomputing `ra * out_w` / `rb * out_w` row offsets in `build_vertical`,
   specializing `groups == 1` (`4` taps) and `groups == 2` (`8` taps) in
   `horizontal_row`, and removing per-pixel slice bounds checks in `column_dot`
   and `vertical_acc` cut `PlaneResampler` instructions by ~`7.5×` (`~43M → ~5.7M`
   Ir/frame on `1280×720 → 640×360`).
2. **`S1` primary = temporal `S1` + gated secondary `S0` + reused startup lookahead:**
   `S1` preserves `try_static_skip` on `720p` stationary blocks, gates the
   inter-layer `S0` reference via `secondary_worth_trying` (`1.25` margin) and
   `ExactPrune`, reuses a single upscaled `S0` luma proxy per TU, and reuses
   `S0`'s scaled startup lookahead on `TU 0` `S1`.
3. **10-byte `ModeInfo` with lazy `mv2_cells` side table:**
   Keeping `ModeInfo` at 10 bytes per 4×4 cell and gating compound trials on
   single-reference competitiveness (`<= 25%` cost gap) keeps compound prediction
   overhead at `< 1%` of encode instructions (`1.30× → 1.31×`) and leaves
   single-layer encoding untouched.

---

## 6. Single-layer cost (off means free)

Single-layer streams are byte-identical to the pre-SVC engine for every
codec and shipped preset. Its instruction cost (x86 callgrind, 31 f
`crowd_mot17_09` 720p CBR 600, Default, vs `28f09a12`): at the merge
(`f0f05d7a`) AV1 +0.68%, H.264 +0.20%; after the follow-up `c4ab9e8c`
(generic MV candidate scan with a `LAST_FRAME`-only instantiation, the
compound vector in `ReferenceChoice::Compound`, no spatial checks on the
single-layer leaf path, compound dispatched before single-reference
prediction) **AV1 +0.29%, H.264 +0.08%**, other codecs within ±0.03%.

The remaining AV1 +0.29% (accepted 2026-11-12) is spread thinly over the
per-block path, each part well under 0.1%: the `encode_block` →
`code_block` call shared with compound blocks, `predict_plane` set-up and
`trellis_block` set-up (inlining shifts now that compound coding shares
these helpers). Further `#[inline]` experiments made it worse; a further
cut would need the single-reference block path specialised apart from the
compound one, not more attribute tuning.

## 7. Known limitations and future work

All review blockers and next-step targets from the initial handoff (`L2T1` `op=0`
BD-rate `<= 20%`, encode CPU `<= 1.4×`, per-layer loss feedback + `S1`-only
repair, compound prediction, static-aware rate split, Lanczos-3 `2:1` base
scaling, Annex A.3 rate/compression checks, and decoder `op` validation) are
complete. Remaining stretch directions:

1. **Per-layer long-term references (free slots `5` and `6`):**
   Now that `acknowledge_layer` and `report_layer_loss` address `(tu_index, spatial_id)`,
   slots `5` and `6` can be wired to per-layer LTR controllers so `ltr.interval > 0`
   can be supported alongside `spatial.layers = 2`.
2. **Distance-weighted and wedge/diff-weighted compound modes (`AV1 §7.11.3.5`):**
   Our compound implementation uses equal-weight `COMPOUND_AVERAGE`
   (`uni_comp_ref = (LAST_FRAME, LAST2_FRAME)`), which requires no extra mask
   signalling. Adding `COMPOUND_DIST` (`enable_jnt_comp`) or `COMPOUND_DIFFWTD`
   could further improve moving-edge blocks at `enhancement_interval > 1`.
3. **Multi-codec spatial SVC:** Extend `SpatialStructure` to VP9 superframes and
   VVC RPR / multi-layer OLS.

---

## 7. SVC chart, AV1 L2 Medium preset and demo (svc-chart, 2026-11-12)

- **Chart:** `eval/nceval/svc_chart.py`, results in
  [docs/results/svc-chart.md](../results/svc-chart.md) (+ `.csv`, `.svg`,
  `svc-chart-timing.json`). Main-chart clips, ladder (plus its low rungs where
  some point lacks overlap with the anchor), 150 frames, one key. Rate = total
  stream (IVF framing excluded; base bytes = OBUs with `spatial_id` 0 or no
  extension); quality = J_real of operating point 0; base layer scored by
  dav1d at the operating point whose idc is spatial 0 / every temporal layer,
  checked against `--layer-md5` (ours) or aomdec (libaom). Every two-layer
  point targets 35% of the total for the base (our encoder then adapts it: it
  ends at ~22%). Results cached under `work/svc-chart/` by identity.
- **libaom reference:** `svc_encoder_rtc` from the pinned v3.15.3
  (`tools/anchors/build_anchors.sh aomsvc`). Quirks: `--frames` is listed but
  not parsed (frames are fed on stdin); long options need `=`; its own
  `--max-q` 52 cannot reach the low rungs (2.4x over target on pan_jaad at
  600 kbps), so `--max-q=63` as aomenc's default; `--test-decode=0`,
  `--drop-frame=0`, `-aq 1` (cyclic refresh, as WebRTC). It writes one IVF
  frame per layer; `merge_temporal_units` joins them per temporal unit. Its
  L2T3 (layering mode 7, 40/20/40 temporal split) is +55% on op 0: its upper
  temporal layers barely refine.
- **Speed (first pass, superseded by §8's paired timing):** callgrind instructions on the main chart's
  three timing clips at 600 kbps, turned into fps through each program's own
  timed single-layer command (ours: AV1 Default; libaom: aomenc rt at the same
  speed). x264 medium executes 90-145 M instructions per frame at 67 fps but
  AV1 Default 100-125 M at 105 fps, so a cross-program instruction ratio would
  be off by ~1.5x. Re-time on a quiet machine before quoting speed hard.
  libaom's SVC example turns off CFL, smooth and filter intra, so its SVC runs
  faster than its own single-layer aomenc command.
- **Preset:** `presets/av1/l2-medium.toml`; in the CLI's preset list, the demo (`svc`),
  landing conformance (L2T1 and L2T3, every operating point, three clips, two
  rates) and `static_recovery.rs` (ignored test, below).
- **Fixed (§9) — reuse term on S1:** after a starved key, the enhancement layer's
  static half stays at 35.9 dB vs 44.4 undisturbed for the rest of a 40-frame
  run, 36.3 with the reuse term off: the term never refines S1. Start at
  `spatial_encode.rs` `plan_spatial_reuse_and_aq` (the S1 key-TU frame is an
  inter frame; check what `rc_key`, `follows` and the per-layer `ReuseTerm`
  see). Un-ignore `av1_svc_presets_recover` when fixed.
- **Parity with libaom:** met on quality by a wide margin (op 0 -41% vs -1%,
  base -4% vs +42% at rt 10); not on speed (~0.65x libaom rt 10's estimated
  fps). Top CPU causes (section 5.2): S1 is a full 720p encode on top of S0
  (1.25x the pixels), the per-TU upscaled S0 proxy and inter-layer
  secondary-reference trials, and compound trials; SVC is ~1.7x single-layer
  AV1 Default by instructions on the timing clips.
- **Demo:** preset "SVC · full + half-size layers (AV1)" and a "Shown layer"
  picker. The decode worker calls `BrowserDecoder.set_operating_point`: down to
  the base at once; up to full size only at the key frame the page requests on
  the switch (S1 predicts from its own earlier pictures, which were not
  decoded meanwhile). `web/tests/svc-operating-points.py` (headless Chromium,
  in `browser_smoke.sh`): op 0, op 1 and a switching decoder equal the native
  decoder's MD5s.

## 8. AV1 L2 Fast and SVC speed levers (svc-fast, 2026-11-12)

- **Preset** `presets/av1/l2-fast.toml`: AV1 Fast's levers + the spatial
  defaults + `spatial.proxy_bilinear = 1` + `spatial.base_box_downscale = 1`.
  Screen (5 chart clips, one per class): AV1 L2 Medium -38.5%, Fast levers -31.6%,
  + bilinear proxy -31.5%, + box downscale -31.4%; AV1 Faster's levers -22.0%
  (they cost SVC far more than single-layer; not used). Full chart: -34.6%
  at 1.15x x264 medium on x86 (77.5 fps) and 42.4 fps on the Jetson, against
  libaom SVC L2T1 rt 10's -0.8% at 1.01x / 30.6 fps.
- **Levers (registered params, default off):**
  - `spatial.base_box_downscale`: the base source by the 2x2 mean
    (`Dsp::downscale_2x`) instead of SIMD Lanczos-3; the downscale was ~14% of
    an AV1 L2 Fast encode (16.6 M instructions per 720p frame). Quality-free
    at Fast on the screen (+0.1 pt); the early +11.7% box penalty (section 4)
    no longer shows. Not screened on AV1 L2 Medium Default yet: a candidate for it.
  - `spatial.proxy_bilinear`: the S1 search proxy of the upscaled base by a
    [1 3]/4 bilinear 2:1 upscale (`source_scale.rs`, safe Rust, unit-tested
    against the direct filter) instead of Lanczos-3: -3.5% instructions,
    quality-free on the screen. Prediction itself is unchanged (AV1 §7.11.3.3).
  - Instructions per frame (crowd_mot17_09, 60 frames, 600 kbps): AV1 L2 Medium 174 M,
    Fast levers 126 M, + proxy 122 M, + box 106 M.
- **Not done (next levers, from the profile):** S1 analysis reuse from S0
  (pyramid and pre-analysis at 360p; the S1 analyzer is ~7% of AV1 L2 Fast),
  a narrower S1 window when the upscaled base predicts well (analysis motion
  is ~5%), and per-layer parameter overrides (the S1 layer config is
  `config.clone()` in `spatial_layer_state`, so S1-only overrides would go
  there). CDEF is ~11% and shared with single-layer.
- **Timing:** `nceval.svc_chart time-host` (x86, under host-timed.sh: each
  point and x264 medium back to back on CPU 14/15, 7 rounds, median per-round
  ratio) and the Jetson through `anchor_chart_timing.py time` with
  `docs/results/svc-chart-plan.json` (`svc_chart plan`; libaom reads the 150-frame
  clip copies there), merged by `svc_chart merge-jetson`. The bridge
  estimates of section 7 overstated libaom (rt 10 L2T1 est. 1.62x, timed
  1.01x): use the timed numbers.

## 9. S1 recovery after a starved key; S1 speed levers tried (svc-reuse, 2026-11-13)

- **Cause 1 (both presets):** a key or repair unit's S1 was analysed against
  slot 0 (`enh_plan.references.link()`: S1 codes only from the upscaled base
  there), which S1's analyzer never holds. Its still runs reset, came back
  only after `still.min_run` frames, and by then the reuse term had nothing
  to restore. Now analysed against S1's own last picture (slot 2); its motion,
  pre-analysis and stillness are kept from that picture's coding decisions
  (`code_spatial_layer`) and feed the reuse term only.
- **Cause 2 (AV1 L2 Fast):** `av1.partial_forward = 2` codes 32x32/64x64
  residuals from their low 16x16 frequencies; an S1 picture coded from the
  upscaled base has nothing else in its residual, so still content stayed at
  the blurred base (32.3 dB undisturbed in `static_recovery.rs`, 44.5 with the
  exact transform). `SpatialLayerFrame.from_base_only` (S1 of key and repair
  units) makes the AV1 backend transform those pictures exactly.
- **Result** (`static_recovery.rs`, starved key at frame 16, static half):
  AV1 L2 Medium 42.4 dB after it (35.9 before; no reuse term 35.3-36.3; undisturbed
  44.4, the stationary-startup anchor, finer than a refinement at S1's inter
  level is priced: offsets reach -12.5 at reuse 16, so `SVC_RECOVERED_DB` is
  2.5); AV1 L2 Fast 47.5 (undisturbed 44.3, 32.3 before). Chart: AV1 L2 Medium
  unchanged (-41.0 / -42.4%); AV1 L2 Fast -35.5% (was -34.6%) at 1.16x x264
  medium (78.4 fps x86, paired). Jetson fps are from the previous build (only
  S1 key-unit pictures changed).
- **Levers tried, not kept:** a light S1 source search (window 1x0, HME 8x2,
  as a `spatial.*` override of S1's analyzer config) *added* 1.0% instructions
  on AV1 L2 Fast (crowd_mot17_09, 60 frames): worse vectors cost more in
  mode decision than the search saved. Base-analysis reuse for S1 (the
  pyramid's half level is the box-downscaled base under
  `spatial.base_box_downscale`): pre-analysis including the pyramid is 2.3%
  of the encode for both layers, so at most ~1.5% to gain; not done.
  Instruction profile of AV1 L2 Fast: S1+S0 coding 81%, source analysis 8%
  (motion search 6%), CDEF ~11% inside coding.
3. **Multi-codec spatial SVC:** VP9 spatial SVC is documented in §7 below; VVC RPR /
   multi-layer OLS remains future work.

---

## 7. VP9 spatial scalability (`L2T1` / `L2T2` / `L2T3` and `480p30 + 720p5`)

Branch `feature/vp9-svc` (worktree `~/nanocodec-data/worktrees/vp9-svc`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/vp9-svc`, built on `svc-merge`).

### 7.1 VP9 superframes, frame signalling, and display semantics

Implemented in [superframe.rs](../../crates/nc-vp9/src/superframe.rs),
[header.rs](../../crates/nc-vp9/src/header.rs), and
[backend.rs](../../crates/nc-vp9/src/backend.rs):

- **Superframe packing & escaping (`VP9 Annex B`, `§B.2`–`§B.3`):**
  - When a temporal unit carries both `S0` and `S1`, `pack_superframe(&[s0, s1])`
    concatenates the two raw VP9 frames and appends the Annex B superframe index:
    marker byte `0b1100_0000 | ((bytes_per_size - 1) << 3) | (count - 1)`,
    followed by `count` little-endian frame sizes (`1..=4` bytes each), and a
    trailing copy of the marker byte.
  - When a temporal unit carries only `S0` (`enhancement_interval > 1` or `S1`
    dropped by rate control), if `S0`'s final byte falls in `0xc0..=0xdf` (the
    Annex B superframe marker range), `escape_single_frame` appends a single `0x00`
    trailing padding byte so `split_superframe`, `vpxdec`, and `ffmpeg` never
    misinterpret the tail of `S0` as a superframe index.
- **Uncompressed header & display semantics (`VP9 §6.2`):**
  - **`S0` (base layer, `spatial_id = 0`):**
    - On key TUs: `KEY_FRAME` (`frame_type = 0`, implicit `refresh_frame_flags = 0xff`),
      `show_frame = 0` when `S1` follows in the same superframe, or `show_frame = 1`
      when `S0` is the only frame in the TU (`fix_single_layer_show_frame` rewrites
      the `show_frame` bit at fixed uncompressed-header bit offset `11` for
      Profile 0 key frames or `3` for inter frames).
    - On inter TUs: `INTER_FRAME` (`frame_type = 1`, `intra_only = 0`),
      `show_frame = 0` when `S1` follows (`1` when `S0` is alone), explicit
      `frame_size` (`frame_size_with_refs = 000`, `VP9 §6.2.5`), and
      `refresh_frame_flags` refreshing `S0`'s temporal slot (`0` or `1`) or
      `INTER_LAYER_SCRATCH_SLOT` (`4`).
  - **`S1` (enhancement layer, `spatial_id = 1`):**
    - Always an `INTER_FRAME` (`frame_type = 1`, `intra_only = 0`, `show_frame = 1`,
      explicit `frame_size`), refreshing `ENHANCEMENT_TEMPORAL_SLOTS` (`2` or `3`).
    - On key TUs (and `S1`-only loss-repair TUs), `S1` sets `ref_frame_idx = [0, 0, 0]`
      (all three active references pointing to `S0`'s slot) and predicts from the
      upscaled `S0` reconstruction via `VP9 §6.5.1`.
    - On normal inter TUs with `spatial.inter_layer = 1`, `S1` assigns its previous
      `S1` temporal reference to `LAST_FRAME` (`ref_frame_idx[0]`) and the same TU's
      `S0` slot to `GOLDEN_FRAME` (`ref_frame_idx[1]`), coding `single_ref_p1` /
      `single_ref_p2` per block (`VP9 §6.4.14`).
  - **Why `error_resilient_mode = 1` (`VP9 §6.2.4`) + forward probability updates (`VP9 §6.3.4`) are used on spatial frames:**
    - Standard single-state VP9 decoders (`vpxdec`, `ffmpeg`) keep one global
      `prev_mip` (`previous_mvs`) and `last_width`/`last_height`. On a full
      subscriber (`op = 0`), `S0` (`640×360`) and `S1` (`1280×720`) alternate inside
      each superframe so `size_changed == true` on every frame (`use_prev_frame_mvs == false`),
      whereas on a base-only subscriber (`op = 1`, after `strip_superframe_to_base`
      drops `S1` and rewrites `S0`'s `show_frame = 1`), `size_changed == false` on
      `S0`. Setting `error_resilient_mode = 1` guarantees `use_prev_frame_mvs = 0`
      and cleared `last_segment_map` in both subscribers so `S0` decodes
      bit-identically whether or not `S1` was stripped.
    - Because `error_resilient_mode = 1` invokes `vp9_setup_past_independence` in
      the decoder (resetting probabilities to `FrameContext::default()` before
      reading the compressed header), `Vp9Backend` maintains per-layer
      backward-adapted probabilities in `LayerGrids::adapted_context` for RD mode
      and token pricing and bridges the difference from `FrameContext::default()` in
      `end_frame` using forward probability updates (`CoefUpdates::choose` plus
      `choose_mode_updates` across all `MODE_SLOTS = 211` partition, intra/inter
      mode, reference, switchable filter, transform size, and MV probability slots
      in the compressed header).

### 7.2 8-slot VP9 reference map and scaled reference prediction (`VP9 §6.5.1`)

- **Reference slot map (`ref_frame_map[8]`):**
  Uses the shared engine constants from [spatial.rs](../../crates/nc-encoder/src/spatial.rs):
  - Slots `0, 1` (`BASE_TEMPORAL_SLOTS`): `S0` temporal hierarchy (`0` in `L2T1`/`L2T2`, `0, 1` in `L2T3`).
  - Slots `2, 3` (`ENHANCEMENT_TEMPORAL_SLOTS`): `S1` temporal hierarchy.
  - Slot `4` (`INTER_LAYER_SCRATCH_SLOT`): refreshed by disposable top-temporal-layer `S0` frames when `S1` follows in the same TU.
  - `S0` `KEY_FRAME` refreshes all 8 slots (`0xff`); `S1` on that key TU immediately overwrites `ENHANCEMENT_TEMPORAL_SLOTS` with the full-resolution `S1` reconstruction.
- **Scaled reference prediction (`VP9 §6.5.1`, [mc/mod.rs](../../crates/nc-dsp/src/mc/mod.rs), [inter_pred.rs](../../crates/nc-vp9/src/inter_pred.rs)):**
  - `Dsp::vp9_convolve_scaled` implements normative `VP9 §6.5.1` 16-bit fixed-point
    coordinate scaling (`SCALE_SUBPEL_BITS = 16`, `x_step_q4 = (ref_w * 16) / w`,
    `subpel_x_q4 = (x0 * ref_w * 16) / w + ((mv_col * ref_w * 2) / w)`) with the
    4-family×16-phase 8-tap filter tables (`Regular`, `Smooth`, `Sharp`, `Bilinear`)
    and zero per-block heap allocations (`InterScratch` in encoder and decoder).
  - Tested for bit-exactness across `2:1`, `1.5:1`, and arbitrary ratios against
    `vpxdec` and `ffmpeg` in `landing_conformance.py --codecs vp9` and
    `syntax_stress.py --codecs vp9 --spatial --seeds 1-48`.

### 7.3 Layer-id sidecar, superframe stripping, and APIs

Unlike AV1 (`obu_extension_header`), VP9 carries no in-bitstream `(spatial_id, temporal_id)`
fields. Layer metadata and operating-point stripping are exposed across all four
surfaces:

- **Rust (`nc-encoder`, `nc-vp9`):**
  - `Packet::layer: Option<PacketLayer>` (`spatial_id`, `temporal_id`, `is_superframe`)
    and `Packet::layer_frames: Vec<SpatialLayerFrame>`.
  - `nc_vp9::strip_superframe_to_base(packet)` strips a `[S0, S1]` superframe to a
    standalone `S0` frame with `show_frame = 1` (and escapes `0xc0..=0xdf` tails).
  - `Vp9Decoder::set_operating_point(op)`, `decode_optional`, `decode_with_layer`,
    `decode_all_layers`, and `decode_shown`.
- **C API (`nc-capi`, [nanocodec.h](../../crates/nc-capi/include/nanocodec.h)):**
  - `nc_packet_spatial_id(const NcPacket *)` and `nc_packet_temporal_id(const NcPacket *)`
    (returning `-1` on single-layer packets).
  - `nc_extract_operating_point(NcCodec, const uint8_t *, size_t, uint8_t op, uint8_t *out, size_t cap, size_t *out_len)`
    and `nc_decoder_set_operating_point(NcDecoder *, uint8_t op)`.
- **WASM (`nc-web`):**
  - `BrowserEncoder::last_packet_spatial_id()`, `last_packet_temporal_id()`,
    `extract_vp9_base_layer(packet)`, and `BrowserDecoder::set_operating_point(op)`.
- **CLI (`nc-cli`):**
  - `nanocodec encode --codec vp9 --scalability L2T1|L2T2|L2T3` (and `--spatial-layers 2`).
  - `nanocodec extract --input in.ivf --output out.ivf --operating-point 0..3 [--Temporal-max-tid T]`
    (supports both AV1 OBU and VP9 superframe IVF containers, rewriting IVF header
    dimensions to the base layer size when `op >= 1`).
  - `nanocodec decode --operating-point N --all-layers 0|1` and `nanocodec session --operating-point N`.

### 7.4 VP9 verification matrix (§3 of brief)

| Verification gate | Scope | Result |
|---|---|---|
| `spatial.layers = 1` byte-identity (§3.2) | vs `svc-merge` (`34aa9b09`), all 6 codecs × (`default`, `<codec>-fast`), 60 frames across all 14 feature cases (`108` total combinations) | **108 / 108 combinations SHA-256 byte-identical** |
| `landing_conformance.py --codecs vp9` (§3.3) | Single-layer presets + `L2T1`, `L2T2`, `L2T3` (3 clips × 2 rates) + `480p30 + 720p5` (2 clips × 2 rates) + 2 `--frame-drop` cases (`44` streams total). Full stream (`op=0`), stripped base stream (`op=1`), and `--all-layers 1` verified bit-exact across `vpxdec`, `ffmpeg`, and `nanocodec decode` | **44 / 44 streams bit-exact in every decoder** |
| `syntax_stress.py --codecs vp9 --spatial --seeds 1-48` (§3.5) | 48 seeds × 4 geometries (`192` streams): even seeds sweep all 21 `(1.25×, 1.5×, 2×) × interval 2..8` sparse spatial combinations; odd seeds cycle `L2T1`, `L2T1` (`inter_layer=0`), `L2T2`, `L2T3`. Verified at `op=0`, stripped `op=1`, and `--all-layers 1` against `vpxdec` and `ffmpeg` | **192 / 192 streams bit-exact in every decoder** |
| Closed-loop `losssim.py` (§3.6) | `fit_pan_jaad_0127` & `external_nyc_crowd_720p` (`90 f`, `800 kbps`, `L2T2`, Gilbert-Elliott loss at `op=0` and `op=1`) | **0 corrupt frames, 0 decode errors, 0 frozen frames, 0 mismatches, 0 keyframe resets (`enhancement_repairs > 0`)** |
| C API & Browser/WASM (§3.4) | `./tools/ci/capi_check.sh`, `node web/tests/vp9-wasm-smoke.mjs`, `python3 web/tests/browser-product-smoke.py` | **PASS** |

### 7.5 Streamed VP9 SVC evaluation (`10` stratified pool clips × `3` rates, `150` frames)

Measured on the same 10 stratified pool clips (`30` clip-rate points) and compared
against both single-layer `nanocodec` VP9 Default and `libvpx v1.16.0`'s reference
spatial SVC encoder (`examples/vp9_spatial_svc_encoder`, 1-pass CBR `--FirstPass=0`
`-sp 7 -aq 0 -bl 1` at matched `L2T1`/`L2T2` modes, `35%/65%` layer bitrates, and
`150`-frame keyframe interval):

| Comparison | Clips | PSNR-YUV BD-rate | VMAF v1 BD-rate | MS-SSIM BD-rate | Summary |
|---|---:|---:|---:|---:|---|
| **`nanocodec` VP9 `L2T1` (`op=0`) vs `libvpx` `vp9_spatial_svc_encoder` `L2T1`** | 10 | **`-45.20%`** | **`-40.42%`** | **`-39.47%`** | **`nanocodec` VP9 SVC uses 45.2% fewer bits than `libvpx`'s spatial SVC encoder at equal PSNR** (`-40.4%` VMAF), beating `libvpx` on every clip (`-33.2%` to `-57.9%`). |
| **`nanocodec` VP9 `L2T2` (`op=0`) vs `libvpx` `vp9_spatial_svc_encoder` `L2T2`** | 10 | **`-54.46%`** | **`-49.50%`** | **`-48.24%`** | **`nanocodec` VP9 `L2T2` uses 54.5% fewer bits than `libvpx` `L2T2`** (`-49.5%` VMAF). |
| **`nanocodec` VP9 `op=1` base vs `libvpx` `op=1` base** (at native `S0` size) | 10 | **`-45.08%`** | **`-39.47%`** | **`-41.13%`** | **`nanocodec` base layer uses 45.1% fewer bits than `libvpx`'s base layer**. |
| `libvpx` `vp9_spatial_svc_encoder` `L2T1` vs `nanocodec` single-layer `720p30` | 10 | `+122.69%` | `+103.57%` | `+105.38%` | Reference `libvpx` spatial SVC overhead vs our single-layer VP9 Default. |
| **`nanocodec` VP9 `L2T1` (`op=0`) vs single-layer full-size at total bitrate** | 10 | **`+30.70%`** | **`+30.63%`** | **`+32.12%`** | Improved by `-5.42 pp` PSNR (`-5.58 pp` VMAF) via forward mode/MV probability updates (`+19.46%` on `smoke_sauna`, `+20.97%` on `otw_homes`, `+21.75%` on `wildtrack`, `+23.11%` on `chad`). |
| **`nanocodec` VP9 `L2T2` (`op=0`) vs single-layer full-size at total bitrate** | 10 | **`+34.91%`** | **`+36.07%`** | **`+34.44%`** | 2 spatial × 2 temporal layers (`4` operating points). |
| **`nanocodec` VP9 `op=1` base vs standalone half-size** (native `360p` / display `720p`) | 10 | **`+3.97%`** / **`+4.53%`** | **`+7.36%`** / **`+4.80%`** | **`+6.67%`** / **`+4.91%`** | Low base-layer overhead (`+1.58%` PSNR / `-15.49%` MS-SSIM on `wildtrack`, `-0.92%` VMAF on `chad`, `-1.77%` PSNR on `otw_homes` at display size). |
| **`L2T1` `inter_layer = 0` vs `inter_layer = 1`** | 10 | **`+29.49%`** | **`+29.89%`** | **`+33.50%`** | Disabling `VP9 §6.5.1` inter-layer prediction costs **`+29.5%`** more bits (`+39.3%` on `ducks_take_off`, `+38.7%` on `smoke_sauna`, `+35.4%` on `wildtrack`). |
| `L2T1` `base_rate_share = 0.25` vs `0.35` (`op=0` full) | 10 | `+0.11%` | `-0.62%` | `+1.09%` | Near-neutral on `op=0` while `0.35` provides substantially better `op=1` base quality. |
| `L2T1` `base_rate_share = 0.45` vs `0.35` (`op=0` full) | 10 | `+3.11%` | `+2.29%` | `+3.78%` | `0.35` remains the optimal default. |
| **`480p30 + 720p5` (`1.5×`) base (`op=1`) vs standalone `480p30`** | 6 (`720p30`) | **`+7.81%`** | **`+7.74%`** | **`+8.81%`** | Base `480p30` stream vs standalone `480p30` at matched `S0` bitrate. |
| **`480p30 + 720p5` (`1.5×`) `720p5` frames vs Simulcast `720p5`** at `S1` rate | 6 (`720p30`) | **`+4.38%`** | **`-2.03%`** | **`+0.77%`** | **SVC beats simulcast on VMAF (`-2.03%`)** at matched enhancement bitrate (`-14.0%` PSNR / `-26.5%` VMAF on `kristen_sara`, `-6.0%` VMAF on `pan_bdd100`). |
| **`480p30 + 720p5` (`1.5×`) `720p5` frames vs Single-layer `720p30`** at total rate | 6 (`720p30`) | **`+9.87%`** | **`-0.98%`** | **`+12.64%`** | **Matches/beats single-layer `720p30` on VMAF (`-0.98%`)** on the enhanced `720p` frames (`-22.2%` PSNR / `-32.7%` VMAF on `kristen_sara`). |

#### Encode CPU (`valgrind --tool=callgrind`, `500 kbps`, `30` frames, x86M Ir / input frame)

| Mode | `pool_wildtrack_cam1` (`crowd`) | `pool_pan_jaad_video_0194` (`pan`) | `pool_kristen_sara_pristine` (`static`) | Mean vs `720p30` | Mean vs `480p30` |
|---|---:|---:|---:|---:|---:|
| Single-layer `360p30` | `58.7M` | `78.2M` | `76.3M` | `0.50×` | `0.73×` |
| Single-layer `480p30` | `76.4M` | `99.1M` | `99.6M` | `0.68×` | `1.00×` |
| Single-layer `720p30` | `121.2M` | `148.2M` | `147.5M` | `1.00×` | `1.47×` |
| **`nanocodec` VP9 `L2T1`** | **`158.7M`** (`1.31×`) | **`215.5M`** (`1.45×`) | **`197.9M`** (`1.34×`) | **`1.37×`** (`<= 1.4×` target) | **`2.01×`** |
| **`nanocodec` VP9 `L2T2`** | **`160.3M`** (`1.32×`) | **`215.5M`** (`1.45×`) | **`197.8M`** (`1.34×`) | **`1.37×`** | **`2.01×`** |
| **`nanocodec` VP9 `480p30 + 720p5`** | **`137.4M`** (`1.13×`) | **`166.5M`** (`1.12×`) | **`162.8M`** (`1.10×`) | **`1.12×`** | **`1.64×`** |
| `libvpx` `vp9_spatial_svc_encoder` `L2T1` (`-sp 7`) | `151.0M` (`1.25×`) | `181.0M` (`1.22×`) | `182.7M` (`1.24×`) | `1.24×` | `1.81×` |

### 7.6 Architectural analysis of the VP9 vs AV1 SVC gap and next steps

While `nanocodec` VP9 spatial SVC meets the `<= 1.4×` CPU target (`1.37×`), achieves
`+3.97%` native base overhead, beats `480p30 + 720p5` simulcast on VMAF (`-2.03%`),
and beats `libvpx`'s `vp9_spatial_svc_encoder` by **`-45.2%` to `-54.5%` BD-rate**,
its full-layer `L2T1` BD-rate against single-layer VP9 Default is **`+30.70%` PSNR /
`+30.63%` VMAF** (`+19.5%` to `+23.1%` on stationary/crowd clips, `+35.9%` to
`+43.6%` on fast panning/handheld clips), compared to `+19.01%` in AV1. Three
VP9-specific bitstream constraints explain the ~`11.7 pp` gap between VP9 and AV1:

1. **Mandatory `error_resilient_mode = 1` (`VP9 §6.2.4`) disables temporal MV candidates (`prev_mip`) and resets probability tables on every spatial frame:**
   - In AV1, `primary_ref_frame` explicitly selects which reference slot's CDFs and
     motion field (`setup_past_independence` is not needed) to inherit, so `S0`
     inherits `S0`'s previous CDFs/MVs and `S1` inherits `S1`'s previous CDFs/MVs
     even when `S0` and `S1` have different resolutions.
   - In VP9, `vpxdec` and `ffmpeg` maintain only **one** global `prev_mip` and
     `last_width`/`last_height`. Without `error_resilient_mode = 1`, `S0` sees
     `size_changed == true` on a full receiver (`op=0`, where `S1` preceded `S0`)
     but `size_changed == false` on a stripped base receiver (`op=1`, where `S0`
     preceded `S0`), causing `mvref::find`'s co-located temporal MV candidate to
     diverge between `op=0` and `op=1`.
   - With `error_resilient_mode = 1`, `use_prev_frame_mvs` is forced to `0` on
     both layers (losing temporal MV projection on panning/handheld sequences like
     `pan_jaad` and `handheld_mot17`), and every frame starts from
     `FrameContext::default()` in the decoder. Although our compressed-header
     forward updates (`CoefUpdates::choose` + `choose_mode_updates` over all `211`
     mode/MV slots) recover **`-5.4 pp`** of that loss, each updated probability in
     VP9 pays a mandatory 7-bit `vp9_write_prob_diff_update` cost
     (`PROB_UPDATE_PREC = 252`), so moderate-count symbols cannot clear the 7-bit
     threshold and remain at `FrameContext::default()`.
2. **No sign-bias-free compound inter-layer + temporal prediction:**
   - AV1's unidirectional compound prediction (`uni_comp_ref = (LAST_FRAME, LAST2_FRAME)`)
     blends `S1`'s temporal reference and upscaled `S0` with equal weights.
   - In VP9 (`§6.4.13`), compound prediction is only allowed between two references
     with opposite `ref_frame_sign_bias`, which flips MV signs on one reference and
     lacks `uni_comp_ref`.
3. **Next steps to close the remaining gap on panning clips:**
   - **Compound `(LAST_FRAME + GOLDEN_FRAME)` with `ref_frame_sign_bias[GOLDEN] = 1`:**
     Add compound `LAST + GOLDEN` mode coding in `Vp9Backend` (negating the MV sign
     in `mvref::find` when `sign_bias` is set on `GOLDEN_FRAME`) so `S1` blocks can
     blend temporal `S1` and upscaled `S0` just as `Av1Backend` does.
   - **Non-`error_resilient` `S1` frames using dedicated `frame_context_idx` (`1..=3`):**
     While `S0` must keep `error_resilient_mode = 1` so `strip_superframe_to_base`
     decodes identically to `op=0`, `S1` is only ever decoded when `S0` was also
     decoded in the same superframe. Assigning `S1` its own `frame_context_idx = 1`
     with `error_resilient_mode = 0` (`reset_frame_context` on `S0` only) allows
     `S1` to retain full backward-adapted probabilities across frames without paying
     the 7-bit per-slot forward update cost.

### 7.7 Merge review (VP9 Faster agent, 2026-11-13)

Merged onto `variance-integration` as three cherry-picked commits plus two
review commits (conflicts: the decoder's block scratch and the chroma
error-gap offset, whose per-frame ratio now lives in `LayerGrids`).

Fixed in the review:
- The `S1` DC-intra skip and intra gate in `spatial_encode.rs` applied to
  every codec (it moved AV1 SVC's streams): now the engine parameter
  `spatial.enhancement_intra_gate` (`EnhancementIntra`), off by default and
  on in VP9's `DEFAULT_PARAMS`. AV1 L2T1 streams are again identical to
  `variance-integration`.
- `reference_scale_allowed` had VP9 §7.2's bounds swapped (libvpx
  `valid_ref_frame_size`); the encoder keeps its verified 2:1 limit
  (`MAX_SPATIAL_UPSCALE`).
- A key frame now restarts the spatial pricing context
  (`FrameContext::keep_unupdated_defaults`); compressed-header mode slots
  and superframe marker fields are named; one `write_superframe_index`;
  `strip_superframe_to_base` reads `show_frame` from the first header bits
  of a single-frame packet and no longer guesses a 640 width for frames
  sized from a reference; `pack_spatial_tu` no longer swallows a header
  error.
- Single-layer cost: `end_frame` borrows the context (no per-frame clone),
  `mvref::find` skips the different-reference pass when no neighbour uses
  the other reference, mode decisions are recorded by slot (and counted)
  only with spatial layers, same-size references skip the scale factors.

Deferred (owner: VP9 encoder speed):
- Single-layer cost resolved after the merge (VP9 Faster agent): per-block
  reference bits, one prediction dispatch, branch-free mode records:
  Default -0.01%, Fast +0.10% x86 instructions vs the tree before VP9 SVC.
- `droppable: true` on every `S1` (it does break `S1`'s own chain; rename
  or derive as for `S0`); `HeldReference`/`ReferenceStore` duplicate
  nc-av1's `reference_store.rs` (move to nc-encoder); `vp9_convolve_scaled`
  zeroes an 8.5 KB stack buffer per call (`S1` scaled path only).
- Base-only decoding strips any superframe to its first frame; for
  third-party streams (hidden ARF superframes) it should check that the
  frames differ in size.

## 10. VP9 SVC as its own target: presets, chart, demo, tuner (vp9-svc-promote, 2026-11-13)

- **Presets:** `presets/vp9/l2-medium.toml` (VP9 Default + the spatial defaults) and
  `presets/vp9/l2-fast.toml` (VP9 Fast's levers + `spatial.proxy_bilinear` +
  `spatial.base_box_downscale`), in the CLI list, the demo's svc / svc-fast,
  landing conformance (the spatial-preset cases: L2T1 and L2T3, full stream
  and stripped base by vpxdec, ffmpeg and ours) and `static_recovery.rs`.
- **Exact transform on S1 from the base (`nc-vp9` `coding_from_base_only`):**
  as AV1's §9 fix, an enhancement picture coded from the upscaled base only
  (key / repair unit) skips `vp9.partial_forward`, the pre-transform zero
  test and the non-RD skip. VP9 L2 Fast's undisturbed static half went from
  32.4 dB (the blurred base) to 43.2.
- **Recovery:** after a starved key VP9 L2 Medium refines the static half to 40.3 dB
  (32.2 without the reuse term) against 44.5 undisturbed, the
  stationary-startup anchor; the bound is 4.5 dB for VP9 (2.5 for AV1).
  No single Fast lever explains why VP9 L2 Fast reaches 46.6 (each moved
  alone: 39.6-40.8). Open: why VP9 Default's S1 refinement stops short.
- **Chart rows** (8 clips: libvpx's rate floor leaves static_cam29 and
  handheld_mot17_10 without overlap, so every point loses them; AV1's rows
  were re-measured on this build, their speeds are the earlier builds'):
  VP9 medium L2T1 -35.5% (base +11.8%, 54.8 fps x86 / 22.0 Jetson), L2T3 -38.7%
  (+4.9%), VP9 L2 Fast -30.3% (+30.6%, 68.8 / 33.4 fps), VP9 simulcast
  -29.6%, VP9 Default single layer -50.1%. libvpx `vp9_spatial_svc_encoder`
  (CBR, `-aq 3`, q 2-63, inter-layer on) rt 9 +27.4% (base +108%, 72.4 / 37.6
  fps), rt 7 +30.3%. libvpx codes every layer with show_frame = 1: ffmpeg
  outputs both pictures of each superframe (`ffmpeg_vp9_shown_md5s` takes the
  top one) and its base stream is each superframe's first frame. The base
  layer is VP9's weak point: VP9 L2 Fast's box downscale is a candidate to
  drop or tune (it was free for AV1).
- **Tuner:** SVC presets tune like any preset; every CBR point of a
  two-layer setting carries its base layer (`nceval.cbr` + `nceval.svcbase`),
  and the base-layer J is a guard (`jreal.SVC_BASE_GUARD_PCT`, +2 %) in
  single-point trials, full-ladder summaries, screens and levels. See
  handoff/tuning.md "Spatial SVC presets".
- **Demo:** VP9 has `svc: true` in `web/codecs.js`; the worker's switch is
  `BrowserDecoder.set_operating_point` (VP9: base-only decoding of the
  superframes), up to full size at the requested key.
  `web/tests/svc-operating-points.py` checks AV1 and VP9.


## 11. VP9 SVC: per-layer probability contexts (vp9-svc-opt, 2026-11-13)

- **Cause:** every VP9 spatial frame was error resilient, so both layers
  restarted from the default probabilities each frame (forward updates
  bridged only part of it). Forcing that on single-layer 360p VP9 Default
  costs 2.6-18% bytes at equal quantizer (crowd / pan / static / bodycam,
  q 120 and 180; most at low rates, where the base layer lives).
- **Structure now** (`nc-vp9` `BackendSpatial::context_use`,
  `superframe.rs`): each layer keeps its own context (`frame_context_idx`
  = spatial id) with backward adaptation, as a single-layer stream does.
  Every operating point still decodes each frame identically:
  - `S0` is always hidden and refreshes a slot (an empty refresh takes
    the scratch slot 4). A unit without `S1`, and the base-only stream
    (`strip_superframe_to_base`), are `[S0, show_existing_frame]`. So
    `use_prev_frame_mvs` is 0 in every decoder (the previous frame is
    hidden or of the other size); rewriting `S0` shown, as before, would
    let a base-only decoder use vectors a full decoder cannot. The
    base-only stream pays 5-6 B a unit for it; `svcbase.vp9_base_bytes`
    counts them in the chart's base rate.
  - Temporal layers above 0 read their layer's context but never refresh
    it, so a dropped one leaves no trace. The base's first T0 picture
    after a key does not refresh either: whether it adapts at the after-key
    rate depends on whether the receiver decoded the key unit's `S1`.
  - An `S1` repair (coded afresh outside a key unit) is error resilient,
    which resets every context of receivers of both layers, so the base's
    pictures are error resilient too, up to and including its next
    temporal-layer-0 one (with temporal layers, a T1 base picture alone
    left T0-only receivers out of step: landing conformance, L2T2 with a
    lost `S1`).
  - Adaptation starts from the forward-updated probabilities
    (`FrameContext::adapted_from_coded`): a key frame's forward-updated tx
    and skip probabilities persist, as in libvpx's `cm->fc`. Without this,
    the next base frame failed to decode.
  - Segmentation on spatial frames is standalone (explicit ids, features
    always sent). Inter frames take their size from a same-layer reference
    (`found_ref`, 4 B a frame).
- **Pool screen** (VP9 L2 Medium params, both builds): L1 -10.5% [-12.1, -9.9]
  n 24, L2 -9.6% [-10.4, -9.0] n 48, L3 BETTER -9.9% [-10.4, -9.4] n 127
  (L2+L3 pooled).
- **Checks:** single-layer streams byte-identical (6 codecs x 5 configs);
  conformance gate (vpxdec, ffmpeg, ours at every operating point) on
  L2T1, L2T3, VP9 L2 Fast, 480p30 + 720p5, `inter_layer = 0` and
  frame-dropping L2T3; `losssim` L2T1 / L2T3 with enhancement loss, all-layer
  loss and base-only receivers: 0 corrupt frames, 0 decode errors, 0
  mismatches, repairs without keys.
- **Static recovery** (`static_recovery.rs`): the reuse term asks for the same
  refinement as in AV1 L2 Medium (-10.9 QP units at the same reuse count). VP9's
  `S1` codes the 128x64 test at q 145-155 (AV1 125-139), so the priced
  refinement lands at q ~76 (AV1 ~53): 41.0 dB against the 44.5 anchor
  (40.3 before). The bound is now 4.0 dB. The same test single-layer puts VP9
  and AV1 at similar q (110 / 117); in SVC, VP9's `S0` takes ~50% of the
  bits at q ~95, against AV1's 40% at q ~31. Open: the rate split on small
  pictures (frame headers are ~15 B uncompressed + 3 B compressed, near
  the syntax minimum; the loop-filter deltas are off and nothing is
  resent).
- **Chart** (landed `e8c931d8`, VP9 rows re-measured; speeds not re-timed):
  VP9 medium L2T1 -40.9% (was -35.5%), base -2.0% (+11.8%); L2T3 -42.4%
  (-38.7%), base -3.9% (+4.9%); VP9 L2 Fast -35.2% (-30.3%), base +16.4%
  (+30.6%). L2T1 op 0 against single-layer VP9 Default on the chart's 11
  clips (with low rungs): BD-J +25.4% (PSNR-YUV +26.4%), was +38.6%
  (+39.0%). Target <= 20%: next levers are compound `S0`/`S1` prediction
  through sign bias (VP9 §6.4.13), VP9 L2 Fast's base (box downscale), and
  the small-picture rate split.
- **Base share 0.30 for VP9 L2 Medium** (`53890097`): pool L3 J -0.58% [-0.92,
  -0.14] n 127, base guard +0.56%; long-horizon check passes (J +1.07% mean:
  static chirla +4.7%, crowd / pan -0.8%). The gain is the nominal cap on
  moving content; static scenes already sit at the adaptive floor
  (`MIN_ADAPTIVE_BASE_SHARE`) and lose a little through the key unit's base.
  On the chart's 8 shared clips it is neutral (L2T1 -40.9% -> -40.7%, base
  -2.0% -> -0.7%; 11 clips: J -0.76%, static +5-6%, others -1 to -4%).
- **Chart re-timed** (both platforms, `53890097`): VP9 medium L2T1 22.3 / 56.2
  fps (Jetson / x86), L2T3 23.4 / 58.8, VP9 L2 Fast 33.7 / 74.2.
- **Probed, not adopted:** a parameter for the anchor of `S1`'s key-unit
  picture (VP9's costs 30% more than AV1's at the same q: 40.6 vs 31.2 KB,
  crowd 500 kbps; VP9 inter blocks are DCT only): L1 medians 0 at +4 / +12 /
  +20 (the anchor rarely binds on the pool), reverted.
  `spatial.enhancement_intra_gate = 0`: neutral. VP9 L2 Fast without the box
  downscale: op 0 neutral, base -5.2%, a speed trade (tuning.md).
- **Parked:** compound `S0`/`S1` prediction (VP9 §6.4.13 sign bias): the VP9
  encoder has no compound syntax yet (our decoder parses it); AV1 SVC's
  compound was worth -0.7 points.


## 12. Three-layer AV1 spatial SVC (`L3T1` / `L3T2` / `L3T3`, `180p + 360p + 720p`)

Branch `feature/av1-svc3` (worktree `~/nanocodec-data/worktrees/av1-svc3`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/av1-svc3`, branched from
`variance-integration` at `ac75f36d`). No `presets/av1/l3-medium.toml` was added
(all evaluations and conformance harnesses drive `--scalability L3T1|L3T2|L3T3`
or `--param spatial.layers=3` directly; VP9, shipped presets, `svc_chart.py`,
and `web/*` remain untouched).

### 12.1 Configuration and operating-point signalling

Registered in [params.rs](../../crates/nc-encoder/src/params.rs) and validated
via `SpatialConfig::from_encoder_config_max(&config, backend.max_spatial_layers())`
(`3` on AV1, `2` on VP9, `1` on all other codecs) in
[spatial.rs](../../crates/nc-encoder/src/spatial.rs):

| Parameter | Default | Range | Meaning |
|---|---:|---:|---|
| `spatial.layers` | `1` | `1–3` | Spatial layer count (`1` = flat single-layer, `2` = `S0 + S1`, `3` = `S0 + S1 + S2` on AV1). |
| `spatial.s0_scale` | `0.25` | `0.125–1.0` | Linear scale of `S0` relative to `S2` when `spatial.layers == 3` (`320×180` at `1280×720`; exact `0.25` chains `half_size(half_size(full))` so each adjacent `2:1` step hits the fast polyphase / `§7.11.3.3` path). |
| `spatial.s1_scale` | `0.50` | `0.25–1.0` | Linear scale of `S1` relative to `S2` when `spatial.layers == 3` (`640×360` at `1280×720`). Each step (`S0 -> S1`, `S1 -> S2`) is checked against `AV1 §7.11.3.3` (`<= 16×` upscale, `<= 2×` downscale, non-decreasing dimensions). |
| `spatial.s0_rate_share` | `0.08` | `0.05–0.60` | Nominal CBR target bitrate cap for `S0` (`180p`) in 3-layer mode. |
| `spatial.s1_rate_share` | `0.26` | `0.10–0.70` | Nominal CBR target bitrate cap for `S1` (`360p`) in 3-layer mode (`s0_rate_share + s1_rate_share <= 0.90`; `S2` receives the remaining `0.66` plus unspent lower-layer bits). |

CLI & decoder surfaces:
- `nanocodec encode --scalability L3T1|L3T2|L3T3` maps to `spatial.layers = 3`
  and `temporal_layers = 1|2|3`.
- Sequence header `operating_points_cnt_minus_1` (`AV1 §5.5.1`, `§6.4.1`) lists
  all `3 × T` `(spatial, temporal)` subsets highest quality first (`3` in `L3T1`,
  `6` in `L3T2`, `9` in `L3T3`), with spatial bits `0b0111 << 8` (`op` for `S0+S1+S2`),
  `0b0011 << 8` (`S0+S1`), and `0b0001 << 8` (`S0`), each validated against
  `AV1 Annex A.3` (`MaxPicSize`, `MaxHSize`, `MaxVSize`, `MaxDisplayRate`,
  cumulative `MaxDecodeRate`, `MaxHeaderRate`, `MaxBitrate`, `MinCompRatio`).
- Every coded picture carries `obu_extension_header(temporal_id, spatial_id = 0..=2)`
  (`AV1 §5.3.3`), explicit `frame_width_minus_1` / `frame_height_minus_1` with
  `render_and_frame_size_different = 0` per layer (`AV1 §5.9.5`, `§6.8.6`), and
  `show_frame = 1` (`AV1 §7.5`, `§7.18`).
- `Av1Decoder`, `nanocodec decode --operating-point N --all-layers 0|1`,
  `nanocodec extract --spatial-layers 1|2|3`, C API (`NC_MAX_OPERATING_POINTS = 32`,
  `nc_decoder_set_operating_point`, `nc_receiver` per-layer `(tu, spatial_id)` tracking
  for `0..3`), and `nc_web::BrowserDecoder` decode all `1..=9` operating points
  and report each output picture's `(width, height, spatial_id, temporal_id)`.

### 12.2 Cascaded `S0 -> S1 -> S2` prediction and 8-slot AV1 DPB map

`SpatialSession` ([spatial_encode.rs](../../crates/nc-encoder/src/spatial_encode.rs))
generalizes to `N` layers (`parked: Box<[Option<LayerState>]>`, indexed `0..num_layers`),
swapping `Encoder`'s active single-layer state in and out per layer and keeping
`Av1Backend::spatial: Option<Box<BackendSpatial>>` (`None` on single-layer so
`Av1Backend` struct layout stays a single pointer check on the single-layer hot path).

**Why `S2` predicts from `S1` + earlier `S2` and NOT directly from `S0`:**
Although `AV1 §6.8.6` / `§7.11.3.3` permits up to `16:1` reference upscaling (so a
direct `4:1` `S0 -> S2` link would be syntactically legal), `S2` intentionally
references only reconstructed `S1` (`LAST2_FRAME`) and earlier `S2` (`LAST_FRAME`):
1. `S1` (`360p`) already reconstructs upscaled `S0` plus `360p` mid-frequency
   residual detail, so `2:1` `S1 -> S2` strictly dominates `4:1` `S0 -> S2`.
2. Adding a third active reference on `S2` would pull `S2` out of the shared
   engine's fast two-reference (`Primary` + `Secondary`, 1-bit `single_ref_p1`)
   mode-decision path and require building a second `720p` upscaled proxy per TU.
3. Matches `libaom` `examples/svc_encoder_rtc.cc` `set_layer_pattern` (`case 6` =
   `L3T1`, `case 8` = `L3T2`, `case 9` = `L3T3`).

**8-slot AV1 DPB partition (`AV1 §7.20`, `spatial_pool_slots(3) = 8`):**

| Slot(s) | Constant / Helper | Owner & lifecycle in `L3T1` / `L3T2` / `L3T3` |
|---|---|---|
| `0, 1` | `BASE_TEMPORAL_SLOTS` (`layer_temporal_slots(0)`) | `S0` (`180p`) temporal hierarchy (`0` for `T0` in `T1`/`T2`/`T3`; `1` for `T1` in `L3T3`). Never written by `S1` or `S2`. |
| `2, 3` | `ENHANCEMENT_TEMPORAL_SLOTS` (`layer_temporal_slots(1)`) | `S1` (`360p`) temporal hierarchy (`2` for `T0`; `3` for `T1` in `L3T3`). Never written by `S2`. |
| `4, 5` | `TOP_ENHANCEMENT_TEMPORAL_SLOTS` (`layer_temporal_slots(2)`) | `S2` (`720p`) temporal hierarchy (`4` for `T0`; `5` for `T1` in `L3T3`). |
| `6` | `inter_layer_scratch_slot(3, 0)` | Refreshed by disposable `T2` `S0` pictures when `S1` is coded with `inter_layer = 1`, leaving `S0`'s `T0`/`T1` slots `0, 1` intact. |
| `7` | `inter_layer_scratch_slot(3, 1)` | Refreshed by disposable `T2` `S1` pictures when `S2` is coded with `inter_layer = 1`, leaving `S1`'s `T0`/`T1` slots `2, 3` intact; `T2` `S2` refreshes `0b0000_0000`. |

On a key TU, `S0` is a `KEY_FRAME` (`refresh_frame_flags = 0xFF`, `AV1 §5.9.2`,
`§7.20`), `S1` is an `INTER_FRAME` predicting solely from slot `0` (`S0`) and
refreshing `0b0000_1100` (slots `2, 3`), and `S2` is an `INTER_FRAME` predicting
solely from slot `2` (`S1`) and refreshing `0b0011_0000` (slots `4, 5`).
`BackendSpatial::slot_layer` records each DPB slot's owning `spatial_id`, so a
middle layer (`S1`, whose pictures the backend also holds for `S2`'s scaled
prediction) predicts from its own temporal slots unscaled and only from `S0`'s
slots through the held, normatively scaled picture (`AV1 §7.11.3.3`).

Incompatible tools rejected cleanly with `ConfigError` when `spatial.layers == 3`:
`ltr.interval > 0` (all 8 DPB slots are occupied in `L3T3`),
`enhancement_interval > 1` (decimated enhancement is 2-layer only),
`refresh.period > 0`, `refs.second >= 0.5`, `resolution.adaptive >= 0.5`, and
codecs with `max_spatial_layers() < 3`.

### 12.3 Combined 3-layer CBR rate control, drops, loss repair, and static recovery

- **Single-place rate split (`CombinedCbrBuffer::plan_share` -> `LayerShare`):**
  - `split_rate_control` (one N-layer split over `SpatialConfig::layer_rate_shares`)
    splits `target_bps` into exact integer budgets
    summing to `total.target_bps`, scaling `S1`'s keyframe boost by
    `MIDDLE_LAYER_KEY_BOOST_SCALE = 0.45` (and `S2`'s by `0.50`) so `TU 0` does
    not over-consume the `S1` 5-second CBR bucket before `S2` codes.
  - Lower-layer shares act as caps: on static TUs (`static_fraction >= 0.50`),
    `S0` and `S1` scale down toward `0.50 × s0_cap` and `0.70 × s1_cap`,
    passing unused budget upward (`S0 -> S1 + S2` via
    `split_s0_reallocation_for_s1`, then `S1 -> S2`). On moving scenes,
    `THREE_LAYER_S0_MOVING_FLOOR_RATIO = 0.82`,
    `THREE_LAYER_S1_MOVING_FLOOR_RATIO = 0.82`, and resolution-matched quantizer
    leads (`32` qindex for `180p` below `360p`, `20` qindex for `360p` below
    `720p`) prevent `180p`/`360p` P-frame starvation relative to `TU 0`.
- **Strict top-down drop order (`decide_unit_drop_layers` -> `SpatialUnitDrop`):**
  Under combined-buffer fullness pressure (`--frame-drop`), `S2` drops first
  (`KeepLayers(2)`), then `S1 + S2` (`KeepLayers(1)`), and only when `S0`
  alone cannot fit does the full TU drop (`Unit`)—never dropping `S0` or `S1` while coding a higher spatial layer.
- **Per-layer packet-loss repair (`request_layer_repair(spatial_id)`):**
  - Losing `S2` (`loss N 2`, `ack N 0`, `ack N 1`) triggers `repair=s2`: `S0` and
    `S1` continue ordinary temporal prediction (`0` frozen frames on `S0` and `S1`),
    and the next `S2` picture codes from reconstructed `S1` only, refreshing slots `4, 5`.
  - Losing `S1` (`loss N 1`, `ack N 0`) triggers `repair=s1`: `S0` keeps playing
    without a keyframe (`0` frozen frames on `S0`), while the next TU repairs `S1`
    from `S0` (slots `2, 3`) and cascades `S2` from repaired `S1` (slots `4, 5`).
- **Static recovery (`static_recovery.rs`):**
  `av1_three_layer_svc_recovers_every_upper_layer` verifies that after a starved
  key TU (`18 kbps` for `3` frames, then `2000 kbps`), both `S1` (`op 1`) and `S2`
  (`op 0`) refine static detail within `2.5 dB` of an undisturbed stream.

### 12.4 Verification matrix and reproduction commands

All commands run from `~/nanocodec-data/worktrees/av1-svc3` with
`CARGO_TARGET_DIR=~/nanocodec-data/targets/av1-svc3` and `cargo-capped -j4`:

```sh
# 1. Unit, integration, static_recovery, checkasm, C API & cross-target clippy
/home/mark/nanocodec-data/bin/cargo-capped fmt --all --check
/home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --workspace --all-targets -- -D warnings
/home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --target aarch64-unknown-linux-gnu --workspace --all-targets -- -D warnings
RUSTFLAGS="-C target-feature=+simd128" /home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --target wasm32-wasip1 -p nc-dsp -p nc-av1 -p nc-encoder -p nc-cli --all-targets -- -D warnings
tools/ci/check.sh --quick

# 2. Landing conformance (includes AV1 L3T1, L3T2, L3T3 x 3 clips x 2 rates + frame-drop L3T3 across dav1d, aomdec, nanocodec)
python3 tools/ci/landing_conformance.py --codecs av1,vp9 --workers 4

# 3. AV1 spatial syntax stress (48 seeds x 4 geometries = 192 streams, cycling L2T1..L3T3 & inter_layer=0/1)
python3 tools/ci/syntax_stress.py --codecs av1 --spatial --seeds 1-48 --workers 4

# 4. Closed-loop 3-layer loss simulation (S2 loss, S1 loss, op1/op2 subscriber isolation)
pytest eval/tests/test_losssim.py
```

| Gate | Scope | Result |
|---|---|---|
| 1-layer & 2-layer byte-identity (§3.2) | `31` streams vs `variance-integration` (`ac75f36d`): all 6 codecs (`default` + `<codec>-fast`), `L1T3`, LTR, intra refresh, frame-drop, adaptive resolution (`1280×720` & `1278×718`), plus 2-layer AV1 & VP9 (`L2T1`, `L2T2`, `L2T3`, AV1 L2 Medium, AV1 L2 Fast, VP9 L2 Medium, VP9 L2 Fast, `480p30 + 720p5`) | **31 / 31 SHA-256 byte-identical** |
| Single-layer Callgrind cost (§5) | `31` frames `pool_wildtrack_cam1` `720p` CBR `600 kbps` vs `variance-integration` | **AV1 Default `+0.07%`, AV1 Fast `+0.04%`, VP9 `-0.01%`, H.264 `+0.00%`** (all `<= +0.1%`) |
| `landing_conformance.py --codecs av1,vp9` (§3.3) | `L3T1`, `L3T2`, `L3T3` × 3 clips × 2 rates + `L3T3` `--frame-drop` + all existing AV1/VP9 1-layer & 2-layer cases; every operating point verified bit-exact in `dav1d` (`--oppoint`, `--alllayers`), `aomdec` (`--oppoint`, `--all-layers`), and `nanocodec` against `--layer-md5` | **153 / 153 streams bit-exact** |
| `syntax_stress.py --codecs av1 --spatial --seeds 1-48` (§3.3) | `48` seeds × `4` geometries (`192` streams) including `L3T1`, `L3T2`, `L3T3` (`inter_layer = 0` and `1`) | **192 / 192 streams bit-exact** |
| Closed-loop `losssim.py` (§3.4) | `external_nyc_crowd_720p` & `fit_pan_jaad_0127` (`90 f`, `800 kbps`, `L3T1` & `L3T3`): `S2` loss freezes only `S2`; `S1` loss freezes `S1 + S2` while `S0` plays (`0` frozen); `op 1` (`360p`) & `op 2` (`180p`) subscribers unaffected by upper-layer loss | **20 / 20 real-clip runs + `pytest test_losssim.py`: `0` corrupt frames, `0` decode errors, `0` mismatches, `0` response keyframes on upper-layer loss** |
| `static_recovery` & `check.sh --quick` (§3.5) | Workspace unit/integration tests, `av1_three_layer_svc_recovers_every_upper_layer`, `nc-checkasm`, `capi_check.sh`, `wasm32` build | **All pass** |

### 12.5 Streamed `nceval` evaluation (`10` stratified `720p` pool clips × `150` frames × `3` rates)

Evaluated via streamed `nceval` (`J_real` = `PSNR-YUV`, `VMAF v1`, `MS-SSIM` on
every frame, `250 / 500 / 1000 kbps` area/fps-scaled, `1000 ms` CBR buffer,
`intra_period = 150`) across 10 stratified `1280×720` (`180p + 360p + 720p`) pool
clips spanning all 7 classes (`pool_bodycam_antare_refused_entry_bwc_02`
replaces `960×540` `pool_handheld_mot17_10_540p` because `540p`'s `1/4` layer has
`120×68` 4:2:0 chroma, below VMAF v1 `speed_chroma`'s `80×80` minimum):

- **Recommended default shares:** `spatial.s0_rate_share = 0.08`, `spatial.s1_rate_share = 0.26`
- **Measured achieved bitrate shares (mean across 30 points):** `S0 = 5.2%`, `S1 = 20.0%`, `S2 = 74.8%`
- **Measured inter-layer block selection shares (mean across 30 points):**
  `S1 <- S0 = 4.3%` (`1.6%–15.0%` by clip), `S2 <- S1 = 9.7%` (`3.1%–25.0%` by clip; highest on translating/textured clips such as `ducks_take_off`).

#### Summary BD-rates (`negative` = test needs fewer bits at equal quality)

| Comparison | Target | PSNR-YUV | VMAF v1 | MS-SSIM | Mean (`BD-J`) | Notes |
|---|---|---|---|---|---|---|
| **`L3T1` full (`op 0`) vs single-layer AV1 `720p` (same total rate)** | **`<= +25%`** | `+25.53%` | **`+23.47%`** | **`+22.16%`** | **`+23.72%`** | Meets `<= +25%` on `BD-J`, `VMAF v1`, and `MS-SSIM` (`L2T1` on the same 10-clip draw is `+15.95%` PSNR / `+14.76%` `BD-J`). |
| **`L3T1` (`op 0`) vs `L2T1` (`op 0`) (same total rate)** | a few % | `+8.24%` | `+8.46%` | `+6.99%` | **`+7.90%`** | Cost of carrying the third (`180p`) spatial layer (`-0.80%` PSNR on `ducks_take_off`). |
| **`L3T3` (`op 0`, fixed hierarchy) vs single-layer AV1 `720p`** | report | `+28.11%` | `+27.96%` | `+25.33%` | **`+27.13%`** | Adds 9 `(spatial, temporal)` operating points for `+3.41 pp` `BD-J` over `L3T1`. |
| **`L3T1` `360p` (`op 1`) vs `L2T1` `360p` (`op 1`) at stream total rate** | `<= ~+3%` | `+5.48%` | **`+2.76%`** | `+5.54%` | **`+4.59%`** | Subscriber-view quality at equal session bitrate (`+2.76%` VMAF; `-0.94%` `BD-J` on the 4-clip `30/25 fps` screen; `drone_rounda` at `15 fps` / `149 kbps` low rung pulls the 10-clip mean up by `+1.8 pp`). |
| `L3T1` `360p` (`op 1`, at `S0+S1` wire rate) vs standalone `360p` | (wire ref) | `+15.41%` | `+15.08%` | `+13.68%` | `+14.72%` | `L3T1` `op 1` is itself a 2-layer (`180p + 360p`) SVC sub-stream (`+24.39%` `BD-J` vs `L2T1`'s single-layer `360p` base, which stands at `-5.2%` vs standalone `360p`). |
| **`L3T1` `180p` (`op 2`, at `S0` rate) vs standalone `180p`** | **`<= ~+5%`** | **`-2.33%`** | **`-0.25%`** | **`-2.18%`** | **`-1.59%`** | Outperforms standalone `180p` across all three metrics. |
| **`L3T1` (`op 0`) vs 3-way simulcast (`720p + 360p + 180p` summed)** | **clearly better** | **`-17.99%`** | **`-19.85%`** | **`-19.69%`** | **`-19.18%`** | Beats 3-way simulcast on all 10 clips (`-6.7%` to `-34.9%` PSNR). |
| **`L3T1` (`op 0`) vs `libaom` `svc_encoder_rtc` `L3T1` (`-lm 6`, `rt 8`)** | reference | **`-38.90%`** | **`-48.54%`** | **`-32.92%`** | **`-40.12%`** | Large quality lead across all 10 clips. |
| **`L3T1` (`op 0`) vs `libaom` `svc_encoder_rtc` `L3T1` (`-lm 6`, `rt 10`)** | reference | **`-39.91%`** | **`-48.44%`** | **`-36.29%`** | **`-41.54%`** | Matches the 2-layer lead vs `libaom` `rt 10`. |
| **`L3T3` (`op 0`) vs `libaom` `svc_encoder_rtc` `L3T3` (`-lm 9`, `rt 8`)** | reference | **`-62.30%`** | **`-61.60%`** | **`-56.58%`** | **`-60.16%`** | `libaom`'s upper temporal layers barely refine in `-lm 9` (`40/20/40`). |
| **`L3T3` (`op 0`) vs `libaom` `svc_encoder_rtc` `L3T3` (`-lm 9`, `rt 10`)** | reference | **`-62.23%`** | **`-63.35%`** | **`-56.24%`** | **`-60.60%`** | Consistent ~`-60%` `BD-J` advantage in 9-OP `L3T3`. |

#### Per-clip PSNR-YUV / VMAF v1 BD-rates (`10` clips × `3` rates)

| Clip | `L3T1` vs `720p` (PSNR / VMAF) | `L3T1` vs `L2T1` (PSNR / VMAF) | `360p` vs `L2T1 360p` total (PSNR / VMAF) | `180p` vs `180p` alone (PSNR / VMAF) | `L3T1` vs 3-way simulcast (PSNR / VMAF) | `L3T1` vs `libaom` `rt 10` (PSNR / VMAF) |
|---|---|---|---|---|---|---|
| `pool_wildtrack_cam1` | `+21.8%` / `+16.7%` | `+7.7%` / `+4.3%` | `+6.7%` / `+1.7%` | `-3.5%` / `+0.0%` | `-20.9%` / `-20.6%` | `-42.2%` / `-46.4%` |
| `pool_chad_1_093` | `+22.4%` / `+8.3%` | `+6.2%` / `+10.5%` | `+19.9%` / `+15.4%` | `-8.2%` / `-6.4%` | `-18.0%` / `-28.7%` | `-51.8%` / `-65.5%` |
| `pool_pan_jaad_video_0194` | `+39.9%` / `+41.1%` | `+8.5%` / `+8.3%` | `-3.1%` / `-6.4%` | `+6.8%` / `+6.5%` | `-8.8%` / `-9.6%` | `-45.0%` / `-48.0%` |
| `pool_pan_bdd100_bdd_00ce8219_d0b5582e` | `+28.5%` / `+27.1%` | `+10.8%` / `+10.9%` | `-4.1%` / `-11.1%` | `-4.1%` / `-0.8%` | `-14.6%` / `-16.2%` | `-46.8%` / `-50.5%` |
| `pool_kristen_sara_pristine` | `+41.0%` / `+26.4%` | `+13.9%` / `+4.5%` | `+9.6%` / `-2.3%` | `-1.7%` / `+2.0%` | `-6.7%` / `-17.1%` | `-39.2%` / `-54.2%` |
| `pool_otw_homes_00004` | `+21.0%` / `+9.7%` | `+7.6%` / `+9.1%` | `+9.1%` / `+7.2%` | `-8.7%` / `-16.2%` | `-25.6%` / `-34.4%` | `-46.0%` / `-55.3%` |
| `pool_smoke_sauna_pristine` | `+20.7%` / `+20.9%` | `+11.4%` / `+7.2%` | `+4.0%` / `-0.9%` | `-3.9%` / `+4.4%` | `-21.2%` / `-21.9%` | `-13.6%` / `-43.3%` |
| `pool_ducks_take_off_pristine` | `+3.1%` / `+26.9%` | `-0.8%` / `+3.4%` | `-14.3%` / `+0.4%` | `+6.9%` / `+7.1%` | `-34.9%` / `-20.9%` | `-41.4%` / `-37.3%` |
| `pool_bodycam_antare_refused_entry_bwc_02` | `+15.2%` / `+16.2%` | `+6.1%` / `+6.6%` | `+4.2%` / `+4.1%` | `+6.3%` / `+13.9%` | `-20.7%` / `-21.7%` | `-35.1%` / `-32.8%` |
| `pool_drone_rounda_roundabouthd_c004` | `+41.7%` / `+41.4%` | `+11.0%` / `+19.9%` | `+22.8%` / `+19.4%` | `-13.1%` / `-13.0%` | `-8.7%` / `-7.4%` | `-38.0%` / `-51.2%` |
| **Mean** | **`+25.53%` / `+23.47%`** | **`+8.24%` / `+8.46%`** | **`+5.48%` / `+2.76%`** | **`-2.33%` / `-0.25%`** | **`-17.99%` / `-19.85%`** | **`-39.91%` / `-48.44%`** |

#### Encode CPU (Callgrind Ir/frame, `30` frames × `3` timing clips at `500 kbps` CBR)

| Mode | `pool_wildtrack_cam1` | `pool_pan_jaad_video_0194` | `pool_kristen_sara_pristine` | Mean ratio vs single-layer `720p` |
|---|---:|---:|---:|---:|
| Single-layer AV1 Default `720p` | `110.7M` (`1.00×`) | `128.9M` (`1.00×`) | `110.0M` (`1.00×`) | **`1.000×`** |
| `L2T1` (`360p + 720p`) | `130.9M` (`1.18×`) | `184.7M` (`1.43×`) | `152.2M` (`1.38×`) | **`1.333×`** |
| **`L3T1` (`180p + 360p + 720p`)** | **`137.2M` (`1.24×`)** | **`200.1M` (`1.55×`)** | **`162.1M` (`1.47×`)** | **`1.421×` (`<= 1.5×`)** |
| **`L3T3` (`180p + 360p + 720p`, `layers.adaptive=0`)** | **`134.8M` (`1.22×`)** | **`175.3M` (`1.36×`)** | **`162.9M` (`1.48×`)** | **`1.353×` (`<= 1.5×`)** |
| `L3T1` + AV1 L2 Fast levers | `72.0M` (`0.65×`) | `108.3M` (`0.84×`) | `82.0M` (`0.75×`) | **`0.745×`** |

Adding `180p` (`1/16` of `720p` pixels) increases mean encode instructions over
`L2T1` by `+6.6%` (`1.333× -> 1.421×`), comfortably inside the `<= 1.5×` target.

### 12.6 Limitations and next steps

1. **8-slot DPB saturation in `L3T3`:** `L3T3` occupies all 8 AV1 reference slots
   (`6` temporal + `2` `T2` inter-layer scratch), so `ltr.interval > 0` cannot fit
   without sacrificing `T1` temporal slots or `T2` inter-layer prediction and is
   rejected with `ConfigError::LongTermReference`. (`L3T1` / `L3T2` use only 3
   slots `0, 2, 4` and could host per-layer LTR in slots `5..=7` in future work.)
2. **Decimated enhancement (`enhancement_interval > 1`) is 2-layer only:**
   Rejected on `spatial.layers == 3` with `ConfigError::SpatialScalability`;
   extending sparse enhancement to 3 layers would need independent `s1_interval`
   and `s2_interval` cadences.
3. **Further `S2` static-scene rate split:** On flat static talking-head / low-fps
   drone clips (`kristen_sara`, `drone_rounda`), lowering `S1`'s static share
   floor further when `S2`'s `try_static_skip` hit rate is high would shave
   another `~1.5–2.0 pp` off `L3T1` `op 0` PSNR BD-rate while keeping `360p` VMAF
   within `+3%`.

### 12.7 Merge review (av1-svc3-merge, 2026-11-13)

Reviewed against the brief and CLAUDE.md, cherry-picked onto
`variance-integration` at `d4367cbf` (no conflicts), then one review commit:

- **One N-layer path.** The commit added three-layer code beside the
  two-layer code in several places; each now has one path for any layer
  count: `SpatialConfig::layer_rate_shares` (f64) is the only place the
  configured shares are resolved, and one `split_rate_control` and one
  `CombinedCbrBuffer::with_share_caps` read it (the two-layer and three-layer
  copies each re-clamped the shares, and `SpatialConfig` carried
  `base_rate_share` twice); `TemporalUnitPlan` holds its enhancement layers as
  an `upper` array and the scheduler, the temporal-unit encode, the source
  downscale cascade and the start-up look-ahead loop over layers instead of
  hand-written `S1` and `S2` blocks; the AV1 level signalling (`obu.rs`) is one
  Annex A.3 loop over each operating point's layers. A dropped `S2` no longer
  gets the previous unit's interval (it has this unit's from `plan_unit_drop`).
- **Slot map:** right as built. `S2` from `S1` only (not `S0`): a 4:1 upscale
  adds nothing over the 2:1 `S1` that already carries it, would need a third
  reference and a second 720p proxy, and libaom's modes 6/8/9 do the same.
  L3T3 fills all 8 slots (three temporal pairs + two `T2` scratch slots), so
  nothing is left for a long-term or second reference; both were already
  rejected for every spatial mode (`ConfigError::LongTermReference`,
  `SecondReference`), as are `enhancement_interval > 1` with 3 layers, a third
  layer on VP9 ("this codec supports at most 2 spatial layers") and steps
  outside AV1 §7.11.3.3. L3T1/L3T2 use slots 0, 2, 4 (+ 6, 7 for L3T2's `T1`
  pictures) and could host LTR later. The constants are now derived from the
  map functions (`layer_temporal_slots`, `inter_layer_scratch_slot`).
- **Dead code removed:** two-layer wrappers the commit left unused or
  test-only (`needs_base_repair`, `request_enhancement_repair`,
  `peek_enhancement_temporal`, `*_is_droppable`, `plan_s0_inter_constraints`,
  `decide_unit_drop` / `UnitDrop`, `SpatialStructure::new`, ...).
- **Handoff corrections:** §12.3 named types that do not exist
  (`SpatialDropDecision`, `DropTopEnhancement`) and §12.2 said `slot_layer`
  drives error resilience and CDF selection; it only decides which slots a
  middle layer predicts from unscaled.

Gates, measured on the merged build (x86, this review):

| Gate | Result |
|---|---|
| 1- and 2-layer byte identity vs `d4367cbf`, 31 frames 720p: 6 codecs x Default/Fast x (CBR, 3 temporal layers + frame drop, LTR + loss, intra refresh, adaptive resolution where supported), AV1 and VP9 L2T1/L2T2/L2T3 at Default and both svc presets, 480p30 + 720p5, L2T2 drop, L2T2 S1 loss, svc preset with base share 0.30 | **66/66 identical** (12 further combinations are refused identically by both builds) |
| Single-layer callgrind, crowd_mot17_09 31 f CBR 600 | AV1 Default +0.047%, AV1 Fast -0.032%, VP9 +0.000%, H.264 -0.004% |
| `syntax_stress.py --codecs av1 --spatial --seeds 1-48` | 192/192 streams match dav1d, aomdec and ours |
| Loss (`nceval.losssim`, 2 clips x L3T1/L3T3, 90 f, 800 kbps; burst5 plus 5% S1 or S2 loss, and isolated S1/S2 loss with op 0/1/2 subscribers) | 24 runs: 0 corrupt frames, 0 decode errors, 0 mismatches; S2 loss: top view freezes only (S1 shown), no key; S1 loss: base keeps playing, no key; op 1 / op 2 subscribers: 0 frozen frames under upper-layer loss |
| `check.sh --quick` (fmt, clippy x86/aarch64/wasm32, workspace tests incl. `static_recovery` three-layer case, checkasm, layering, browser module) | pass |
| Landing conformance (incl. L3T1/L3T2/L3T3 x 3 clips x 2 rates, drop, S1/S2 loss, custom scales) | at landing (`land.sh`) |

### 12.8 Promotion: presets, chart rows, the 360p operating point (av1-svc3-merge, 2026-11-13)

- **Presets:** `presets/av1/l3-medium.toml` (AV1 Default + `spatial.layers = 3`,
  2:1 steps, shares 0.08 / 0.26) and `presets/av1/l3-fast.toml`
  (AV1 L2 Fast's levers at three layers), in the CLI list, landing
  conformance (a spatial preset is now checked at its own layer count: L3T1
  and L3T3 at every operating point) and `static_recovery.rs` (the
  three-layer case runs these presets; at op 0 they miss the two-layer 2.5 dB
  bound, 2.84 dB, so they keep the three-layer test's 3.5 dB S2 bound).
- **Chart** (`svc_chart`, 8 clips, ours at 4594ae65 = the landed merge's code
  + the preset registration; the two-layer rows' cache is untouched): new
  `SvcPoint.layers`, a 180p table, the base table now "360p operating
  point" (op 1: the base of two layers, S0 + S1 of three, at its own rate).

  | Point | BD-J op 0 | 360p op vs AV1 360p alone | 180p op vs AV1 180p alone | fps Jetson / x86 |
  |---|---:|---:|---:|---:|
  | AV1 medium L3T3 | -41.7% | +17.5% | +0.8% | 23.3 / 54.3 |
  | AV1 medium L3T1 | -39.6% | +20.5% | +4.9% | 22.3 / 51.9 |
  | AV1 fast L3T1 | -33.7% | +37.2% | +12.4% | 39.9 / 75.4 |
  | AV1 simulcast 720p+360p+180p | -33.7% | | (anchor) | 31.8* / 72.7 |
  | libaom SVC L3T1 rt 10 / rt 8 | -6.7% / -1.7% | +80.3% / +87.5% | +42.2% / +38.1% | 27.6 / 64.5, 20.3 / 46.2 |
  | libaom SVC L3T3 rt 10 / rt 8 | +56.3% / +53.5% | +169.4% / +173.4% | +71.0% / +63.4% | 30.2 / 65.9, 24.1 / 53.3 |
  | (AV1 medium L2T1, for reference) | -44.9% | -6.5% | | 24.0 / 54.8 |

  Read as rate ratios through the common x264 anchor: L3T1 op 0 is about
  +28% vs single-layer AV1 Default (brief target +25%; Gemini's own 10 pool
  clips: +23.7%), +10% vs L2T1, -9% vs three-way simulcast, -35% vs libaom
  L3T1 rt 10; L3T3 -63% vs libaom L3T3 rt 10. CPU (callgrind, crowd_mot17_09,
  60 f, CBR 600): single-layer AV1 Default 1.00x, L2T1 1.47x, L3T1 1.59x,
  AV1 L3 Fast 0.96x (Gemini's 3-clip mean: L2T1 1.33x, L3T1 1.42x; crowd is
  one of the dearer clips). Timed: L3T1 0.95x L2T1's fps on x86, 0.93x on the
  Jetson.
- **The 360p operating point (Gemini's missed +3% target).** On the chart
  the 360p view of L3T1 is +20.5% against AV1 Default coded alone at 360p,
  where L2T1's base is -6.5%. Gemini's +4.6% compared it with L2T1's base at
  the *stream's total* rate, which hides it. The cause is structural: a 360p
  receiver also takes the 180p layer (about a quarter of op 1's bits: 7% of
  the total of 27%), while S1 predicts from it for only ~4% of its blocks
  (Gemini's measure), so those bits buy the 360p view little. Shares do not
  fix it cheaply (4 chart clips, one per class, BD vs AV1 L3 Medium):
  `s1_rate_share = 0.32`: op 0 +3.7%, 360p op -2.1%, 180p -2.7%;
  `s0_rate_share = 0.06`: op 0 +3.2%, 360p -0.7%, 180p -1.6%. Both cost op 0
  more than they give the 360p view, so 0.08 / 0.26 stay. Next steps, for the
  tuner and the engine: tune the two shares jointly with the lower-op guards
  (tuning.md), and make S1 use S0 more (its inter-layer hit rate is the lever:
  S1's static share floor and lead, `THREE_LAYER_S1_*`).


## 13. AV1 K-SVC ("KEY") modes (`L2T1_KEY`..`L3T3_KEY`)

Branch `feature/svc-key` (Stage 1 commit, worktree `~/nanocodec-data/worktrees/svc-key`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-key`, branched from
`variance-integration` at `52903ab1`). Implements W3C WebRTC-SVC **K-SVC**
scalability modes (`L2T1_KEY`, `L2T2_KEY`, `L2T3_KEY`, `L3T1_KEY`, `L3T2_KEY`,
`L3T3_KEY`), modeled after `libaom` `examples/svc_encoder_rtc.cc`
(`set_layer_pattern` `-lm 10` = `L3T3` K-SVC, BSD) on the unified `N`-layer
engine path without duplicating 2-layer or 3-layer code.

### 13.1 Configuration, unified `InterLayerMode`, and DPB slot map

Registered in [params.rs](../../crates/nc-encoder/src/params.rs) and resolved in
one place in [spatial.rs](../../crates/nc-encoder/src/spatial.rs) via
`InterLayerMode::{Off, On, KeyOnly}`:

| Parameter | Default | Range | Meaning |
|---|---:|---:|---|
| `spatial.inter_layer` | `1` | `0–2` | `0` = `InterLayerMode::Off` (independent layers), `1` = `InterLayerMode::On` (full SVC), `2` = `InterLayerMode::KeyOnly` (K-SVC: inter-layer prediction on key TUs only). |
| `spatial.key_base_rate_share` | `0.32` | `0.10–0.80` | Nominal `S0` (`360p`) CBR share in 2-layer `InterLayerMode::KeyOnly` (full SVC keeps `spatial.base_rate_share = 0.35`). |
| `spatial.key_s0_rate_share` | `0.08` | `0.05–0.60` | Nominal `S0` (`180p`) CBR share cap in 3-layer `InterLayerMode::KeyOnly`. |
| `spatial.key_s1_rate_share` | `0.24` | `0.10–0.70` | Nominal `S1` (`360p`) CBR share cap in 3-layer `InterLayerMode::KeyOnly` (full SVC keeps `0.08 / 0.26`). |

CLI, C API, and WASM surfaces:
- CLI (`nc-cli`): `--scalability L2T1_KEY|L2T2_KEY|L2T3_KEY|L3T1_KEY|L3T2_KEY|L3T3_KEY`
  (`ScalabilityMode::L2T1Key..L3T3Key`), mapping to `spatial.layers = 2|3`,
  `temporal_layers = 1|2|3`, and `spatial.inter_layer = 2`.
- C API (`nc-capi`, [nanocodec.h](../../crates/nc-capi/include/nanocodec.h)) and
  WASM (`nc-web`): `spatial.inter_layer = 2` via `nc_param` / `set_param`, per-frame
  `inter_layer_ref` (`0` on every non-key K-SVC picture) and `operating_point_mask`
  in `NcLayerFrame`, `BrowserEncoder::extract_av1_operating_point`, and
  `BrowserDecoder::set_operating_point`.

**8-slot AV1 DPB map (`AV1 §7.20`, `spatial_pool_slots(num_layers, InterLayerMode::KeyOnly)`):**
- Key temporal units (`InterLayerMode::active_on_key_unit() == true`): identical
  cascaded prediction to full SVC (`S0` `KEY_FRAME` refreshing `0xFF`, `S1`
  `INTER_FRAME` from `S0` refreshing `0b0000_1100`, `S2` `INTER_FRAME` from `S1`
  refreshing `0b0011_0000`, `AV1 §7.11.3.3`).
- Non-key temporal units (`InterLayerMode::active_on_inter_unit() == false`):
  each spatial layer predicts exclusively from its own temporal slots
  (`layer_temporal_slots(0)` = `{0, 1}`, `layer_temporal_slots(1)` = `{2, 3}`,
  `layer_temporal_slots(2)` = `{4, 5}`), with `references.secondary = None`.
- Because disposable `T2` lower-layer pictures are never referenced by upper
  layers on non-key units, they refresh `SlotMask::NONE` instead of
  `inter_layer_scratch_slot`. Consequently:
  - `L2T*_KEY` uses `spatial_pool_slots(2, KeyOnly) = 4` slots (`0..=3`),
    leaving slots `4..=7` free.
  - `L3T*_KEY` uses `spatial_pool_slots(3, KeyOnly) = 6` slots (`0..=5`),
    leaving slots `6..=7` free.
  - The freed slots shrink the per-layer `ReferencePool` and `Analyzer` slot
    tables (`4`/`6` vs `5`/`8`) and are headroom for a per-layer second
    temporal or long-term reference (`AV1 §7.20`); none is coded yet. The CPU
    saving of KEY modes comes from the non-key enhancement frames having one
    reference (no upscaled proxy, no inter-layer search), not from the slots:
    measured at merge, L3T1_KEY 1.53x and full-SVC L3T1 1.87x single-layer
    AV1 Default (§13.7).

### 13.2 AV1 spec compliance, selective forwarding, and `Av1StreamExtractor`

- **Operating-point signalling (`AV1 §5.5.1`, `§6.4.1`):**
  `operating_point_idc[op]` is a static sequence-level bitmask over `(spatial_id,
  temporal_id)` in `obu_extension_header` (`AV1 §5.3.3`). Even in K-SVC, a
  receiver of `S1` (`360p`, `op 1..=T`) decodes `S0` + `S1` on key temporal units
  and a receiver of `S2` (`720p`, `op 0..=T-1`) decodes `S0` + `S1` + `S2` on key
  temporal units, so `operating_point_idc` MUST still include the lower spatial
  bits (`0b0011 << 8` for `360p`, `0b0111 << 8` for `720p`). Under `AV1 §7.5` and
  `§7.18`, a compliant decoder (`dav1d`, `aomdec`, `nc_av1::Decoder`) drops OBUs
  outside `operating_point_idc` and outputs the highest decoded `show_frame = 1`
  picture present in each temporal unit—whether the temporal unit carries
  `[TD, SeqHdr, S0, S1, S2]` (key TU) or `[TD, S2]` alone (forwarded non-key TU).
- **Cross-frame decoder state (`AV1 §6.8.2`, `§7.20`):**
  On non-key K-SVC units, `S_k` sets `primary_ref_frame` (`AV1 §6.8.2`) to its own
  same-layer temporal reference slot (`slot 0/1` for `S0`, `slot 2/3` for `S1`,
  `slot 4/5` for `S2`) and reads only its own temporal slots. Neither backward CDF
  inheritance nor `setup_past_independence` nor temporal MV projection ever touches
  a lower layer's non-key slots, so `[TD, S_k]` decodes bit-identically to the full
  stream's `S_k` reconstruction.
- **Selective forwarder contract & `Av1StreamExtractor` ([decoder/extract.rs](../../crates/nc-av1/src/decoder/extract.rs)):**
  - Live RTP/SFU relays need only `CodedFrame::layers` (`NcLayerFrame` in C):
    `spatial_id`, `temporal_layer`, `inter_layer_ref` (`true` on key TUs, `false`
    on non-key K-SVC TUs), and `operating_point_mask`. When forwarding for target
    `(S_target, T_max)`: drop TUs with `temporal_layer > T_max`; on TUs where
    `S_target` has `inter_layer_ref == true`, forward `{0..=S_target}`; otherwise
    forward `{S_target}` alone (if `S_target` was dropped by `--frame-drop`, skip
    that TU rather than falling back to a stale lower-layer slot).
  - Offline IVF extraction (`nanocodec extract --operating-point op` and
    `nc_av1::Av1StreamExtractor`) tracks the 8-slot DPB UIDs across TUs and walks
    `ref_frame_idx` backward from the highest kept spatial candidate in each TU,
    automatically emitting `{S0..=S_k}` on key/full-SVC TUs and `{S_k}` alone on
    non-key K-SVC TUs with zero sidecar needed.

### 13.3 Rate-share screen and packet-loss isolation

Screened on 3 stratified chart clips (`static_otw_homes390` incl. low rungs,
`pan_jaad_0101`, `crowd_pp22_051`) across full ladders, measuring every view at
its own downloaded wire rate:

| Candidate (`s0 / s1` caps) | `720p` view vs single `720p` | `360p` view vs `360p` alone | `180p` view vs `180p` alone | Total vs 3-way simulcast | Total vs full-SVC `L3T1` |
|---|---:|---:|---:|---:|---:|
| Full SVC `L3T1` (`0.08 / 0.26`) | `+38.15%` | `+19.51%` | `-2.44%` | `-9.14%` | `+0.00%` |
| `L3T1_KEY` (`0.07 / 0.22`) | `+3.43%` | `-3.07%` | `+5.53%` (misses `<= +5%`) | `-10.22%` | `-1.08%` |
| **`L3T1_KEY` (`0.08 / 0.24`, adopted)** | **`+4.93%`** | **`-3.44%`** | **`-2.36%`** | **`-9.89%`** | **`-0.75%`** |
| `L3T1_KEY` (`0.08 / 0.26`) | `+5.42%` | `-3.70%` | `-2.36%` | `-9.61%` | `-0.49%` |

Without inter-layer prediction on inter frames, `S2` no longer recoups bits spent
on `S1`, so trimming `S1`'s cap from `0.26` to `0.24` (`key_s1_rate_share = 0.24`,
`key_s0_rate_share = 0.08`; and `key_base_rate_share = 0.32` vs `0.35` in 2-layer
K-SVC) keeps `180p` inside `<= +5%` (`+4.6%` on all 8 chart clips) while improving
`720p` and total uplink efficiency. Full-SVC shares (`0.35`, `0.08 / 0.26`) remain
untouched.

**Loss & independent layer recovery (`RestartIntactTemporal`):**
When an enhancement picture `S_k` (`k >= 1`) is lost in `InterLayerMode::KeyOnly`,
`request_layer_repair(k)` repairs **only** `S_k` via an AV1 `INTRA_ONLY_FRAME`
(`frame_type = 2`, `refresh_frame_flags = layer_temporal_slots(k)`, `AV1 §6.8.2`):
- Losing `S2` freezes only `720p` until the next TU's `S2` `INTRA_ONLY` repair;
  `S0` (`180p`) and `S1` (`360p`) suffer `0` frozen frames and emit `0` keyframes.
- Losing `S1` on a non-key unit leaves **both** `S0` (`180p`) and `S2` (`720p`)
  with **`0` frozen frames** (since non-key `S2` does not reference `S1`), while
  `S1` repairs alone via `INTRA_ONLY`! Intact layers restart their `T1`/`T2`
  mini-GOP phase (`BaseRepairAction::RestartIntactTemporal`) to stay phase-aligned
  with the repaired layer.

### 13.4 Stage 1 verification gates

All commands run from `~/nanocodec-data/worktrees/svc-key` with
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-key` and
`NC_NANOCODEC_BIN=~/nanocodec-data/targets/svc-key/release`:

| Gate | Scope | Result |
|---|---|---|
| Byte-identity vs `variance-integration` (`52903ab1`) | `42` streams across all 6 codecs (`H.264`, `HEVC`, `VVC`, `AV2`, `AV1`, `VP9`), 1/2/3-layer modes (`L1T3`, `L2T1..L2T3`, `L3T1..L3T3`, `inter_layer=0`, loss repair), and all 20 existing presets | **42 / 42 SHA-256 byte-identical** |
| Single-layer Callgrind Ir delta | `31` frames `crowd_mot17_09` `720p` CBR `600 kbps` vs `variance-integration` | **AV1 Default `+0.0000%`, AV1 Fast `-0.0047%`, VP9 Default `-0.0029%`, H.264 Default `+0.0078%`** (all `<= 0.1%`) |
| `landing_conformance.py --codecs av1 --workers 4` | All single-layer, 2-layer, 3-layer, and K-SVC (`L2T1_KEY..L3T3_KEY` × 3 clips × 2 rates + presets + frame-drop + S1/S2 loss) streams; every OP and every `Av1StreamExtractor` per-receiver stream verified bit-exact in `dav1d`, `aomdec`, and `nanocodec` against `--layer-md5` | **200 / 200 streams bit-exact** |
| `syntax_stress.py --codecs av1 --spatial --seeds 1-48` | `48` seeds × `4` geometries (`192` streams) cycling `L2T1..L3T3` and `L2T1_KEY..L3T3_KEY` | **192 / 192 streams bit-exact** |
| Closed-loop `losssim` (`pytest` + `run_stage1_losssim.py`) | `external_nyc_crowd_720p` & `fit_pan_jaad_0127` (`90 f`, `800 kbps`, `L2T1_KEY`, `L2T3_KEY`, `L3T1_KEY`, `L3T3_KEY`): all-layer `burst5`, `S2` loss, and `S1` loss across every receiver view (`52` real-clip runs + `11` unit tests) | **52 / 52 runs: `0` corrupt frames, `0` mismatches, `0` response keyframes on upper-layer loss; `0` frozen frames on `720p` and `180p` under `S1` loss** |
| `fmt`, cross-target `clippy` (`x86_64`, `aarch64`, `wasm32`), `cargo test --workspace`, `static_recovery`, layering | Workspace unit & integration tests (incl. `av1_key_svc_recovers_every_upper_layer`), `nc-web` WASM target, `check_layering.py`, `check_test_modules.py` | **All pass** |

### 13.5 Stage 1 chart measurements (`svc_chart.py`, `8` scored chart clips, every view at its own wire rate)

> The branch's measurement, against anchors from older builds; the merge
> review's re-measurement on one build (§13.7) supersedes it where they differ.

Measured by `eval/nceval/svc_chart.py` ([svc-chart.md](../results/svc-chart.md))
across all `8/8` scored chart clips (`J_real` = PSNR-YUV, VMAF v1, MS-SSIM in
thirds), scoring every view strictly at the wire bits its receiver downloads
(`{S0..=S_k}` on key TUs and `{S_k}` alone on non-key TUs in KEY modes):

| Comparison (8/8 chart clips, every view at its own receiver rate) | Target | `L3T1_KEY` | `L3T3_KEY` | `L2T1_KEY` / `L2T3_KEY` | Full-SVC `L3T1` / `L3T3` ref |
|---|---|---|---|---|---|
| **`360p` view (`op 1`) vs standalone `360p` AV1 Default** | **`<= +8%`** | **`-3.1%`** (`20%` share) | **`-3.6%`** (`21%` share) | **`-6.9%` / `-8.8%`** | `+20.5%` / `+17.5%` (`27–28%` share) |
| **`180p` view (`op 2`) vs standalone `180p` AV1 Default** | **`<= +5%`** | **`+4.6%`** (`7%` share) | **`+0.5%`** (`7%` share) | — | `+4.9%` / `+0.8%` |
| **`720p` view (`op 0`) vs single-layer AV1 Default `720p`** | **`<= +15%`** | **`+4.5%`** (`77%` share) | **`+5.4%`** (`76%` share) | **`+3.4%` / `+4.5%`** (`82–83%` share) | `+36.7%` / `+32.3%` (`100%` share) |
| **Total stream rate (uplink) vs full-SVC `L3T1` / `L3T3`** | report | **`-0.5%`** vs `L3T1` | **`+0.0%`** vs `L3T1` (`+3.7%` vs `L3T3`) | `+1.7%` vs `L2T1` / `+6.3%` vs `L2T3` | `0.0%` |
| **Total stream rate vs 3-way simulcast (`720p+360p+180p`)** | better in total; views `<= ~+5%` | **`-10.5%` total** (views `+4.5%`, `-3.1%`, `+4.6%`) | **`-10.2%` total** (views `+5.4%`, `-3.6%`, `+0.5%`) | `-16.5%` / `-16.1%` vs 2-way simulcast | `-8.9%` / `-12.1%` total |
| **Encode CPU (Callgrind, 3 timing clips at `600 kbps`) vs single-layer `720p`** | **`<= 1.5×`** | **`1.475×` mean** (`1.438×` median; `69.6*` fps x86) | **`1.339×` mean** (`1.327×` median; `76.8*` fps x86) | **`1.381×` / `1.266×`** (`74.3*` / `81.3*` fps) | `1.786×` (`L3T1` on the same 3 clips) |
| **vs `libaom` `svc_encoder_rtc` `L3T3_KEY` (`-lm 10`, `rt 8` / `rt 10`)** | report | — | **Total `-63.5%` / `-64.4%`**; `720p` `-58.4%` / `-59.5%`; `360p` `-50.6%` / `-50.2%`; `180p` `-37.8%` / `-39.5%` | — | `-60.2%` / `-60.6%` (`L3T3` vs `-lm 9`) |

(AV1 L3 Fast in `L3T1_KEY`: `-33.3%` op 0 vs `x264`, `+12.9%` `360p` view vs
`+37.2%` in full SVC, `+12.0%` `180p` view, `+20.3%` `720p` view vs `+55.4%` in
full SVC, `0.731×` AV1 Default instructions / `131.9*` fps x86.)

**Upstream `libaom` v3.15.3 `svc_encoder_rtc.cc` `-lm 9` vs `-lm 10` finding:**
In `libaom` `examples/svc_encoder_rtc.cc` (lines 718–722, 1221, 1387–1394),
`-lm 10` sets `ksvc_mode = 1` and maps `layering_mode = 9`. Because `case 11:` was
inserted between `case 9:`'s `break;` and the fallthrough `SVC_GOLDEN_FRAME`
inter-layer block at line 1387, upstream `libaom` v3.15.3 already omits `GOLDEN`
on non-key frames in `-lm 9` (`L3T3`), producing identical bitstreams and total-rate
curves (`+53.5%` / `+56.3%` vs `x264`) for `-lm 9` and `-lm 10`. Under K-SVC
forwarding (`{S1}` or `{S2}` alone on non-key units), however, `libaom` `-lm 10`'s
`360p` and `720p` receiver views improve from `+173.4%` / `+254.9%` (`-lm 9`) to
`+112.8%` / `+136.4%` (`rt 8`), verified bit-exact in `dav1d` and `aomdec`.

### 13.6 Limitations

1. **Non-key `INTRA_ONLY` enhancement repair cost:** When an enhancement layer
   suffers packet loss in K-SVC, repairing that layer alone without disturbing
   other spatial layers requires an `INTRA_ONLY_FRAME` (`AV1 §6.8.2`) rather than
   inter-layer prediction from `S_{k-1}`, costing more bits on that single repair TU
   in exchange for zero keyframe resets and zero freeze propagation to other layers.
2. **Freed DPB slots (`4..=7` / `6..=7`) not yet assigned to `ltr` / `refs.second`:**
   `SpatialConfig` still rejects `ltr.interval > 0` and `refs.second >= 0.5`
   uniformly across spatial modes; wiring per-layer LTR or second temporal
   references into the free slots is open for a follow-up.

### 13.7 Merge review (svc-key-merge, 2026-11-14)

Cherry-picked onto `variance-integration` at `5c65ca7f` (conflicts only in the
chart data and `svc_chart.py`'s cache identity, kept both), then one review
commit:

- **One rule, recorded once.** `InterLayerMode::active_in_unit(key_unit)` is
  the only statement of a mode's structure; `SpatialStructure` applies it when
  it plans a picture and records the result as
  `SpatialLayerPlan::predicts_from_lower`. The upscaled-proxy injection, the
  enhancement intra gate, the key-share anchor, `LayerFrameMetadata::inter_layer_ref`
  and the AV1 backend's held reference read that field; the branch re-derived
  it four different ways from slots, key flags and the secondary link.
- **Loss handling:** `Encoder::report_layer_loss` is one path for every layer
  and mode (the layers above are repaired only when the lost unit crossed
  layers: every unit in full SVC, the key unit alone in K-SVC), replacing two
  match arms with a K-SVC special case.
- **CLI:** a full-SVC `--scalability` name reset any preset or params-file
  `spatial.inter_layer` to 1, silently turning independent layers (0) into
  full SVC; it now undoes only a K-SVC value.
- **Layout:** `Av1StreamExtractor` moved from `decoder/mod.rs` into
  `decoder/extract.rs` (its own `//!`, the reachability walk a small function,
  `ALL_SLOTS` named, `sequence::idc_highest_layers` instead of two hand-rolled
  bit scans). Removed the test-only `FREE_SLOTS_*` constants; the nc-web K-SVC
  test updated to the current `BrowserEncoder` API.
- Streams of the review build are identical to the branch's (24 K-SVC
  configurations: every KEY mode, the svc presets, frame drop).

Gates (x86, this review, build `95728f25`):

| Gate | Result |
|---|---|
| Identity vs `variance-integration` (`ident.py`, 24 f, CBR 600, key every 12, 2 clips): every codec's Default and shipped preset, AV1 L1T3/L2T1-3/L3T1-3, `inter_layer=0`, VP9 L2T1-3 at Default and VP9 L2 Medium, L3T3 drop, svc presets with explicit modes | **84/84 identical** |
| Single-layer callgrind (crowd_mot17_09, 31 f, CBR 600) | AV1 Default +0.000%, AV1 Fast +0.000%, VP9 -0.028%, H.264 +0.004% |
| clippy `-D warnings` x86_64, aarch64, wasm32 (simd128); tests nc-encoder, nc-av1, nc-capi, nc-web, nc-cli (incl. `static_recovery`, whose three-layer case runs K-SVC) | pass |
| `landing_conformance.py --codecs av1` (KEY modes x 3 clips x 2 rates, drop, S1/S2 loss; every operating point and every extracted per-receiver stream in dav1d, aomdec and ours) | **200/200 bit-exact** |
| `syntax_stress.py --codecs av1 --spatial --seeds 1-120` (41 seeds draw a KEY structure) | **480/480 match** |
| Loss (`nceval.losssim run`, 2 clips, 90 f, 800 kbps, L2T1/L2T3/L3T1/L3T3_KEY; burst5, 5% S1 loss, 5% S2 loss; one receiver per spatial view) | **52/52 runs: 0 corrupt frames, 0 decode errors, 0 mismatches, 0 keys in response to S1/S2 loss**; S1 loss leaves the 720p and 180p views at 0 frozen frames, S2 loss the 360p and 180p views (one run errored in the harness once and passed when re-run) |

Re-measured headline (svc_chart method, every view at its own downloaded
rate, every point and anchor from build `95728f25` with today's presets;
the chart's 8 clips, all 11 in brackets; the branch's numbers were against
anchors from older builds):

| | L3T1_KEY (ours / branch) | L3T3_KEY (ours / branch) | target |
|---|---|---|---|
| 360p view vs 360p alone | -1.3% (+0.0%) / -3.1% | -3.1% (-0.3%) / -3.6% | <= +8% |
| 180p view vs 180p alone | +1.6% (+4.8%) / +4.6% | -2.3% (+1.9%) / +0.5% | <= +5% |
| 720p view vs single layer | +4.3% (+3.2%) / +4.5% | +3.9% (+5.4%) / +5.4% | <= +15% |
| total vs full SVC L3T1 | -0.3% (-0.0%) / -0.5% | -1.0% (+1.4%) / +0.0% | report |
| total vs three-way simulcast | -9.8% (-9.5%) / -10.5% | -10.6% (-8.3%) / -10.2% | better |
| encode instructions vs single layer (3 clips) | **1.53x** / 1.48x | 1.41x / 1.34x | <= 1.5x |

Every target holds except CPU for L3T1_KEY (1.53x; full SVC L3T1 is 1.87x on
the same build). Full SVC L3T1 on this build: 720p view +35.7%, 360p view
+21.4%, 180p +2.1%. libaom v3.15.3 KEY mode (layering mode 10, L3T3): total
curve +110.6% (rt 10) / +109.1% (rt 8) BD-J against our L3T3_KEY (11 clips,
10 overlapping); the branch's finding that its modes 9 and 10 give identical
streams holds (the GOLDEN inter-layer reference is set only after `case 11`,
which mode 9 does not reach). Details: [svc-chart.md](../results/svc-chart.md).

   references into `FREE_SLOTS_2LAYER_KEY` / `FREE_SLOTS_3LAYER_KEY` is open for a
   follow-up.


## 14. VP9 three-layer SVC (`L3T1`..`L3T3`) and KEY modes (`L2T1_KEY`..`L3T3_KEY`)

Branch `feature/svc-key` (Stage 2 commit, worktree `~/nanocodec-data/worktrees/svc-key`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-key`). Extends `Vp9Backend` and
`nc_vp9::superframe` onto the shared `N`-layer engine path for three spatial layers
(`L3T1`, `L3T2`, `L3T3`) and WebRTC K-SVC (`L2T1_KEY`..`L3T3_KEY`), modeled after
`libvpx` `vp9/encoder/vp9_svc_layercontext.c` (`INTER_LAYER_PRED_ON`,
`INTER_LAYER_PRED_OFF_NONKEY`, BSD-3-Clause, `THIRD_PARTY.md`).

### 14.1 Presets, configuration, and 8-slot VP9 DPB map

- **Presets:** [vp9/l3-medium.toml](../../crates/nc-encoder/presets/vp9/l3-medium.toml) (VP9 Default +
  `spatial.layers = 3`, `s0_scale = 0.25`, `s1_scale = 0.5`, `s0_rate_share = 0.08`,
  `s1_rate_share = 0.26`) and [vp9/l3-fast.toml](../../crates/nc-encoder/presets/vp9/l3-fast.toml)
  (VP9 L2 Fast's levers + 3 spatial layers), registered in `nc-cli`,
  `landing_conformance.py`, `static_recovery.rs`, and `svc_chart.py` without
  modifying any existing preset file.
- **Reference scale bounds (`VP9 §7.2`):** `Vp9Backend::configure_spatial`
  validates each adjacent spatial step (`S0 -> S1`, `S1 -> S2`) via
  `reference_scale_allowed` (`2 * width >= ref_width` and `width <= 16 * ref_width`
  on both axes, matching `libvpx` `valid_ref_frame_size` and `nc-dsp`'s
  `vp9_convolve_scaled` `1..=32` `x_step_q4` range), supporting arbitrary custom
  3-layer geometries (e.g. `426×240 -> 854×480 -> 1280×720`) in addition to exact
  `2:1` steps.
- **8-slot VP9 DPB partition (`VP9 §6.2`, `§7.2`, `hidden_scratch_slot` in [backend.rs](../../crates/nc-vp9/src/backend.rs)):**

| Slot(s) | Owner & lifecycle across `L2T*`, `L3T*`, and `*_KEY` |
|---|---|
| `0, 1` | `S0` temporal hierarchy (`0` for `T0`; `1` for `T1` in `T3`). Key `S0` refreshes `0xFF`. |
| `2, 3` | `S1` temporal hierarchy (`2` for `T0`; `3` for `T1` in `T3`). |
| `4, 5` | `S2` temporal hierarchy in 3-layer modes (`4` for `T0`; `5` for `T1` in `L3T3`); or `hidden_scratch_slot(2, 0..=1)` (`4`, `5`) for hidden disposable `T2` frames in 2-layer modes. |
| `6, 7` | In 3-layer Full SVC (`L3T3`), `inter_layer_scratch_slot(3, 0)` = `6` (`T2` `S0`), `inter_layer_scratch_slot(3, 1)` = `7` (`T2` `S1`), and `hidden_scratch_slot(3, 1)` = `7`. In 3-layer K-SVC (`L3T3_KEY`), hidden disposable `T2` pictures refresh `hidden_scratch_slot(3, 0)` = `6` (`S0`) and `hidden_scratch_slot(3, 1 | 2)` = `7` (`S1` and `S2` sequentially within the superframe) so the trailing `show_existing_frame` has a valid DPB slot on any extracted receiver view without touching temporal slots `0..=5`. |

### 14.2 Superframe framing, 4-context probability rules, and `Vp9StreamExtractor`

- **Superframe layout (`VP9 Annex B §B.1–§B.3`, `pack_coded_layers` in [superframe.rs](../../crates/nc-vp9/src/superframe.rs)):**
  - In Full SVC (`InterLayerMode::On` / `Off`), lower layers (`spatial_id + 1 < num_layers`)
    are coded with `show_frame = 0` and the top coded layer with `show_frame = 1`
    (`[S0, S1, S2]`; or `[S0, S1, show_existing_frame(slot_s1)]` when `S2` is dropped
    by `--frame-drop`).
  - In K-SVC (`InterLayerMode::KeyOnly`), **every** spatial layer (`S0`, `S1`, and
    `S_top`) is coded with `show_frame = 0` (`hidden_layer = true` in
    `Vp9Backend::build_frame_header`) and displayed via a trailing 1-byte
    `show_existing_frame` frame (`[S0, S1, S2, show_existing_frame(slot_s2)]` on the
    wire; `[S_k, show_existing_frame(slot_sk)]` on a forwarded non-key unit).
    Because `VP9 §7.2` sets `last_show_frame = 0` on `show_existing_frame`,
    `use_prev_frame_mvs` stays `0` identically whether a decoder processes the full
    superframe `[S0, S1, S2, sef]` or the stripped non-key superframe `[S_k, sef]`.
- **Explicit frame size on standalone `intra_only` repairs (`VP9 §6.2.6`):**
  Ordinary inter spatial frames save 4 bytes by inheriting `(width, height)` from a
  same-layer reference (`size_from_ref`). When an enhancement picture (`S1` or `S2`)
  is lost on Key TU 0, however, the receiver's DPB slots `0..=7` still hold `S0`'s
  dimensions (`180p` or `360p`), so non-key standalone `intra_only` repairs force
  `size_from_ref = None` (`backend.rs`) and write explicit 16-bit dimensions.
- **Independent layers still need the base key on a key unit (2026-11-27):** a VP9
  enhancement frame of a key unit can be neither a key frame (it refreshes all eight slots)
  nor, shown, intra-only (`intra_only` is coded only when `show_frame = 0`, `VP9 §6.2`), so
  with `spatial.inter_layer = 0` it is an inter frame of intra blocks on the slots the base
  key filled (`begin_frame`, backend.rs). `Vp9StreamExtractor` therefore forwards `S0`'s key
  with every view's frame there (every layer is shown, so ffmpeg outputs both), and on a
  sparse enhancement the top view shows `S0` until the first enhancement frame coded without
  it. The layer table's `inter_layer_ref` stays 0 (nothing is predicted from `S0`); the gate's
  model is `vp9_forwarded_layers` (`eval/nceval/conformance.py`), tested by
  `independent_layer_views_forward_the_base_key_on_key_units` (nc-vp9 roundtrip).
- **Per-layer probability contexts (`BackendSpatial::context_use`, `VP9 §6.2`, `§7.2`, `§8.4`):**
  VP9 provides four probability contexts (`0..=3`); 3-layer SVC assigns
  `frame_context_idx = spatial_id` (`0, 1, 2`):
  1. Temporal layers `temporal_id > 0` read `context[spatial_id]` with
     `refresh_frame_context = 0`, so dropping `T1`/`T2` never perturbs `T0`.
  2. `S0`'s first `T0` frame after a key frame sets `refresh_frame_context = 0`
     (`!base_since_key`), because `VP9 §8.4` adapts the first post-key frame at
     `COUNT_SAT_AFTER_KEY` (`S1` on an upper-layer receiver, `S0` on a base-only
     receiver).
  3. Any non-key enhancement repair (`from_base_only` in Full SVC or `intra_only` in
     K-SVC) emits `error_resilient_mode = 1` (resetting all 4 contexts on receivers
     that decode it) and sets `context_diverged` on the other spatial layers so each
     diverged layer also emits `error_resilient_mode = 1` through its next `T0`
     picture, keeping `S0`, `S1`, and `S2` receivers synchronized across temporal
     layers.
- **Selective forwarding & `Vp9StreamExtractor` ([superframe.rs](../../crates/nc-vp9/src/superframe.rs)):**
  `Vp9StreamExtractor` tracks 8-slot DPB UIDs and `slot_sizes` across superframes,
  matches coded frames to `layer_sizes` by `(width, height)` (`select_top_index`,
  preserving correct view selection even when a middle layer `S1` was stripped in
  K-SVC), walks `ref_slots` backward from the target spatial layer, and appends a
  1-byte `show_existing_frame` whenever the selected top frame has `show_frame = 0`.
  Used uniformly by `nanocodec extract`, `nanocodec decode --operating-point`,
  `nc_decoder_set_operating_point`, and `nc_web::BrowserDecoder`.

### 14.3 Rate shares and packet-loss isolation

Screened on the same 3 stratified chart clips (`static_otw_homes390` incl. low rungs,
`pan_jaad_0101`, `crowd_pp22_051`), scoring every view at its own receiver wire rate:

| Mode / candidate (`s0 / s1` caps) | `720p` view vs single `720p` | `360p` view vs `360p` alone | `180p` view vs `180p` alone | Total vs 3-way simulcast |
|---|---:|---:|---:|---:|
| Full SVC `L3T1` (`0.08 / 0.26`) | `+38.19%` | `+21.58%` | `+0.47%` | `-8.87%` |
| **`L3T1_KEY` (`0.08 / 0.24`, unified default)** | **`+3.58%`** | **`-1.56%`** | **`+0.47%`** | **`-11.51%`** |
| `L3T1_KEY` (`0.09 / 0.25`) | `+4.32%` | `-2.40%` | `-2.15%` | `-11.08%` |
| `L3T1_KEY` (`0.10 / 0.26`) | `+5.18%` | `-3.05%` | `-4.12%` | `-10.59%` |

Stage 1's `spatial.key_s0_rate_share = 0.08`, `spatial.key_s1_rate_share = 0.24`, and
`spatial.key_base_rate_share = 0.32` carry over to VP9 without a per-codec fork (hitting
every target on the 3-clip screen and on 8/8-clip `L3T3_KEY`, with 8/8-clip `L3T1_KEY`
`180p` at `+6.8%`; see §14.5). Under packet loss in K-SVC, losing `S2` repairs `S2`
alone (`0` frozen frames on `S0` and `S1`, `0` keyframes), and losing `S1` on a non-key
unit leaves **both** `S0` (`180p`) and `S2` (`720p`) with **`0` frozen frames** while
`S1` repairs independently.

### 14.4 Stage 2 verification gates

All commands run from `~/nanocodec-data/worktrees/svc-key` with
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-key` and
`NC_NANOCODEC_BIN=~/nanocodec-data/targets/svc-key/release`:

```sh
# 1. Formatting, cross-target clippy (x86_64, aarch64, wasm32), workspace tests & layering
/home/mark/nanocodec-data/bin/cargo-capped fmt --all -- --check
/home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --workspace --all-targets -- -D warnings
/home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --target aarch64-unknown-linux-gnu --workspace --all-targets -- -D warnings
RUSTFLAGS="-C target-feature=+simd128" /home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --target wasm32-wasip1 -p nc-dsp -p nc-av1 -p nc-vp9 -p nc-encoder -p nc-cli --all-targets -- -D warnings
RUSTFLAGS="-C target-feature=+simd128" /home/mark/nanocodec-data/bin/cargo-capped clippy -j4 --target wasm32-unknown-unknown -p nc-web --lib -- -D warnings
/home/mark/nanocodec-data/bin/cargo-capped test -j4 --workspace
python3 tools/ci/check_layering.py && python3 tools/ci/check_test_modules.py

# 2. Landing conformance (AV1 + VP9: 1, 2, 3 layers + all KEY modes + presets + drops + S1/S2 loss)
python3 tools/ci/landing_conformance.py --codecs av1,vp9 --workers 4

# 3. Spatial syntax stress (AV1 + VP9, 48 seeds x 4 geometries per codec = 384 streams)
python3 tools/ci/syntax_stress.py --codecs av1,vp9 --spatial --seeds 1-48 --workers 4

# 4. Closed-loop loss simulation
pytest eval/tests/test_losssim.py
```

| Gate | Scope | Result |
|---|---|---|
| Byte-identity vs `variance-integration` (`52903ab1`) & Stage 1 (`9eb78608`) | `50` streams: all 6 codecs, 1/2/3-layer modes, all 20 prior presets, plus all 8 Stage 1 AV1 KEY & loss-repair streams | **50 / 50 SHA-256 byte-identical** |
| Single-layer Callgrind Ir delta | `31` frames `crowd_mot17_09` `720p` CBR `600 kbps` vs `variance-integration` | **AV1 Default `-0.0006%`, AV1 Fast `-0.0001%`, VP9 Default `-0.0018%`, H.264 Default `+0.0001%`** (all `<= 0.1%`) |
| `landing_conformance.py --codecs av1,vp9 --workers 4` | `200` AV1 + `201` VP9 streams (`L2T1..L3T3`, `L2T1_KEY..L3T3_KEY` × 3 clips × 2 rates, VP9 L3 Medium, VP9 L3 Fast, custom scales, `--frame-drop`, `S1`/`S2` loss); every OP and `Vp9StreamExtractor` view bit-exact in `vpxdec`, `ffmpeg`, `dav1d`, `aomdec`, and `nanocodec` | **401 / 401 streams bit-exact** |
| `syntax_stress.py --codecs av1,vp9 --spatial --seeds 1-48` | `48` seeds × `4` geometries × `2` codecs (`384` streams) cycling `L2T1..L3T3` and `L2T1_KEY..L3T3_KEY` | **384 / 384 streams bit-exact** |
| Closed-loop `losssim` (`pytest` + `88` real-clip VP9 runs) | `external_nyc_crowd_720p` & `fit_pan_jaad_0127` (`90 f`, `800 kbps`, `L2T1_KEY`, `L2T3_KEY`, `L3T1`, `L3T3`, `L3T1_KEY`, `L3T3_KEY`): `burst5`, `S2` loss, and `S1` loss across every subscriber OP (`88` VP9 runs + `12` `pytest` tests) | **88 / 88 runs: `0` corrupt frames, `0` decode errors, `0` mismatches, `0` response keyframes on upper-layer loss; `0` frozen frames on `720p` and `180p` under `S1` loss in K-SVC** |
| `fmt`, cross-target `clippy`, `cargo test --workspace`, `static_recovery`, layering | Workspace unit & integration tests (incl. `vp9_three_layer_svc_recovers_every_upper_layer` and `vp9_key_svc_recovers_every_upper_layer`), `nc-web` WASM target, `check_layering.py`, `check_test_modules.py` | **All pass** |

### 14.5 Stage 2 chart measurements (`svc_chart.py`, `8` scored chart clips, every view at its own wire rate)

> The branch's measurement, against anchors from older builds; the merge
> review's re-measurement on one build (§14.7) supersedes it where they differ.

Measured by `eval/nceval/svc_chart.py` ([svc-chart.md](../results/svc-chart.md))
across all `8/8` scored chart clips (`J_real` = PSNR-YUV, VMAF v1, MS-SSIM in
thirds), scoring every view strictly at the wire bits its receiver downloads
(`{S0..=S_k}` on key TUs and `{S_k}` alone on non-key TUs in KEY modes):

| Comparison (8/8 chart clips, every view at its own receiver rate) | Target | VP9 `L3T1_KEY` | VP9 `L3T3_KEY` | VP9 `L2T1_KEY` / `L2T3_KEY` | VP9 Full-SVC `L3T1` / `L3T3` ref |
|---|---|---|---|---|---|
| **`360p` view (`op 1`) vs standalone `360p` VP9 Default** | **`<= +8%`** | **`+1.6%`** (`20%` share) | **`-0.9%`** (`21%` share) | **`-0.6%` / `-4.0%`** (`21–22%` share) | `+26.6%` / `+22.2%` (`28%` share) |
| **`180p` view (`op 2`) vs standalone `180p` VP9 Default** | **`<= +5%`** | **`+6.8%`** (`7%` share; misses by `+1.8 pp`) | **`+2.3%`** (`7%` share) | — | `+6.1%` / `+2.7%` (`7%` share) |
| **`720p` view (`op 0`) vs single-layer VP9 Default `720p`** | **`<= +15%`** | **`+4.0%`** (`78%` share) | **`+2.0%`** (`77%` share) | **`+3.7%` / `+1.9%`** (`83% / 82%` share) | `+38.0%` / `+32.3%` (`100%` share) |
| **Total stream rate (uplink) vs full-SVC VP9 `L3T1` / `L3T3`** | report | **`-2.1%`** vs `L3T1` | **`-4.6%`** vs `L3T1` (`-0.0%` vs `L3T3`) | `+1.4%` vs `L2T1` / `+3.0%` vs `L2T3` | `0.0%` |
| **Total stream rate vs 3-way VP9 simulcast (`720p+360p+180p`)** | better in total; views `<= ~+5%` | **`-11.3%` total** (views `+4.0%`, `+1.6%`, `+6.8%`) | **`-13.7%` total** (views `+2.0%`, `-0.9%`, `+2.3%`) | `-18.2%` / `-20.0%` vs 2-way simulcast | `-9.2%` / `-13.7%` total |
| **Encode CPU (Callgrind, 3 timing clips at `600 kbps`) vs single-layer VP9 `720p`** | **`<= 1.5×`** | **`1.394×` mean** (`1.381×` median; `67.6*` fps x86) | **`1.283×` mean** (`1.289×` median; `73.5*` fps x86) | **`1.320×` / `1.209×`** (`71.4*` / `78.0*` fps) | `1.631×` / `1.625×` (`57.8*` / `58.0*` fps) |
| **vs `libvpx` `vp9_spatial_svc_encoder` (`rt 7` / `rt 9`) in same mode** | report | **Total `-48.4%` / `-48.3%`**; `720p` `-42.3%` / `-42.3%`; `360p` `-53.8%` / `-50.1%`; `180p` `-42.8%` / `-40.6%` | **Total `-70.4%` / `-68.0%`**; `720p` `-65.0%` / `-63.2%`; `360p` `-67.5%` / `-57.8%`; `180p` `-62.8%` / `-57.2%` (`5–7/8` overlap) | `L2T1_KEY`: `-55.2%` / `-51.0%` total; `-45.0%` / `-41.9%` `720p`; `-55.5%` / `-52.6%` `360p` | `L3T1`: `-46.5%` / `-46.8%` total |

(VP9 L3 Fast in `L3T1_KEY` vs `L3T1`: `-28.7%` vs `-29.0%` op 0 vs `x264`, `+23.6%`
`360p` view vs `+49.6%` in full SVC, `+19.4%` vs `+19.8%` `180p` view, `+21.4%` `720p`
view vs `+57.7%` in full SVC, `0.900×` VP9 Default instructions / `95.2*` fps x86 vs
`76.6*` fps in full SVC.)

**Missed target (`VP9 L3T1_KEY` `180p` view at `+6.8%` vs `<= +5%`; `L3T3_KEY` meets it at `+2.3%`):**
Across all 8 chart clips at `7%` of total stream bitrate (`~12–24 kbps` on low rungs),
both VP9 `L3T1` (`+6.1%`) and `L3T1_KEY` (`+6.8%`, PSNR `+5.6%`, VMAF `+9.1%`) sit
slightly above `+5%` vs standalone `180p` VP9 Default: VP9's uncompressed + compressed
frame header (`~18 B/frame`), trailing 1-byte `show_existing_frame` + superframe index
(`5–6 B/unit` in `svcbase`), and spatial segmentation map take a larger share of the
`180p` bit budget than in AV1 (`+4.6%`), and `S0`'s first post-key `T0` frame suppresses
`refresh_frame_context` (`COUNT_SAT_AFTER_KEY`, `VP9 §8.4`). With temporal hierarchy
(`L3T3_KEY`), `T0` boost brings VP9 `180p` to **`+2.3%`** (`<= +5%`). Raising
`key_s0_rate_share` from `0.08` to `0.09` brings `L3T1_KEY` `180p` inside `+5%` at
`+0.7 pp` cost to `720p`, kept at `0.08 / 0.24` so engine defaults stay codec-neutral.

**`libvpx` `L3T3_KEY` & `rt 7 L2T1_KEY` chart-set note:**
`nceval.chart.anchor_points` intersects the `x264`-overlapping clip set across every
point in `svc_chart.py`'s `POINTS`. Just like `libvpx` `L2T3` (already omitted from
`POINTS`), `libvpx-svc-cpu{7,9}-L3T3_KEY` (`40/20/40` temporal split) and
`libvpx-svc-cpu7-L2T1_KEY` lack `x264` overlap on `crowd_mot20_06`,
`lowlight_bdd_00ce95b0`, and `pan_jaad_0101`, which would drop the shared chart from
`8/8` to `5/5` clips. `svc_chart.py` therefore retains the five `8/8`-overlapping
`libvpx` 3-layer / KEY rows in `svc-chart.md` while their pairwise BD-J numbers are
reported above.

### 14.6 Limitations

1. **Standalone `intra_only` enhancement repair bit cost + context reset:** Repairing
   a lost enhancement layer without a keyframe in K-SVC emits a standalone intra
   picture with `error_resilient_mode = 1`, temporarily resetting the 4 probability
   contexts through each layer's next `T0` frame (`context_diverged`).
2. **8-slot DPB saturation in 3-layer VP9 `T3`:** `L3T3` and `L3T3_KEY` use temporal
   slots `0..=5` plus scratch slots `6, 7` (for `T2` inter-layer prediction in Full
   SVC and hidden `T2` `show_existing_frame` slots in K-SVC), leaving no free slot
   for simultaneous `ltr.interval > 0` or `refs.second`.
3. **Decimated enhancement (`enhancement_interval > 1`) remains 2-layer only:**
   Rejected with `ConfigError::SpatialScalability` when `spatial.layers == 3`.

### 14.7 Merge review (svc-key-merge, 2026-11-14)

Cherry-picked onto the landed stage 1 (conflicts: `backend.rs` doc cite,
nc-web and roundtrip tests beside today's analysis additions, chart data),
then:

- `Vp9StreamExtractor` and its frame-prefix parser moved out of
  `superframe.rs` (1200 lines) into `extract.rs` with its own module doc;
  `superframe.rs`'s doc now covers hidden lower layers and the K-SVC hidden
  top layer.
- VP9 L3 Medium / VP9 L3 Fast take the pins VP9 L2 Medium / VP9 L2 Fast got
  before the VP9 Default CPU cut (`88a246f4`, landed after the branch was cut),
  so the three-layer presets code with the values they were built and measured
  with; their streams differ from the branch's by that alone.
- `THIRD_PARTY.md`: the SVC reference structures follow libaom
  `svc_encoder_rtc` `set_layer_pattern` and libvpx `vp9_svc_layercontext.c`
  (structure, no code); before, only module docs said so.
- The nc-web VP9 K-SVC test updated to the current `BrowserEncoder` API.
- **Bug fixed:** `nanocodec extract --codec vp9 --operating-point N` (with
  and without `--layer-md5`) mapped N to a spatial view as `N / (ops /
  layers)`, which fails when the enhancement layer is decimated
  (`enhancement_interval > 1` with temporal layers: three operating points
  over two layers). On those streams it refused operating point 2 ("out of
  range"), where `variance-integration` extracted them; 16 of 520 VP9 stress
  streams (seeds 63, 93, 102, 117) failed on it. The view is now looked up
  from the sidecar's operating-point masks (`sidecar_view`), and the
  conformance harness (`gate_vp9_operating_points`) maps operating points to
  views the same way instead of assuming a fixed stride.
- Reviewed and kept: the scratch slot a hidden `T2` picture refreshes for its
  `show_existing_frame` (`hidden_scratch_slot`; `S1` and `S2` of three share
  slot 7, which is safe because only the same unit's `show_existing_frame`
  reads it), the per-layer `context_diverged` error-resilience rule, and the
  decoder's operating-point path through the extractor.

Gates (x86, build `463b5f14` before the rebase; the rebase changed no stream code):

| Gate | Result |
|---|---|
| Identity vs `variance-integration` (`ident.py`, existing set as in §13.7) | **84/84 identical** |
| AV1 K-SVC streams vs stage 1 | 24/24 identical |
| VP9 modes vs the branch (L2T1/L2T3_KEY, L3T1-3, L3T1-3_KEY, presets) | identical except VP9 L3 Medium / L3 Fast (the pins) |
| clippy x86_64 / aarch64 / wasm32; tests nc-vp9 (incl. roundtrip three-layer and K-SVC receivers), nc-encoder, nc-capi, nc-web, nc-cli (`static_recovery` incl. `vp9_three_layer_svc_recovers_every_upper_layer`) | pass |
| `landing_conformance.py --codecs vp9,av1` (VP9 L3T1-3 and every KEY mode x 3 clips x 2 rates, VP9 L3 Medium presets; every operating point and extracted stream in vpxdec, ffmpeg and ours) | **401/401 bit-exact** |
| `syntax_stress.py --codecs vp9 --spatial --seeds 1-130` (about 40 seeds draw a KEY structure) | **520/520 match** (after the extract fix; 504/520 before) |
| `vp9_conformance.sh` (decoder changed: operating points through the extractor) | 303/303 vectors bit-exact; single-layer VP9 decode instructions unchanged (1818.3M both, crowd_mot17_09 31 f) |
| Loss (`losssim`, VP9 L2T1/L2T3/L3T1/L3T3_KEY, as §13.7) | **52/52 runs: 0 corrupt, 0 errors, 0 mismatches, 0 keys in response to S1/S2 loss**; views that do not take the lost layer lose 0 frames |

Re-measured headline (8 chart clips, all 11 in brackets; ours / branch):

| | L3T1_KEY | L3T3_KEY | target |
|---|---|---|---|
| 360p view | +1.2% (+2.5%) / +1.6% | -1.9% (+1.0%) / -0.9% | <= +8% |
| 180p view | +4.8% (**+5.9%**) / +6.8% | +0.9% (+3.9%) / +2.3% | <= +5% |
| 720p view | +3.5% (+3.2%) / +4.0% | +1.4% (+2.9%) / +2.0% | <= +15% |
| total vs full SVC L3T1 | -1.5% (-0.9%) / -2.1% | -3.9% (-1.8%) / -4.6% | report |
| total vs three-way simulcast | -11.8% (-11.4%) / -11.3% | -14.3% (-12.5%) / -13.7% | better |
| encode instructions vs single-layer VP9 | **1.64x** / 1.39x | 1.50x / 1.28x | <= 1.5x |

Missed: L3T1_KEY CPU (1.64x; the single-layer anchor got about 12% cheaper
with the VP9 Default CPU cut, which the svc3 presets do not take) and the
L3T1_KEY 180p view on the 11 clips (+5.9%; it holds on the chart's 8).
Full SVC VP9 L3T1 on this build: 720p view +35.6%, 360p +23.6%, 180p +5.2%,
1.90x. libvpx L3T1_KEY (speed 9 / 7): total +95.9% / +96.9% BD-J against
our full-SVC L3T1 (11 clips, 9 overlapping). Details:
[svc-chart.md](../results/svc-chart.md).


## 15. Post-merge K-SVC CPU, VP9 `180p` view, and WebRTC `L1T2` / `L1T3` check (`feature/svc-next`, 2026-11-14)

Branch `feature/svc-next` (worktree `~/nanocodec-data/worktrees/svc-next`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-next`, rebased onto
`variance-integration` at `d5c99c9b`) resolves the three items still open after
the §13.7 / §14.7 K-SVC merge review and audits WebRTC single-spatial-layer
temporal scalability (`L1T2`, `L1T3`) on AV1 and VP9.

### 15.1 Headline targets vs merge review (§13.7, §14.7)

| Item | Reviewer (§13.7 / §14.7) | `d5c99c9b` base | `feature/svc-next` | Target |
|---|---:|---:|---:|---:|
| AV1 `L3T1_KEY` encode CPU vs single-layer AV1 Default (Callgrind, 3 clips) | `1.53×` | `1.533×` (`1.522×` Jetson cycles) | **`1.427×`** (**`1.434×`** Jetson cycles) | `<= 1.5×` |
| VP9 `L3T1_KEY` encode CPU vs single-layer VP9 Default (Callgrind, 3 clips) | `1.64×` | `1.636×` (`1.606×` Jetson cycles) | **`1.472×`** (**`1.465×`** Jetson cycles) | `<= 1.5×` |
| VP9 `L3T1_KEY` `180p` view vs standalone `180p` (all 11 natural VAL clips; 8 chart clips in `[]`) | `+5.9%` [`+4.8%`] | `+7.0%` [`+5.9%`] | **`+1.3%`** [**`-2.0%`**] | `<= +5%` |

Note on the `d5c99c9b` anchor shift (`+1.1 pp` on standalone `180p`): between the
merge review (`95728f25`) and `d5c99c9b`, commit `32993d2c` enabled evidence-based
adaptive resolution on single-layer presets, improving the standalone `180p`
anchor on starved low rungs while leaving spatial SVC streams unchanged. Against
the stricter `d5c99c9b` anchor, VP9 `L3T1_KEY` `180p` improves by **`-5.7 pp`**
across all 11 clips (`+7.0% -> +1.3%`) and **`-7.9 pp`** on the 8 chart clips
(`+5.9% -> -2.0%`).

### 15.2 Task 1 — AV1 and VP9 `L3T1_KEY` encode CPU (`356a37fb`)

> **Historical, removed 2026-12-03.** This section predates the one-path bundle and names what it deleted: source analysis and its switch (`analysis.recon_reference`, `ReferenceSource`, the kept source frames), row sampling (`analysis.frame_sample_rows`), even-row statistics (`analysis.preanalysis_rows`), the non-mean pyramid levels (`analysis.pyramid_downsample`), the search's own zero-vector SADs (`analysis.zero_sads_from_pre` is now the only behaviour) and the two-path scene fit. Every codec and preset now analyses against the reconstruction, whole frame, on 2x2-mean levels (docs/handoff/static-detect.md, "One path: built").

1. **Diffing SVC presets against post-`88a246f4` / `c9d12db4` / `c4ede4f2` single-layer Defaults:**
   - **AV1 (AV1 L2 Medium, AV1 L2 Fast, AV1 L3 Medium, AV1 L3 Fast):** Unpinned
     `av1.inter_rounding_q7` (pinned to `48` before `c4ede4f2` moved Default to `41`)
     and `decision.seed_refine_ratio` (pinned to `0`, now inheriting Default's `1.1`,
     `c9d12db4`). Together: `-1.2%` Callgrind Ir (`1.533× -> 1.515×`), neutral BD-J.
   - **VP9 (VP9 L2 Medium, VP9 L3 Medium, VP9 L3 Fast):** Screened each lever of
     `88a246f4`'s single-layer Default CPU cut on SVC. Inheriting
     `vp9.tx_search_min_levels = 4`, `vp9.inter_tx_split_spread = 4`,
     `quant.trellis_lambda_scale = 0.25`, and `decision.intra_gate_variance = 36`
     cuts `-6.0%` Callgrind Ir (`1.636× -> 1.538×`) with `-0.4 pp` better `180p` BD-J,
     whereas inheriting `vp9.inter_intra_dc_only = 1` regressed `pan_jaad_0101` by
     `+1.8%` (inter-frame directional intra on disoccluded pan borders), so
     `vp9.inter_intra_dc_only = 0` stays pinned in VP9 L2 Medium and VP9 L3 Medium.
2. **Engine-wide cross-layer motion seeding and redundant-analysis elimination
   ([analyzer.rs](../../crates/nc-analysis/src/analyzer.rs),
   [motion.rs](../../crates/nc-analysis/src/motion.rs),
   [spatial_encode.rs](../../crates/nc-encoder/src/spatial_encode.rs)):**
   - **Cross-layer `2:1` HME seeding (`external_hme` / `can_seed_cross_layer_hme`):**
     When `S_k` (`k > 0`) has an exact `2×` size ratio to `S_{k-1}`, `S_{k-1}` is at
     least `(2 * SB, SB)` = `128×64` luma samples (so `S_{k-1}`'s quarter-resolution
     plane covers `HME_BLOCK` without matching border padding), and both layers share
     the same temporal reference distance, `next_layer_hme_seed` scales `S_{k-1}`'s
     `32×32` motion grid (`aggregated[1].blocks`) by `2` into
     `Analyzer::analyze_written_spatial`, bypassing `S_k`'s `quarter` + `half` HME
     search in `SbSearchContext::hme_or_seed` and running `full_pel` directly.
   - **Lazy HME pyramid construction (`ensure_hme_pyramids`):** `SourceFrame` skips
     building `half` / `quarter` pyramids when `seeded`, `!run_motion`, or on an
     `external_hme_seeded` layer's initial unreferenced frame, and builds any missing
     current or reference pyramid on demand if an unseeded HME search runs later.
   - **Skipping discarded temporal motion search on key / repair enhancement units:**
     When an enhancement picture codes `intra_only` (K-SVC standalone repair) or
     `layer_reset && predicts_from_lower` (key / inter-layer repair TU), `run_motion`
     is `false` so `analyze_written_spatial` runs only pre-analysis and stillness.

**Measured CPU (3-clip geomean, `150 f` `720p30` @ `600 kbps`):**
- **x86_64 Callgrind Ir (`svc_chart.py time`: `lowlight_city_night`, `crowd_mot17_09`, `bodycam_bc1`):**
  - AV1 `L3T1_KEY`: `1.533×` (`[1.584, 1.509, 1.508]`) -> **`1.427×`** (`[1.463, 1.421, 1.398]`, `-6.9%`); `L3T3_KEY`: `1.408× -> 1.322×`; full-SVC `L3T1`: `1.870× -> 1.763×`.
  - VP9 `L3T1_KEY`: `1.636×` (`[1.590, 1.662, 1.656]`) -> **`1.472×`** (`[1.481, 1.498, 1.437]`, `-10.0%`); `L3T3_KEY`: `1.498× -> 1.400×` (`[1.389, 1.441, 1.370]`); full-SVC `L3T1`: `1.898× -> 1.738×` (`[1.698, 1.825, 1.693]`).
- **Jetson Orin Nano ARM64 NEON (`jperf.py --rounds 3`: `crowd_mot17_09`, `bodycam_bc1`, `lowlight_pp22_004`):**
  - AV1 `L3T1_KEY` cycles: `1.522×` (`1.546 / 1.506 / 1.514`) -> **`1.434×`** (`1.471 / 1.402 / 1.429`, `-5.8%`); instructions `1.589× -> 1.494×`.
  - VP9 `L3T1_KEY` cycles: `1.606×` (`1.658 / 1.657 / 1.508`) -> **`1.465×`** (`1.517 / 1.472 / 1.407`, `-8.8%`); instructions `1.655× -> 1.511×`.

### 15.3 Task 2 — VP9 `L3T1_KEY` `180p` view (`2890e0b6`)

- **Root cause (`L3T1_KEY` `+7.0%` vs `L3T3_KEY` `+3.9%` on `180p`):**
  In `nc-encoder`, `ReuseTerm` keeps `plan.block_qp = true` on every frame, and on
  flat temporal structures (`L3T1_KEY`, where `position.is_flat() == true`, unlike
  `L3T3_KEY`), `CyclicCadence` and `InFrameControl` request small `±2..8` qindex
  offsets on every inter `S0` (`320×180`) frame. Because VP9 spatial frames use
  `Segmentation::standalone()` (`VP9 §6.2.11`, `§6.4.8`) so probability state never
  diverges across operating points, enabling segmentation writes `update_data = 1`,
  seven `tree_probs`, `FeatureData`, and an explicit `segment_id` on **every** block
  including `skip = 1` blocks (`~140–200 bits/frame` = `4.2–6.0 kbps`, `15–50%` of
  `S0`'s low-rung budget). Even when every block took segment `0`, `standalone()`
  still emitted `~75 bits/frame` for an empty table and all-zero map.
- **Structural fix ([backend.rs](../../crates/nc-vp9/src/backend.rs), [recorder.rs](../../crates/nc-vp9/src/recorder.rs)):**
  1. `THREE_LAYER_S0_MIN_SEGMENT_OFFSET = 16`: on `S0` of 3-layer spatial streams,
     `Vp9Backend::block_qp_offset` ignores small nudges (`|requested| < 16` qindex)
     whose map tax exceeds their distortion gain on `320×180`, while letting large
     `ReuseTerm` static-recovery refinements (`>= 16` qindex) pass through
     (`vp9_three_layer_svc_recovers_every_upper_layer` passes unchanged).
  2. `Vp9Backend::finish_segment_quantizers`: when a spatial frame finishes with
     `segmentation.features == SegmentFeatures::default()`, switches `header.segmentation`
     to `Segmentation::disabled` and omits recorded `SEGMENT_TREE_SLOT` bits in
     `TileRecorder::finish_with_modes`.

**Re-measured chart summary (`8` chart clips; all `11` natural VAL clips in brackets; vs `d5c99c9b` anchors):**

| Metric | AV1 `L3T1_KEY` | AV1 `L3T3_KEY` | VP9 `L3T1_KEY` | VP9 `L3T3_KEY` | Target |
|---|---:|---:|---:|---:|---:|
| `360p` view vs `360p` alone | `+0.8%` (`+1.6%`) | `-1.1%` (`+1.4%`) | **`+1.2%` (`+2.2%`)** | **`-2.1%` (`+1.4%`)** | `<= +8%` |
| `180p` view vs `180p` alone | `+2.6%` (`+5.2%` / `+4.1%` vs §13.7) | `-0.7%` (`+2.8%`) | **`-2.0%` (`+1.3%`)** | **`-0.3%` (`+3.1%`)** | `<= +5%` |
| `720p` view vs single layer | `+7.6%` (`+6.0%`) | `+8.2%` (`+9.2%`) | **`+3.7%` (`+3.9%`)** | **`+1.7%` (`+4.3%`)** | `<= +15%` |
| Total vs full SVC `L3T1` | `+0.6%` (`+0.5%`) | `+0.6%` (`+2.7%`) | **`-0.8%` (`-0.8%`)** | **`-2.8%` (`-1.0%`)** | report |
| Total vs 3-way simulcast | `-6.9%` (`-7.5%`) | `-7.1%` (`-5.7%`) | **`-12.1%` (`-11.1%`)** | **`-14.2%` (`-11.5%`)** | better |
| Encode CPU vs single layer (Callgrind) | **`1.43×`** | **`1.32×`** | **`1.47×`** | **`1.40×`** | `<= 1.5×` |

(Note on AV1 `180p` `+5.2%` vs `d5c99c9b`: AV1's `S0` stream is near §13.7's
`+4.8%` on `95728f25`; the anchor delta comes from `32993d2c`'s single-layer `180p`
gain plus `-0.6 pp` improvement from AV1 L3 Medium inheriting `inter_rounding_q7 = 41`.)

### 15.4 Task 3 — WebRTC `L1T2` / `L1T3` audit and small gaps closed (`e0c7c049`)

**Audit against W3C WebRTC-SVC (`L1T2` dyadic `T0, T1`; `L1T3` dyadic `T0, T2, T1, T2`):**
- **Already present and verified:**
  - `structure.rs` emits strict low-delay dyadic mini-GOPs (`L1T2`: `T0` refreshes
    slot `0`, `T1` non-reference; `L1T3`: `T0` -> slot `0`, `T2` non-ref from slot `0`,
    `T1` -> slot `1` from slot `0`, `T2` non-ref from slot `1`), with `0` reorder delay,
    `T0`-only LTR marking/recovery, and `FrameMetadata { index, temporal_layer,
    frame_type, references }` populated for RTP Dependency Descriptor / VP9 payload
    descriptor `P`/`U`/`D` generation.
  - AV1 signals `operating_points_cnt_minus_1 = T - 1` (`AV1 §6.4.1`) and
    `obu_extension_header(temporal_id, 0)` (`AV1 §5.3.3`) whenever `temporal_layers > 1`,
    verified via both `nanocodec extract` and `dav1d --oppoint` / `aomdec --oppoint`.
  - `--scalability L1T1|L1T2|L1T3` is accepted by `nanocodec encode`.
- **Small gaps found and closed:**
  1. **VP9 single-layer temporal extraction (`nc_vp9::access_unit_layer` in
     [extract.rs](../../crates/nc-vp9/src/extract.rs), wired in
     [extract.rs](../../crates/nc-cli/src/extract.rs)):** `nanocodec extract --codec vp9
     --temporal-layers <2|3> [--list | --max-layer M]` previously returned
     `"VP9 temporal layer extraction is not supported"`. Now classifies VP9 packets
     from `refresh_frame_flags` (`VP9 §6.2`) and writes valid extracted IVF sub-streams.
  2. **C API packet dependency list (`nc_encoder_packet_references` in
     [nanocodec.h](../../crates/nc-capi/include/nanocodec.h) and
     [ffi.rs](../../crates/nc-capi/src/ffi.rs)):** `nc_packet` exposed `temporal_layer`
     and `nc_decoder_decode` accepted `references`, but `FrameMetadata::references` was
     not exposed to C senders for RTP Dependency Descriptor / VP9 `P_DIFF` emission.
  3. **Browser encoder `temporal_layer` getter ([lib.rs](../../crates/nc-web/src/lib.rs)):**
     `BrowserEncoder` exposed `key`, `repeat`, and `quantizer`, but dropped
     `FrameMetadata::temporal_layer`. Added `BrowserEncoder::temporal_layer`.
  4. **CI conformance & stress coverage
     ([temporal_layers_conformance.sh](../../tools/ci/temporal_layers_conformance.sh),
     [landing_conformance.py](../../tools/ci/landing_conformance.py),
     [stress_matrix.py](../../eval/nceval/stress_matrix.py)):** Added `vp9` to
     `temporal_layers_conformance.sh` (`30/30` sub-streams bit-exact in `vpxdec`,
     `ffmpeg`, and `nanocodec`), added fixed `L1T2` and `L1T3` (with sub-stream
     extraction gating) to `landing_conformance.py` for AV1 and VP9, and added
     `"layers2-fixed"` (`L1T2` with `layers.adaptive=0`, WebRTC's fixed `L1T2` mode)
     to `stress_matrix.py`.
- **Remaining non-bitstream scope note (reported, not built):** RTP packetization
  itself (RFC 9628 VP9 payload descriptor `T/U/P_DIFF/tl0picidx`, AOM RTP Dependency
  Descriptor extension) lives in the caller's WebRTC transport above `nc-capi` /
  `nc-encoder`, using `nc_packet.{index, keyframe, temporal_layer}`,
  `nc_encoder_packet_references`, and `nc_encoder_packet_layers`.

### 15.5 Verification gates (`feature/svc-next`)

| Gate | Scope | Result |
|---|---|---|
| Non-SVC byte-identity vs `d5c99c9b` | `26` streams across all 6 codecs (`default` + `<codec>-fast`, `L1T2`, `L1T3`, LTR, intra refresh, `--frame-drop`, adaptive resolution) | **26 / 26 SHA-256 byte-identical** |
| Off-path single-layer instruction delta | Callgrind `31 f` `crowd_mot17_09` `720p` @ `600 kbps` + Jetson `150 f` `jperf.py` | **Callgrind: AV1 Default `+0.0003%`, AV1 Fast `+0.0005%`, VP9 Default `+0.0117%`, H.264 `+0.0049%`**; **Jetson: AV1 `-0.00%`, VP9 `-0.01%`, H.264 `+0.00%`** (all `<= 0.1%`) |
| `landing_conformance.py --codecs av1,vp9 --workers 4` | `203` AV1 + `204` VP9 streams (`L1T2`, `L1T3`, `L2T1..L3T3`, `L2T1_KEY..L3T3_KEY`, all presets, `--frame-drop`, `S1`/`S2` loss) across `dav1d`, `aomdec`, `vpxdec`, `ffmpeg`, `nanocodec` | **407 / 407 streams bit-exact** |
| `temporal_layers_conformance.sh` | `30` AV1 + `30` VP9 single-spatial-layer temporal sub-streams (`L1T2`, `L1T3`, adaptive & fixed, multi-res, key-interval) | **60 / 60 sub-streams bit-exact** |
| `syntax_stress.py` (`--spatial` `1-48` + single-layer `1-24`) | `384` spatial streams (`AV1` + `VP9`, `48 × 4` geometries) + `192` single-layer streams (incl. `layers2-fixed`) | **576 / 576 streams match every decoder** |
| Closed-loop `losssim` (`60` real-clip KEY runs + `pytest`) | AV1 & VP9 `L2T1_KEY`, `L2T3_KEY`, `L3T1_KEY`, `L3T3_KEY` (`burst5`, `S2` loss, `S1` loss across subscriber OPs) + `11` `test_losssim.py` cases | **60 / 60 runs: `0` corrupt, `0` errors, `0` mismatches, `0` response keys on `S1`/`S2` loss** |
| `fmt`, cross-target `clippy`, workspace & `static_recovery` tests, `capi_check.sh` | `x86_64`, `aarch64`, `wasm32-wasip1`, `wasm32-unknown-unknown`; `nc-analysis`, `nc-av1`, `nc-vp9`, `nc-encoder`, `nc-capi`, `nc-web`, `nc-cli` (`29/29` integration incl. `13/13` `static_recovery`); `check_layering.py`; `pytest` (`59` eval tests) | **All pass** |

### 15.6 Limitations

1. **VP9 `inter_intra_dc_only = 0` retained on VP9 L2 Medium / VP9 L3 Medium:** Single-layer
   VP9 Default uses `inter_intra_dc_only = 1` (`88a246f4`), whereas SVC keeps `0` to
   avoid `+1.8%` pan regression on disoccluded borders (`~3%` CPU left on the table).
2. **Cross-layer HME seeding requires `2:1` adjacent scale, `lower_size >= 128×64`, and equal reference distance:**
   Custom non-`2:1` geometries (`spatial-l3-custom`), sub-`128×64` synthetic thumbnails,
   and mixed temporal hierarchies fall back to independent per-layer HME.
3. **Standalone K-SVC repair cost and 8-slot VP9 `L3T3` saturation:** Unchanged from
   §13.6 and §14.6.

### 15.7 Merge review (svc-next-merge, 2026-11-14)

Rebased onto `variance-integration` at `316cbaaf` (conflicts only in the four
AV1 SVC presets: kept the new `rate.period_ceiling = 0` pins, dropped the
`inter_rounding_q7` / `seed_refine_ratio` pins as the branch intends; the VP9
SVC presets already carried their period-ceiling pins), then one review commit:

- `SpatialLayerPlan::uses_temporal_motion` / `analysis_distance` state once
  which enhancement pictures search motion and at what distance; the analysis
  skip and the cross-layer HME seed read them (the branch derived each rule
  twice). The S0 seed keeps S0's own reference distance (an analysis-distance
  rule there would wrongly match a key S0's motion to an independent-layer S1
  reset). `HME_SEED_STEP` names the 2:1 step; the S1/S2 reallocation-split
  comment lost in the `encode_upper_layer` split is back.
- C API: the header says an empty dependency list is count 0 and a NULL
  pointer, and that `nc_encoder_flush` clears it. Signature matches `ffi.rs`;
  the only `unsafe` is there, with `SAFETY` comments.
- Measured effects added to the HME-seeding and the three-layer S0 segment
  floor comments.

Checked and kept: dependencies stay one-way (nc-analysis gets an optional seed
grid, nc-encoder stays codec-neutral, the segment rules live in nc-vp9);
`access_unit_layer` (VP9 temporal classification from `refresh_frame_flags`)
and its encoder-metadata test; the `layers2-fixed` stress structure.

Re-measured on one build pair, the rebased head without the branch
(`316cbaaf`) vs with it (`7b3bab41`), every anchor from the base build
(identical single-layer streams):

| | base (ours / branch) | merged (ours / branch) | target |
|---|---|---|---|
| AV1 L3T1_KEY instructions vs single layer (callgrind, 3 clips) | 1.534x / 1.533x | **1.428x** / 1.427x | <= 1.5x |
| VP9 L3T1_KEY instructions vs single layer | 1.634x / 1.636x | **1.470x** / 1.472x | <= 1.5x |
| AV1 L3T1_KEY Jetson cycles (min of 3 interleaved, CBR 600 both) | 1.520x / 1.522x | **1.433x** / 1.434x | <= 1.5x |
| VP9 L3T1_KEY Jetson cycles | 1.588x / 1.606x | **1.457x** / 1.465x | <= 1.5x |
| VP9 L3T1_KEY 180p view vs 180p alone, 11 clips [8] | +7.0% [+5.9%] | **+1.3% [-2.0%]** / +1.3% [-2.0%] | <= +5% |
| VP9 L3T1_KEY 720p view vs single layer, 11 [8] | +2.9% [+2.6%] | +3.9% [+3.7%] | <= +15% |
| VP9 L3T1_KEY total vs three-way simulcast, 11 | -11.5% | -11.1% | better |
| AV1 L3T1_KEY 720p view, 11 [8] | +5.4% [+7.0%] | +6.0% [+7.6%] | <= +15% |
| AV1 L3T1_KEY 180p view, 11 [8] | +5.2% [+3.0%] | +5.2% [+2.6%] | <= +5% |
| AV1 L3T1_KEY total vs three-way simulcast, 11 | -8.0% | -7.5% | better |

Every claim holds. The CPU cut costs about +0.6 pp (AV1) / +1.0 pp (VP9) on
the 720p view and 0.4-0.5 pp of the gain over simulcast, which the branch did
not report. AV1's 720p view was already +7.0% on the 8 clips at the base:
its rise from §13.7's +4.3% is the single-layer anchor improving upstream,
not this branch. Jetson jperf (crowd_mot17_09, bodycam_bc1, lowlight_pp22_004,
150 f): single-layer instructions AV1 +0.00%, VP9 +0.02-0.04% (the extra
spatial checks in `block_qp_offset`), cycles within noise.

Gates (x86, build `7b3bab41`):

| Gate | Result |
|---|---|
| Identity vs base (`ident.py nonsvc`, 24 f, CBR 600, 2 clips): every codec's Default and non-SVC preset, `--temporal-layers 3` on all six codecs, AV1/VP9 L1T2/L1T3 (adaptive and fixed), LTR, intra refresh, frame drop | **74/74 identical** |
| `landing_conformance.py --codecs av1,vp9` (every SVC and KEY mode, svc presets, drops, S1/S2 loss, and the new fixed L1T2/L1T3 cases with their extracted sub-streams; dav1d, aomdec, vpxdec, ffmpeg and ours) | **407/407 bit-exact** |

The full gate (clippy on three targets, tests incl. `static_recovery`, the rest of landing conformance) ran in `NC_LAND_MODE=full tools/dev/land.sh`.


### 15.8 The AV1 K-SVC 720p-view gap to single layer (svc-next-merge follow-up, 2026-11-15)

The AV1 L3T1_KEY 720p view moved from +4.3% (§13.7, build `95728f25`) to
+7.0% (`316cbaaf`) vs single-layer AV1 Default on the chart's 8 clips, and
to +10.8% at `d30cce2e`. Decomposed with each build's own curves:

- `95728f25 -> 316cbaaf`: the SVC view is unchanged (+0.1% BD-J against the
  old view; 0.0% on six clips, +1.3% on static_london_bus from extra low
  rungs). The single-layer anchor gained -6.3% on static_otw_homes390 and
  -14.0% on static_london_bus (starved rungs, 40-150 kbps; 300 kbps and up
  byte-identical). Bisected by stream size to `32993d2c` (adaptive
  resolution switches down only on measured evidence): before it, single
  layer dropped those two clips to half size at the starved rungs and coded
  them worse. Now it codes them as adaptive resolution off would
  (forcing `resolution.adaptive=0` at `316cbaaf` moves the anchor 0.0%).
  Spatial SVC rejects adaptive resolution and never had that handicap:
  there is nothing to fix in SVC. `rate.period_ceiling` (streams
  identical within one key period) and the `rate.max_quality_qp` backstop
  (0.0%) were ruled out.
- `316cbaaf -> d30cce2e`: `rate.key_still_boost 6` (`195d1297`) improves
  single layer on still cameras; the AV1 SVC presets pinned it to 0. It
  could not act on SVC anyway: the spatial path told each layer's rate
  controller the start-up camera motion but not the start-up still share
  (`observe_startup_still`), so `key_still_offset` saw a moving scene
  (streams identical with the boost 6 and 0). Fixed in `spatial_encode.rs`
  (S0 and the enhancement layers); identical streams wherever the boost is
  0.

With the fix, AV1 L2 Medium and AV1 L3 Medium take the boost (the Fast presets keep
the pin, as AV1 `fast`). svc_chart, 11 clips [8]:

| L3T1_KEY | pinned (`d30cce2e`) | fixed + boost | target |
|---|---|---|---|
| 720p view vs single layer | +8.5% [+10.8%] | **+5.1% [+6.3%]** | <= +15% |
| 360p view vs 360p alone | +3.6% [+3.4%] | **+1.0% [+0.1%]** | <= +8% |
| 180p view vs 180p alone | +5.7% [+3.1%] | **+4.4% [+1.8%]** | <= +5% |
| total vs three-way simulcast | -5.9% [-4.7%] | **-9.0% [-9.0%]** | better |
| full SVC L3T1 720p view | +40.3% [+42.4%] | +37.0% [+38.5%] | |

Per clip (8, 720p view vs the pinned view): static_otw_homes390 -11.8%,
static_london_bus -11.4%, bodycam_airport -8.8%, crowd_pp22_051 -1.2%, the
other four 0.0%. AV1 medium L2T1 720p view: -2.6% (bodycam_airport -10.5%,
static_london_bus -4.7%). Single key, 900 frames, static_chirla 1080x720
CBR 400, L3T1_KEY: the key goes qindex 165 -> 128, the first 150 frames 179
-> 157, later segments within 3 qindex of the pin, rate 371 -> 373 kbps,
no new overflow.

Identity vs `d30cce2e`: 74/74 non-SVC streams, 24/24 VP9 SVC/K-SVC streams,
and every AV1 SVC stream outside AV1 L2 Medium / AV1 L3 Medium and AV1 Default
`--scalability` modes (which take Default's boost) identical; the 12 that
differ are those, on the still clip (lowlight_city_night) only.

Landing conformance `--codecs av1,vp9` on the fixed build: 414/414 bit-exact.

### 15.9 VP9 SVC takes the key still boost (2026-11-15)

VP9 Default adopted `rate.key_still_boost 6` (`7752ddef`); with the spatial
still-share fix (§15.8) it acts on VP9 SVC too, so VP9 L2 Medium and VP9 L3 Medium
drop their pins (the Fast SVC presets keep them). svc_chart at `1bf6c5f5`,
11 clips [8]:

| | pinned | boost | target |
|---|---|---|---|
| L3T1_KEY 720p view vs single layer | +6.4% [+6.9%] | **+3.3% [+2.9%]** | <= +15% |
| L3T1_KEY 360p view vs 360p alone | +5.0% [+5.0%] | **+2.0% [+1.1%]** | <= +8% |
| L3T1_KEY 180p view vs 180p alone | +4.1% [+1.4%] | **+2.2% [-1.3%]** | <= +5% |
| L3T1_KEY total vs three-way simulcast | -9.0% [-9.3%] | **-11.8% [-12.9%]** | better |
| full SVC L3T1 720p view | +38.8% [+38.6%] | +36.6% [+36.4%] | |
| VP9 medium L2T1 720p view [8] | +26.7% | +24.2% (static_london_bus -12.2%, bodycam_airport -3.6%, others 0.0%) | |

Preset-only change: every other stream is the same binary and preset;
VP9 L2 Medium / VP9 L3 Medium with the boost forced to 0 equal the pinned preset
files byte for byte. VP9 landing conformance: 208/208 bit-exact.


## 16. SVC round 3 (`feature/svc-r3`, 2026-11-15)

Landed on `variance-integration` via `feature/svc-r3-land` (rebased onto
`da4f4046a`). Preset names below are the pre-ladder ones: `<codec>-svc` is now
`presets/<codec>/l2-medium.toml`, `<codec>-svc3` is `l3-medium`, and the
`-fast` variants are `l2-fast` / `l3-fast`; the demo's `svc*` presets are the
`medium` / `fast` rungs at 2 or 3 spatial layers.

Branch `feature/svc-r3` (worktree `~/nanocodec-data/worktrees/svc-r3`,
`CARGO_TARGET_DIR=~/nanocodec-data/targets/svc-r3`, branched from
`variance-integration` at `62469499c`, which includes `d7d6cfd7`'s spatial
still-share wiring and `bf2d351b`'s key still boost on AV1 and VP9 SVC). Every
quality measurement below uses `eval/nceval/svc_chart.py` across all `11`
natural VAL clips (`8` `x264`-overlapping chart clips in brackets `[...]`,
`150` frames, `intra_period = 300`, `1000 ms` CBR buffer, `J_real` = equal
thirds of PSNR-YUV, VMAF v1, MS-SSIM), scoring every spatial view strictly at
the wire bits its receiver downloads (`S0..=S_k` on Full SVC and key TUs; `S_k`
alone on non-key K-SVC TUs).

### 16.1 Task 1 — Full SVC (`L2T1` / `L3T1`, non-KEY) top-view efficiency

#### Evidence & decomposition at `62469499c`

1. **Where the `~32–33 pp` `720p`-view gap between Full SVC (`+41.1%` AV1 / `+36.2%` VP9 on 11 clips) and K-SVC (`+7.7%` AV1 / `+3.8%` VP9) comes from:**
   - **Total stream efficiency is already near-identical:** When `L3T1_KEY` is
     scored against total uplink wire bits (`S0+S1+S2`) instead of the `720p`
     receiver's forwarded bits, 11-clip `[8-clip]` BD-J vs single layer is
     `+40.8% [+39.0%]` on AV1 (vs Full-SVC `L3T1` `+41.1% [+40.5%]`) and
     `+34.0% [+32.8%]` on VP9 (vs Full-SVC `L3T1` `+36.2% [+37.6%]`).
   - **Receiver wire-share arithmetic:** In K-SVC, an SFU forwards only `S2` on
     non-key TUs, so the `720p` receiver downloads `77%` (AV1) / `78%` (VP9) of
     stream bits in `L3T1_KEY` (`83%` / `84%` in `L2T1_KEY`). In Full SVC, a
     `720p` receiver must download `100%` of stream bits (`S0+S1` = `27–28%` of
     every TU in `L3T1`, `21%` in `L2T1`) because any block on `S1`/`S2` may
     predict from the lower layer.
   - **Inter-frame inter-layer selection vs key-TU inter-layer prediction:**
     Across all 11 clips at `600 kbps` (`150 f`), inter frames choose the
     upscaled lower layer on only `3.86%` (`AV1 L2T1`), `4.22%` (`AV1 L3T1`),
     `3.22%` (`VP9 L2T1`), and `3.44%` (`VP9 L3T1`) of block area (same-res
     temporal prediction already carries full high-frequency detail except on
     disocclusions and fast zoom/motion). Offering an exhaustively searched
     second reference (`refs.second_full = 1, refs.second_gate_lambdas = 0`,
     4-clip screen) moves `720p` BD-J by `0.0%` (`+31.1% -> +31.2%` AV1 `L3T1`,
     `+33.3% -> +33.2%` VP9 `L3T1`). Conversely, `spatial.inter_layer = 0`
     regresses `720p` by **`+19.0 pp`** on AV1 `L3T1` and **`+18.4 pp`** on VP9
     `L3T1` because losing key-TU inter-layer prediction forces standalone intra
     keys on `S1` and `S2` (`TU 0` is `9.0–11.3%` of 150-frame bits).
   - **Lower-layer rate-share sweep (4-clip screen, `s0 / s1` caps `0.06 / 0.18`
     and `0.07 / 0.22` vs `0.08 / 0.26`):** AV1 `L3T1` `720p` regresses
     (`+31.1% -> +32.1%` / `+32.5%`) as coarser `S1` degrades key-TU prediction;
     VP9 `L3T1` trades `720p` (`-2.9 pp`) 1-for-1 against `360p` (`+3.0 pp`).
     Retained `0.35` (`vp9-svc`: `0.30`) and `0.08 / 0.26`.
2. **External scalable reference comparison (same 11 `[8]` clips, `svc_chart.py`):**
   - `SVT-AV1`: does not implement multi-layer spatial SVC (`spatial_id > 0`).
   - `libaom` (`svc_encoder_rtc`, CBR, `cpu-used 8 / 10`):
     `L2T1` `+129.1% [+138.2%]` / `+127.9% [+138.3%]` vs single-layer AV1
     Default (`+83.8%` / `+81.8%` higher bitrate than `av1-svc` at equal `J_real`);
     `L3T1` `+136.1% [+143.5%]` / `+134.3% [+140.2%]` vs single layer (`+73.4%` /
     `+69.9%` higher bitrate than `av1-svc3`).
   - `libvpx` (`vp9_spatial_svc_encoder`, BSD, CBR, `-aq 3`, `cpu-used 7 / 9`):
     `L2T1` `+178.4% [+182.0%]` / `+163.7% [+177.3%]` vs single-layer VP9
     Default (`+124.7%` / `+110.6%` higher bitrate than `vp9-svc`);
     `L3T1` `+166.9% [+181.0%]` / `+166.7% [+180.8%]` vs single layer (`+97.1%` /
     `+94.5%` higher bitrate than `vp9-svc3`; `L3T1_KEY` `rt 7 / 9`: `+107.7%` /
     `+103.7%` higher bitrate than `vp9-svc3` `L3T1_KEY`).

#### Contained fix landed (`nc-vp9` scaled-reference MV phase alignment)

In [backend.rs](../../crates/nc-vp9/src/backend.rs), the shared engine's
upscaled proxy (`PlaneResampler`) is pixel-centre aligned
(`in = (out + 0.5) * r - 0.5`), which matches `AV1 §7.11.3.3` (`(-1 << 13)` initial
subpel phase at `2:1`) so `nc-av1` needs zero MV offset. `VP9 §8.5.2.3`, by
contrast, maps scaled references from top-left sample coordinates
(`in = (out + mv / 8) * r`), leaving a `(-0.25, -0.25)` source-luma (`-2`
quarter-pel `EngineMv` / `-4` eighth-pel VP9 `Mv`, matching `libvpx`
`vp9_pickmode.c`) phase mismatch whenever an upper VP9 spatial layer predicted
from a scaled lower-layer slot. Precomputing `BackendSpatial::scaled_mv_offsets`
once per spatial frame (`0` on single-layer and unscaled slots) aligns candidate
import, `mode_bits`, and `predict_inter_block`:
- **11-clip `[8-clip]` BD-J vs `62469499c`:** VP9 `L2T1` `720p` `+24.2% -> +23.0%`
  `[+25.3% -> +23.8%]` (`-0.91%` direct A/B), VP9 `L3T1` `720p` `+36.2% -> +34.7%`
  `[+37.6% -> +35.3%]` (`-1.01%` direct A/B), `360p` `+25.2% -> +24.2%`,
  `L3T1_KEY` `360p` `+3.1% -> +2.3%` (from `TU 0`'s `S0 -> S1` prediction).

### 16.2 Task 2 — SVC presets and today's Default levers

Audited `rate.period_ceiling`, `structure.unified` (same-layer HQ-tier second
reference), `structure.inherited_depth` (cadence depth from measured
inheritance), and `persist.reuse_level_price` across spatial SVC:

1. **Shared-engine plumbing fixed without per-codec logic in `nc-encoder`
   ([rate_control.rs](../../crates/nc-encoder/src/rate_control.rs),
   [second_reference.rs](../../crates/nc-encoder/src/second_reference.rs),
   [spatial.rs](../../crates/nc-encoder/src/spatial.rs),
   [spatial_encode.rs](../../crates/nc-encoder/src/spatial_encode.rs),
   [encoder.rs](../../crates/nc-encoder/src/encoder.rs)):**
   - **Cross-layer `rate.period_ceiling` ledger room:** When `S0` or `S1`
     forfeits unspent inter bits upward (`forfeit_unspent_inter_bits` ->
     `LayerShare::reallocated_bits`), `RateController::ledger_room` previously
     debited `S2`'s `period_bits` without crediting the transferred lower-layer
     budget, prematurely clamping `S2` near the end of multi-second key periods.
     Tracking `ledger_transferred_bits` preserves period-ceiling enforcement per
     stream (`300 f, intra_period = 60` multi-key check: AV1 `L3T1_KEY` `-3.6%` to
     `-14.0%` BD-J, max achieved/target ratio `1.032 -> 0.996`; VP9 `-0.9%` to
     `-8.5%`, max achieved/target `1.011 -> 1.005`; `900 f` single-key
     `long_static_chirla_s024c2` @ `400 kbps`: `372.7 -> 371.2 kbps`, zero drift).
   - **Disjoint same-layer HQ second-reference slots (`spatial_hq_slot`):**
     `TierPlan::new_for_spatial` and `SecondReference` give spatial layers whose
     secondary reference is not already occupied by inter-layer prediction (`S0`
     in Full SVC; every layer in K-SVC) a dedicated DPB slot disjoint from all
     temporal pairs and `T2` scratch slots, gated on
     `temporal_layers == 1 || B::SECOND_REFERENCE_WITH_LAYERS` so VP9 `L3T3` /
     `L3T3_KEY` automatically respects its 8-slot DPB limit (§14.6 item 2) with
     zero codec branches in `nc-encoder`. `SpatialStructure::update_layer_references`
     preserves each frame's pre-refresh primary `picture_index` alongside the HQ
     slot's `picture_index` for `LayerFrameMetadata::references` (`losssim` /
     RTP dependency tracking).
   - **Per-layer `Inheritance` and `ReuseTerm::level_priced`:** Wired per
     `LayerState` in `spatial_layer_state` and fed into `SpatialStructure` via
     `observe_layer_inheritance`.
2. **Preset updates (`presets/{av1-svc,av1-svc3,vp9-svc,vp9-svc3}.toml`):**
   Unpinned `rate.period_ceiling`, `structure.unified`, and
   `structure.inherited_depth` across all four quality SVC presets, and enabled
   `structure.inherited_depth = 1` and `persist.reuse_level_price = 1` on
   `vp9-svc` and `vp9-svc3` (`av1-svc-fast`, `av1-svc3-fast`, `vp9-svc-fast`,
   `vp9-svc3-fast` keep their explicit speed pins).

### 16.3 Task 3 — VP9 `inter_intra_dc_only = 2`

- **Why `vp9.inter_intra_dc_only = 1` lost pan quality on VP9 SVC (§15.6 item 1):**
  Mode `1` skips the 10-mode directional intra search whenever `!header.key`. On
  VP9 spatial SVC, key-TU and loss-repair enhancement pictures (`S1`, `S2`) use
  `INTER_FRAME` syntax (`coding_from_base_only` / `intra_only`) so they do not
  clobber lower-layer DPB slots (`0xFF`), and `320×180` `S0` (`< 0.15%` of
  3-layer instructions) plus outer-ring border blocks disoccluded during camera
  pans rely on directional intra (`mode 1` regressed 5-clip `L3T1` by `+3.1%`
  `720p`, `+9.2%` `360p`, `+8.7%` `180p`, and `L3T1_KEY` by `+1.8%` / `+8.5%` /
  `+10.0%`).
- **Mode `2` ([backend.rs](../../crates/nc-vp9/src/backend.rs),
  `MIN_INTER_INTRA_DC_AREA = 640 * 360`):**
  Restricts the DC-only shortcut to interior blocks (`block.x > 0 && block.y > 0
  && block.x + size < width && block.y + size < height`) of `>= 360p` non-reset,
  unrefined inter frames, leaving modes `0` and `1` byte-identical and
  untouched on single-layer VP9 Default.
  - **x86 Callgrind (`31 f @ 600 kbps`, mode `2` vs mode `0`):**
    `L3T1_KEY` **`-3.61%`** `crowd_mot17_09`, **`-2.11%`** `bodycam_bc1`,
    `-0.06%` `lowlight_city_night` (**`-1.92%` 3-clip mean**); `L3T1` `-0.82%`
    `crowd_mot17_09` (`-0.30%` mean). (A wider `1/16` border strip excluded two
    `64×64` superblock rings per edge and halved the `bodycam` saving to `-0.86%`;
    the outermost block ring keeps full edge protection and the CPU win.)
  - **5-clip pan/static/crowd screen (mode `2` vs mode `0`):**
    `L3T1` `-0.23%` `720p`, `+0.14%` `360p`, `+0.04%` `180p`;
    `L3T1_KEY` `+0.16%` `720p`, `+0.39%` `360p`, `+0.14%` `180p`.

#### Combined 11-clip `[8-clip]` `svc_chart.py` summary (`62469499c` base -> `feature/svc-r3`)

| Mode | View / Comparison | `62469499c` base (`11 [8]`) | After Tasks 1+2 (`11 [8]`) | Final `feature/svc-r3` (`11 [8]`) | Direct A/B `Δ` (`11`) |
|---|---|---:|---:|---:|---:|
| **AV1 `L2T1`** (`av1-svc`) | `720p` vs SL / `360p` vs `360p` / vs 2-way sim | `+27.6% [+25.4%]` / `+1.1% [-2.5%]` / `-16.6% [-18.1%]` | `+26.0% [+23.4%]` / `+0.4% [-4.3%]` / `-17.7% [-19.4%]` | **`+26.0% [+23.4%]`** / **`+0.4% [-4.3%]`** / **`-17.7% [-19.4%]`** | **`-1.21%`** (`720p`) |
| **AV1 `L2T1_KEY`** (`av1-svc`) | `720p` vs SL / `360p` vs `360p` / vs 2-way sim | `+7.2% [+6.7%]` / `+0.8% [-2.9%]` / `-15.6% [-17.4%]` | `+6.1% [+5.3%]` / `-0.1% [-4.1%]` / `-16.5% [-18.4%]` | **`+6.1% [+5.3%]`** / **`-0.1% [-4.1%]`** / **`-16.5% [-18.4%]`** | **`-0.87%`** (`720p`) |
| **AV1 `L3T1`** (`av1-svc3`) | `720p` / `360p` / `180p` / vs 3-way sim | `+41.1% [+40.5%]` / `+26.1% [+22.2%]` / `+6.2% [+2.4%]` / `-6.4% [-6.7%]` | `+39.2% [+38.0%]` / `+26.9% [+22.6%]` / `+5.5% [+1.2%]` / `-7.6% [-8.3%]` | **`+39.2% [+38.0%]`** / **`+26.9% [+22.6%]`** / **`+5.5% [+1.2%]`** / **`-7.6% [-8.3%]`** | **`-1.29%`** (`720p`) |
| **AV1 `L3T1_KEY`** (`av1-svc3`) | `720p` / `360p` / `180p` / vs 3-way sim | `+7.7% [+7.9%]` / `+3.5% [+0.6%]` / `+6.2% [+2.4%]` / `-6.9% [-8.1%]` | `+6.3% [+5.7%]` / `+2.5% [-1.0%]` / `+5.7% [+1.6%]` / `-8.2% [-9.9%]` | **`+6.3% [+5.7%]`** / **`+2.5% [-1.0%]`** / **`+5.7% [+1.6%]`** / **`-8.2% [-9.9%]`** | **`-1.17%`** (`720p`, `-1.44%` tot) |
| **VP9 `L2T1`** (`vp9-svc`) | `720p` vs SL / `360p` vs `360p` / vs 2-way sim | `+24.2% [+25.3%]` / `+0.9% [-0.8%]` / `-19.4% [-18.8%]` | `+21.7% [+21.6%]` / `-0.2% [-2.2%]` / `-21.0% [-21.2%]` | **`+21.8% [+21.8%]`** / **`+0.4% [-1.7%]`** / **`-21.0% [-21.1%]`** | **`-1.87%`** (`720p`) |
| **VP9 `L2T1_KEY`** (`vp9-svc`) | `720p` vs SL / `360p` vs `360p` / vs 2-way sim | `+4.1% [+4.7%]` / `+1.2% [-0.3%]` / `-18.3% [-18.7%]` | `+2.5% [+2.4%]` / `+0.2% [-1.6%]` / `-19.5% [-20.4%]` | **`+3.3% [+2.2%]`** / **`-0.2% [-2.8%]`** / **`-18.8% [-20.7%]`** | **`-0.53%`** (`720p`, `-1.19%` `360p`) |
| **VP9 `L3T1`** (`vp9-svc3`) | `720p` / `360p` / `180p` / vs 3-way sim | `+36.2% [+37.6%]` / `+25.2% [+23.3%]` / `+3.0% [-0.6%]` / `-10.3% [-9.7%]` | `+33.0% [+32.9%]` / `+23.5% [+21.1%]` / `+2.3% [-1.3%]` / `-12.1% [-12.5%]` | **`+32.8% [+32.8%]`** / **`+23.7% [+21.3%]`** / **`+2.3% [-1.2%]`** / **`-12.3% [-12.5%]`** | **`-2.26%`** (`720p`, `-1.00%` `360p`) |
| **VP9 `L3T1_KEY`** (`vp9-svc3`) | `720p` / `360p` / `180p` / vs 3-way sim | `+3.8% [+3.8%]` / `+3.1% [+1.6%]` / `+2.8% [-0.9%]` / `-11.4% [-12.6%]` | `+2.0% [+1.5%]` / `+1.6% [-0.4%]` / `+2.4% [-1.2%]` / `-12.9% [-14.4%]` | **`+2.9% [+1.6%]`** / **`+2.3% [+0.0%]`** / **`+2.5% [-1.1%]`** / **`-12.0% [-14.2%]`** | **`-0.57%`** (`720p`, `-0.17%` `180p`) |

(Note on baseline anchor vs §15.8–15.9: between `1bf6c5f5` and `62469499c`,
single-layer AV1 Default gained `structure.inherited_depth` (`512d787b`), moving
`62469499c`'s AV1 `L3T1` / `L3T1_KEY` baseline to `+41.1%` / `+7.7%`; unpinning
the Default levers in Task 2 recovers `-1.29%` / `-1.17%` directly against that
stronger anchor.)

### 16.4 Task 4 — WASM SVC decode path

Audited `nc-web` ([lib.rs](../../crates/nc-web/src/lib.rs)), `nc-vp9`
([extract.rs](../../crates/nc-vp9/src/extract.rs),
[decoder/mod.rs](../../crates/nc-vp9/src/decoder/mod.rs)), `web/*`, and
[bench-runner.mjs](../../tools/web/bench-runner.mjs), closing three small gaps:
1. **Stateful VP9 mid-stream operating-point switching (`Vp9StreamExtractor::set_target`, `seed_decoder_state`):**
   `Vp9Decoder::set_operating_point` previously recreated a fresh
   `Vp9StreamExtractor::new(view, None)` on every change, losing `layer_sizes`
   and 8-slot `slot_layer` tracking until the next keyframe (so switching
   `0 -> 1` or `1 -> 2` mid-GOP could not classify superframe layers), and
   `web/pipeline.js` / `web/codecs.js` only offered `svc` (`0`/`1`) on VP9.
   `Vp9Decoder` now seeds `Vp9StreamExtractor` from its live `(layer_sizes,
   slot_sizes)` when transitioning `None -> Some`, updates `target_spatial_id`
   in place across `1 <-> 2` switches, and exposes `svc3` / `svc3-fast` on VP9
   in `web/codecs.js` and `web/panel.js` with generalized `0 <-> 1 <-> 2`
   down-switch (immediate) and up-switch (on key TU) handling in `web/pipeline.js`.
2. **Non-displayed TU filtering (`BrowserDecoder::frame_shown`):**
   Added `Vp9Decoder::decode_and_show(&mut self, packet) -> Result<bool>` and
   `BrowserDecoder::frame_shown` so `web/decode-worker.js` and
   `tools/web/bench-runner.mjs` (`--operating-point N`) skip output/PSNR/RGBA
   conversion on temporal units filtered out by a lower temporal operating point.
3. **Verification:**
   - `24 / 24` AV1 & VP9 SVC/K-SVC modes (`L2T1..L3T3`, `L2T1_KEY..L3T3_KEY`)
     verified SHA-256 bit-exact in Node WASM against native `nanocodec decode`
     across every `(spatial, temporal)` operating point plus SFU-extracted K-SVC
     streams (`165` distinct operating-point views) and `8 / 8` mid-stream
     `0 -> 1 -> 2 -> 0` switch sequences.
   - `web/tests/svc-operating-points.py` (headless Chromium E2E, extended with
     VP9 `svc3` and `0 -> 1 -> 2 -> 1` step switching): **`4 / 4` passed**.

#### WASM decode speed (`ms/frame`, pinned core 14 under `host-timed.sh`, `150 f` @ `600 kbps`, `repeat = 5`, 3-clip mean: `crowd_mot17_09`, `bodycam_bc1`, `lowlight_city_night`)

| View / Stream | AV1 WASM decode (`ms/f`) | vs AV1 SL at view res | AV1 total + RGBA (`ms/f`) | VP9 WASM decode (`ms/f`) | vs VP9 SL at view res | VP9 total + RGBA (`ms/f`) |
|---|---:|---:|---:|---:|---:|---:|
| Single-layer `720p` (`600 kbps`) | `3.22` `[3.23, 3.67, 2.75]` | `1.00×` | `4.01` | `2.03` `[1.94, 2.32, 1.83]` | `1.00×` | `2.62` |
| Single-layer `360p` (`160 kbps`) | `0.70` `[0.71, 0.88, 0.53]` | `1.00×` | `0.81` | `0.48` `[0.48, 0.57, 0.38]` | `1.00×` | `0.59` |
| Single-layer `180p` (`48 kbps`) | `0.24` `[0.28, 0.27, 0.18]` | `1.00×` | `0.27` | `0.20` `[0.19, 0.23, 0.17]` | `1.00×` | `0.22` |
| `L2T1` `op 0` (`720p`) / `op 1` (`360p`) | `4.08` / `0.64` | `1.27×` / `0.91×` | `5.02` / `0.75` | `2.24` / `0.42` | `1.11×` / `0.89×` | `2.79` / `0.53` |
| `L2T1_KEY` unextracted `op 0` (`720p`) / `op 1` (`360p`) | `3.99` / `0.63` | `1.24×` / `0.90×` | `4.92` / `0.75` | `1.94` / `0.43` | `0.96×` / `0.89×` | `2.52` / `0.53` |
| **`L2T1_KEY` SFU-forwarded `720p` / `360p`** | **`3.08` / `0.64`** | **`0.96×` / `0.91×`** | **`3.85` / `0.75`** | **`1.92` / `0.43`** | **`0.95×` / `0.90×`** | **`2.50` / `0.53`** |
| `L3T1` `op 0` (`720p`) / `op 1` (`360p`) / `op 2` (`180p`) | `4.14` / `0.89` / `0.20` | `1.29×` / `1.26×` / `0.83×` | `4.99` / `0.99` / `0.23` | `2.53` / `0.57` / `0.17` | `1.25×` / `1.19×` / `0.89×` | `3.15` / `0.67` / `0.20` |
| `L3T1_KEY` unextracted `op 0` / `op 1` / `op 2` | `4.13` / `0.83` / `0.19` | `1.28×` / `1.17×` / `0.80×` | `4.99` / `0.93` / `0.22` | `1.88` / `0.44` / `0.18` | `0.93×` / `0.92×` / `0.89×` | `2.47` / `0.54` / `0.20` |
| **`L3T1_KEY` SFU-forwarded `720p` / `360p` / `180p`** | **`3.00` / `0.66` / `0.21`** | **`0.93×` / `0.94×` / `0.88×`** | **`3.72` / `0.76` / `0.24`** | **`1.82` / `0.42` / `0.17`** | **`0.90×` / `0.89×` / `0.87×`** | **`2.37` / `0.53` / `0.20`** |

(In AV1, `operating_point_idc[0]` includes lower spatial bits for key TUs per
`AV1 §6.4.1`, so an unextracted IVF at `op 0` decodes all layers (`1.28×`),
whereas SFU-forwarded K-SVC (`Av1StreamExtractor`) decodes only `S2` on non-key
TUs at `0.93×` single-layer `720p`; VP9's built-in `Vp9StreamExtractor` strips
non-key lower layers inside `Vp9Decoder` at `op >= 1`, reaching `0.92×` even on
unextracted IVFs.)


### 16.5 Encode CPU (x86 Callgrind & Jetson Orin Nano ARM64 NEON)

Measured across 3 clips (`31 f @ 600 kbps`; x86 Callgrind: `crowd_mot17_09`,
`bodycam_bc1`, `lowlight_city_night`; Jetson Orin Nano core 3 under
`jetson-timed.sh`, min of 3 interleaved rounds: `crowd_mot17_09`,
`bodycam_bc1`, `lowlight_pp22_004`):

- **Single-layer off-path instruction count (`62469499c` vs `feature/svc-r3`, gate `<= 0.1%`):**
  - **x86 Callgrind:** AV1 Default `-0.0000% / +0.0002% / -0.0000%`, AV1 Fast
    `-0.0025%`, VP9 Default `+0.0506% / +0.0275% / +0.0425%`, H.264 Default
    `+0.0001%`.
  - **Jetson Orin Nano instructions:** AV1 Default `+0.000% / -0.001% / -0.000%`,
    VP9 Default `+0.012% / +0.009% / +0.013%`, H.264 Default `+0.000%`.

| Mode | x86 Callgrind Ir vs SL (`62469499c` -> `svc-r3`) | x86 per-clip (`svc-r3`) | Jetson cycles vs SL (`62469499c` -> `svc-r3`) | Jetson per-clip (`svc-r3`) | Jetson instr vs SL (`62469499c` -> `svc-r3`) |
|---|---:|---:|---:|---:|---:|
| **AV1 `L2T1`** (`av1-svc`) | `1.327× -> 1.355×` | `[1.326×, 1.306×, 1.434×]` | `1.390× -> 1.410×` | `[1.418×, 1.391×, 1.422×]` | `1.416× -> 1.442×` |
| **AV1 `L2T1_KEY`** (`av1-svc`) | `1.125× -> 1.163×` | `[1.110×, 1.094×, 1.286×]` | `1.146× -> 1.174×` | `[1.186×, 1.170×, 1.165×]` | `1.148× -> 1.178×` |
| **AV1 `L3T1`** (`av1-svc3`) | `1.421× -> 1.446×` | `[1.431×, 1.426×, 1.482×]` | `1.526× -> 1.542×` | `[1.550×, 1.532×, 1.544×]` | `1.564× -> 1.588×` |
| **AV1 `L3T1_KEY`** (`av1-svc3`) | `1.117× -> 1.152×` | `[1.153×, 1.159×, 1.144×]` | `1.218× -> 1.245×` | `[1.256×, 1.250×, 1.228×]` | `1.219× -> 1.250×` |
| **VP9 `L2T1`** (`vp9-svc`) | `1.484× -> 1.491×` | `[1.533×, 1.457×, 1.483×]` | `1.448× -> 1.457×` | `[1.485×, 1.448×, 1.437×]` | `1.536× -> 1.546×` |
| **VP9 `L2T1_KEY`** (`vp9-svc`) | **`1.348× -> 1.305×`** | `[1.293×, 1.301×, 1.321×]` | `1.304× -> 1.302×` | `[1.311×, 1.315×, 1.279×]` | `1.340× -> 1.341×` |
| **VP9 `L3T1`** (`vp9-svc3`) | **`1.753× -> 1.689×`** | `[1.680×, 1.630×, 1.758×]` | `1.568× -> 1.581×` | `[1.611×, 1.606×, 1.526×]` | `1.676× -> 1.698×` |
| **VP9 `L3T1_KEY`** (`vp9-svc3`) | **`1.429× -> 1.397×`** | `[1.361×, 1.390×, 1.441×]` | `1.375× -> 1.376×` | `[1.381×, 1.411×, 1.337×]` | `1.422× -> 1.425×` |

(On x86 Callgrind, `vp9.inter_intra_dc_only = 2` more than pays for enabling
`structure.unified` HQ second references, `structure.inherited_depth`, and
`persist.reuse_level_price`, reducing `VP9 L3T1_KEY` from `1.429× -> 1.397×` and
`VP9 L3T1` from `1.753× -> 1.689×`; on Jetson NEON, `VP9 L3T1_KEY` holds steady
at `1.375× -> 1.376×` cycles.)

### 16.6 Verification gates (`feature/svc-r3`)

| Gate | Scope | Result |
|---|---|---|
| Non-SVC SHA-256 byte-identity vs `62469499c` | `86` streams across all 6 codecs (`default` + all shipped non-SVC presets, `--temporal-layers 3`, `L1T2` / `L1T3` adaptive & fixed, LTR, intra refresh, `--frame-drop`, `resolution.adaptive`) | **86 / 86 SHA-256 byte-identical** |
| Single-layer off-path instruction count (`<= 0.1%`) | x86 Callgrind (`crowd`, `bodycam`, `lowlight`) + Jetson Orin Nano NEON (`jperf.py`, 3 interleaved rounds) | **x86 `<= +0.051%`; Jetson `<= +0.013%`** |
| `landing_conformance.py --codecs av1,vp9 --workers 4` | `209` AV1 + `208` VP9 streams (`default`, `fast*`, `svc*`, `svc3*`, `L1T2..L3T3`, `L2T1_KEY..L3T3_KEY`, `--frame-drop`, `S1`/`S2` loss) across `dav1d`, `aomdec`, `vpxdec`, `ffmpeg`, `nanocodec` | **417 / 417 streams bit-exact** |
| `syntax_stress.py --codecs av1,vp9 --spatial --seeds 1-48 --workers 4` | `384` spatial streams (`48` random-decision seeds × `4` geometries × `2` codecs across modes, scales, and key intervals) | **384 / 384 streams match every decoder** |
| Closed-loop KEY & Full-SVC `losssim` (`88` real-clip runs + `pytest`) | AV1 & VP9 `L2T1_KEY`, `L2T3_KEY`, `L3T1_KEY`, `L3T3_KEY` + Full-SVC `L2T1`/`L3T1` (`burst5`, isolated `S1` & `S2` loss across subscriber OPs) + `12` `test_losssim.py` cases | **88 / 88 runs: `0` corrupt, `0` errors, `0` mismatches, `0` response keys on `S1`/`S2` loss** |
| WASM SVC bit-exactness & Chromium E2E | `24 / 24` AV1 & VP9 SVC/K-SVC modes (`165` operating-point views incl. SFU-extracted K-SVC) + `8 / 8` `0 -> 1 -> 2 -> 0` mid-stream switches in Node WASM; `web/tests/svc-operating-points.py` (`4 / 4` Chromium E2E) | **All bit-exact / 4 / 4 pass** |
| `fmt`, cross-target `clippy`, crate & `static_recovery` tests, layering | `x86_64`, `aarch64-unknown-linux-gnu`, `wasm32-wasip1`, `wasm32-unknown-unknown` (`-D warnings`); `nc-encoder`, `nc-vp9`, `nc-av1`, `nc-web`, `nc-capi`, `nc-cli --test integration -- static_recovery`; `check_layering.py`; `check_test_modules.py`; `check_docs.py` | **All pass** |

### 16.7 Remaining limitations

1. **Full-SVC (`L2T1` / `L3T1`) `720p`-view wire-share floor (`+39.2%` AV1, `+32.8%` VP9 on 11 clips):**
   Total stream efficiency already matches K-SVC (`+40.8%` / `+34.0%`), and both
   beat `libaom` (`+134–136%`) and `libvpx` (`+167%`) by `70–97%` BD-J, but a
   Full-SVC `720p` receiver must download `S0+S1` (`27–28%` of stream bits) on
   every TU even though inter frames select the lower layer on `< 4.3%` of block
   area. Whenever the SFU supports K-SVC (`L2T1_KEY` / `L3T1_KEY`), forwarding
   only `S_k` on non-key TUs remains strictly superior (`+6.3%` AV1 / `+2.9%` VP9
   `720p` view, `0.90–0.96×` WASM decode time).
2. **VP9 `L3T3` / `L3T3_KEY` 8-slot DPB ceiling:** Unchanged from §14.6 item 2;
   `TierPlan::new_for_spatial` automatically withholds HQ second-reference slots
   on VP9 when `temporal_layers > 1` so all 8 DPB slots remain reserved for
   `3 × (T0 + T1)` + `2` `T2` scratch slots.

## 17. VP9 SVC in libvpx's layout: every layer shown, carried over RTP (2026-11-27)

Why: our VP9 spatial SVC hid the lower layers (`show_frame = 0`) and showed them with
`show_existing_frame` (§7.1, §11, §14.2). RFC 9628 carries a picture as one RTP frame per
spatial layer and has no place for a `show_existing_frame` that only some receivers need,
so `nanocodec-rtp` refused VP9 spatial SVC, and WebRTC is the main use of VP9 SVC.

**libvpx's layout (checked 2026-11-27 on the pinned v1.16.0, `vp9_spatial_svc_encoder`
L2T1, L3T1, L2T1 with `--inter-layer-pred=2`, headers dumped frame by frame):** every
spatial layer frame has `show_frame = 1` and `error_resilient_mode = 1`
(`examples/svc_encodeframe.c` forces `g_error_resilient = 1` unless multiple frame
contexts are asked for; WebRTC sets it for VP9 SVC too), `frame_context_idx = 0`; the key
picture is `[S0 KEY_FRAME (refresh 0xff), S1 inter from S0's slot, S2 ...]`; each layer
then refreshes its own slot (`S0` slot 0, `S1` slot 1, `S2` slot 2) and predicts from it
(`LAST`) and, with inter-layer prediction, from the layer below in the same picture
(`GOLDEN`); K-SVC upper layers use their own slot only. Decoders: vpxdec (and Chrome's
libvpx) outputs one picture per superframe, its last frame; ffmpeg outputs every shown
frame, so each layer's picture at its own size (`-fps_mode passthrough -noautoscale`).
libvpx encoder and decoder both derive `use_prev_frame_mvs` from the previous decoded
frame being shown, of the same size and not error resilient
(`vp9_encodeframe.c`, `vp9_decodeframe.c`): with every layer shown, a base-only receiver
(previous frame: its own `S0`) and a receiver of two layers (previous frame: `S1`)
differ, which is why every frame is error resilient.

**Ours now (one structure, `nc-vp9` `backend.rs` `begin_frame`, `superframe.rs`):**
- every spatial layer frame is shown and error resilient (`frame_context_idx = 0`, no
  backward adaptation, forward updates of coefficients and the 211 mode slots as before);
  key pictures too;
- no `show_existing_frame`, no hidden scratch slots (`hidden_scratch_slot` is gone; a
  disposable `T2` picture refreshes nothing); a unit is `[S0, S1(, S2)]`, a unit without
  its upper layers is the lower frames alone;
- the per-layer contexts (`BackendSpatial::context_use`, `context_diverged`,
  `base_since_key`, `LayerGrids::context`) are gone: error resilience makes them moot;
- `Vp9StreamExtractor` strips lower layers whenever the selected frame is error
  resilient (or hidden, for older streams), so a K-SVC receiver gets `[Sk]` alone on
  non-key units; `strip_superframe_to_base` / `pack_coded_layers` still add a
  `show_existing_frame` for a hidden frame (other encoders' and our older streams).
- Checks: `gate_vp9_operating_points` expects vpxdec (and ours) to show each unit's last
  frame and ffmpeg every layer frame; landing conformance checks a VP9 spatial stream's
  full-stream picture sequence with ours only (`run_point`), the standard decoders at
  every operating point there. `landing_conformance.py --codecs vp9`: 242/242 streams
  bit-exact (vpxdec, ffmpeg, ours), `static_recovery` 13/13.

**RTP (`nanocodec-rtp`, docs/handoff/rtp.md):** the refusal is gone; `SID`, `D`
(inter-layer), `Z` (the layer above does not predict from it), the SS on key pictures; the
VP9 layer filter (`LayerFilter::vp9`, `depacketize --layers S:T [--inter-layer key]
[--forward OUT]`) forwards by the payload descriptor alone.

Results (`tools/rtp/interop.py --codecs vp9`, `tools/rtp/webrtc_check.py`, 352x288
synthetic pan, Chrome 154 headless): see the status table in rtp.md.

**Coding cost (measured 2026-11-27):** `nceval.screen --codec vp9 --preset l2-medium` /
`l3-medium` (operating point 0 at the total stream rate, real-use CBR ladder, L1 draw of the
day, n = 24 clips, 150 frames, on a c6i.12xlarge spot box via `tools/dev/aws_measure.py`,
about $0.03), this layout against the hidden one (main `1be2a18b5`):

| mode | J_real BD (90 % CI) |
|---|---:|
| L2T1 (`l2-medium`) | +10.0 % [+9.1, +10.8] |
| L3T1 (`l3-medium`) | +9.5 % [+8.6, +10.5] (PSNR-YUV +9.9 %, VMAF v1 +9.1 %, MS-SSIM +9.6 %) |

(Positive is worse: more rate at equal quality.) Every class loses (videocall least, +6.5 %).
The cost is the lost per-layer backward adaptation (§11: error resilience alone cost 2.6-18 %
bytes on single-layer 360p); libvpx's SVC pays the same. The SVC page's VP9 numbers change
with it. Not tried yet, both encoder-side only (no syntax change): pricing RD decisions with a
per-layer adapted estimate of the probabilities instead of the defaults (the coded
probabilities are the defaults plus forward updates either way), and more aggressive forward
updates (a frame starts from the defaults every time).

Both tried 2026-11-27 (`nceval.screen` L1, n = 24, cloud), neither landed: RD pricing with a
per-layer backward-adapted estimate J -0.45 % [-1.05, +0.18] L2T1, +0.11 % [-0.58, +0.81]
L3T1; exhaustive forward-update search (libvpx walks every value, ours 8 steps) J -0.06 %
[-0.14, -0.00] L2T1, +0.16 % [-0.13, +0.47] single-layer medium (branch
`feature/vp9-svc-pricing`). The loss is in what is coded, not in the decisions.

**Pivot updates (landed 2026-11-27, owner-approved):** error-resilient VP9 frames (every
spatial layer frame, and temporal layers above the base) also send forward updates of each
coefficient model's pivot (node 2), priced with the Pareto tail it selects (libvpx
`vp9_prob_diff_update_savings_search_model`). The recorder now records the pivot and tail
bits by model and writes them with the final pivot's tail (`recorder.rs`). Other frames keep
their pivots: plain VP9 presets are byte-identical (`preset_identity.py --codecs vp9`: 54/90
streams identical, every difference in `l2-*`/`l3-*`); landing conformance VP9 242/242.
Screen (L1, n = 24, vs 3e951f329): L2T1 -1.14 % [-1.76, -0.60], L3T1 -1.33 % [-1.97, -0.75],
no guard. Ungated on plain VP9 (all frames, measured, not landed): Medium -0.25 %
[-0.43, -0.07], Fast -0.27 % [-0.52, +0.01].

**SVC page (docs/results/svc-site.json) re-measured 2026-11-27** for the six VP9 rows only
(the other rows keep their ce89975 measurements): encodes of an x86 build of 3e951f329's
encoder on a c6i.12xlarge spot box (`tools/dev/aws_svc_encodes.py`, 372 encodes, $0.02),
scoring on this PC's GPU (`svc_chart site --prebuilt`); same 8 of 11 clips. BD-J vs x264
medium (720p output at the total rate), before -> after:

| row | 720p output | 360p view | 720p receiver | base share |
|---|---:|---:|---:|---:|
| VP9 L2T1 | -34.97 -> -28.74 | +3.18 -> +17.69 | +26.85 -> +41.48 | 0.211 -> 0.224 |
| VP9 L2T3 | -31.84 -> -27.73 | +6.10 -> +13.32 | +34.36 -> +45.43 | 0.216 -> 0.224 |
| VP9 L2T1_KEY | -33.96 -> -28.08 | +2.57 -> +14.26 | +6.29 -> +16.41 | 0.208 -> 0.216 |
| VP9 L2T1 Fast | -26.72 -> -20.62 | +14.33 -> +32.25 | +48.19 -> +64.27 | 0.231 -> 0.241 |
| VP9 L3T1 | -29.95 -> -23.44 | +30.16 -> +55.82 | +38.64 -> +54.32 | 0.269 -> 0.287 |
| VP9 L3T1_KEY | -30.73 -> -24.00 | +5.56 -> +22.55 | +7.07 -> +16.65 | 0.197 -> 0.200 |

(The 360p view is BD-J against VP9 Medium coded at 360p alone; the 720p receiver view, at
the rate that receiver downloads, against single-layer VP9 Medium at 720p.) The base layer loses
most: it used to keep its own adapted context. libvpx's SVC rows are +29 to +34 (720p
output). The speed columns keep the ce89975 timings (not re-timed).

Re-measured again on b1cea6354 (pivot updates; same method, $0.02), 720p output / 360p view /
720p receiver: L2T1 -29.06 / +18.18 / +40.58, L2T3 -28.22 / +12.99 / +43.93, L2T1_KEY -28.83 /
+13.54 / +14.71, L2T1 Fast -21.23 / +30.14 / +62.37, L3T1 -23.65 / +54.96 / +53.32, L3T1_KEY
-24.89 / +21.76 / +15.06 (0.2-0.9 points better on the 720p output than the row above).
