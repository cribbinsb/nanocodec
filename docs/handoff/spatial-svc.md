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

## 7. SVC chart, `av1-svc` preset and demo (svc-chart, 2026-11-12)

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
- **Preset:** `presets/av1-svc.toml`; in the CLI's preset list, the demo (`svc`),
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

## 8. `av1-svc-fast` and SVC speed levers (svc-fast, 2026-11-12)

- **Preset** `presets/av1-svc-fast.toml`: AV1 Fast's levers + the spatial
  defaults + `spatial.proxy_bilinear = 1` + `spatial.base_box_downscale = 1`.
  Screen (5 chart clips, one per class): av1-svc -38.5%, Fast levers -31.6%,
  + bilinear proxy -31.5%, + box downscale -31.4%; AV1 Faster's levers -22.0%
  (they cost SVC far more than single-layer; not used). Full chart: -34.6%
  at 1.15x x264 medium on x86 (77.5 fps) and 42.4 fps on the Jetson, against
  libaom SVC L2T1 rt 10's -0.8% at 1.01x / 30.6 fps.
- **Levers (registered params, default off):**
  - `spatial.base_box_downscale`: the base source by the 2x2 mean
    (`Dsp::downscale_2x`) instead of SIMD Lanczos-3; the downscale was ~14% of
    an av1-svc-fast encode (16.6 M instructions per 720p frame). Quality-free
    at Fast on the screen (+0.1 pt); the early +11.7% box penalty (section 4)
    no longer shows. Not screened on av1-svc Default yet: a candidate for it.
  - `spatial.proxy_bilinear`: the S1 search proxy of the upscaled base by a
    [1 3]/4 bilinear 2:1 upscale (`source_scale.rs`, safe Rust, unit-tested
    against the direct filter) instead of Lanczos-3: -3.5% instructions,
    quality-free on the screen. Prediction itself is unchanged (AV1 §7.11.3.3).
  - Instructions per frame (crowd_mot17_09, 60 frames, 600 kbps): av1-svc 174 M,
    Fast levers 126 M, + proxy 122 M, + box 106 M.
- **Not done (next levers, from the profile):** S1 analysis reuse from S0
  (pyramid and pre-analysis at 360p; the S1 analyzer is ~7% of av1-svc-fast),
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
- **Cause 2 (av1-svc-fast):** `av1.partial_forward = 2` codes 32x32/64x64
  residuals from their low 16x16 frequencies; an S1 picture coded from the
  upscaled base has nothing else in its residual, so still content stayed at
  the blurred base (32.3 dB undisturbed in `static_recovery.rs`, 44.5 with the
  exact transform). `SpatialLayerFrame.from_base_only` (S1 of key and repair
  units) makes the AV1 backend transform those pictures exactly.
- **Result** (`static_recovery.rs`, starved key at frame 16, static half):
  av1-svc 42.4 dB after it (35.9 before; no reuse term 35.3-36.3; undisturbed
  44.4, the stationary-startup anchor, finer than a refinement at S1's inter
  level is priced: offsets reach -12.5 at reuse 16, so `SVC_RECOVERED_DB` is
  2.5); av1-svc-fast 47.5 (undisturbed 44.3, 32.3 before). Chart: av1-svc
  unchanged (-41.0 / -42.4%); av1-svc-fast -35.5% (was -34.6%) at 1.16x x264
  medium (78.4 fps x86, paired). Jetson fps are from the previous build (only
  S1 key-unit pictures changed).
- **Levers tried, not kept:** a light S1 source search (window 1x0, HME 8x2,
  as a `spatial.*` override of S1's analyzer config) *added* 1.0% instructions
  on av1-svc-fast (crowd_mot17_09, 60 frames): worse vectors cost more in
  mode decision than the search saved. Base-analysis reuse for S1 (the
  pyramid's half level is the box-downscaled base under
  `spatial.base_box_downscale`): pre-analysis including the pyramid is 2.3%
  of the encode for both layers, so at most ~1.5% to gain; not done.
  Instruction profile of av1-svc-fast: S1+S0 coding 81%, source analysis 8%
  (motion search 6%), CDEF ~11% inside coding.
