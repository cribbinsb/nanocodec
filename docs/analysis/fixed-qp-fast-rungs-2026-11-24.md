# Fixed-QP Fast-Rung Swing Diagnosis & Fixes (Brief 19, 2026-11-24)

Branch `feature/gemini-fixed-qp` (rebased onto `variance-integration` `85b788218`).

## 1. Diagnosis of the CBR -> Fixed-QP Swing (BP-3.11 "ours", `$0` offline)

Decomposed on the **exact same 80 common clips** (eliminating the 41-vs-97 set-composition bias of `4–8` pts) using the stored `scores.jsonl` (`frame_bytes` + `pooled` metrics; sealed "ours" set used for diagnosis only):

1. **Anchor effect (`+11–14 pts`, legitimate anchor property):** In CBR, `x264-medium` starves frame 0 (`key% = 2.6%`, `Ydrift = +1.81 dB`) and loses `-13.6%` J to `x264-medium~psnr`. In Fixed QP, it codes a proper key (`9.6%`) and narrows to `-2.0%` (`+11.7%` swing of the anchor itself). Against `x264-medium~psnr`, `av2@med` (`-5.7%`), `vp9@med` (`-0.6%`), and `av1@med` (`+1.3%`) have zero swing.
2. **Pinned `rate.fixed_qp_profile = 0` & `rate.fixed_qp_moving_key = 0` (`+9–18 pts` on `HEVC faster/fast`; `+4–8 pts` on `H.264/VVC/VP9/AV1` fast rungs — DEFECT):** Under CBR, `structure.inherited_depth = 1` keeps cadence active. At Fixed QP, `inherited_depth` turns off (`encoder.rs:3260`); `medium` compensates via `FIXED_QP_PARAMS` (`rate.cadence_static_scaling = 0`, `refs.second_full = 1`) and `fixed_qp_moving_key = 6`. Pinning both to `0` on fast rungs collapsed cadence (`HEVC faster` `r4: 6.82 -> 4.19`) and inflated key share (`22.5%` overall, `37.9%` at QP 47).
3. **CBR-tuned low-QP skip/zero/depth-removal gates (`+8–12 pts` on `H.264 veryfast` & `HEVC faster` — DEFECT):** At QP 22–27, `hevc/faster.toml`'s `planner.depth_removal_min_quantizer = 0` stripped partition depth at low QP, and `h264/veryfast.toml`'s `inter_zero_luma_scale = 2` (nonbase `3`) zeroed real detail (`+39.5%` high-rate VMAF gap vs `x264-medium`).
4. **AV1 `fast` vs `faster` inversion (`+9–16 pts` on moving/drone/texture clips — DEFECT):** `av1/fast.toml` had `structure.unified = 0` and `rate.fixed_qp_moving_key = 0`. Giving `av1/fast` `av1/faster`'s 3-layer hierarchy hurt (`+2.0%` J at 150 f), whereas enabling the second reference (`structure.unified = 1`, `secondary_min_depth = 0`) + `fixed_qp_moving_key = 6` won cleanly (`-2.9%` J at 600 f).

---

## 2. Pool Screen Results (`nceval.fixedqp ab`, draw `fixedqp-2026-11-24`, `n=24`) & Fixed-QP CPU A/B

| Rung (BP-3 QP ladder slope) | Candidate (`fixed_qp.` params) | 150 f J [95% CI] | 600 f J [95% CI] | CPU (`c8i` / `c8g`) | Slope (`%J / 1% CPU`) | Decision |
|---|---|---:|---:|---:|---:|---|
| **H.264 `veryfast`** (`-0.528`) | `f1_profile_only`: `fixed_qp_profile=1` | — | `-2.7% [-3.2, -1.6]` | `-0.30% / -0.52%` | ∞ (faster!) | Superseded by `f2_zeroscale1` |
| | `f1_profile_mk`: `fixed_qp_profile=1`, `moving_key=6` | `-3.4% [-4.1, -2.1]` | `-3.0% [-3.4, -2.0]` | `+0.00% / -0.17%` | ∞ (free!) | Strong zero-CPU option |
| | **`f2_zeroscale1`**: above + `inter_zero_luma_scale=1`, `nonbase=2` | — | **`-6.8% [-7.3, -6.0]`** | `+8.52% / +10.19%` | **`-0.73%`** | **Adopted (`fixed_qp.`)** |
| **HEVC `faster`** (`-0.384`) | `f1_nostatic`: `cadence_static_scaling=0`, `moving_key=6` | `-1.4% [-2.0, -0.8]` | `-1.3% [-1.8, -0.9]` | `+1.41% / +1.00%` | **`-1.08%`** | Strong low-CPU option |
| | **`f2_depth_only`**: above + `depth_removal_min_quantizer=0.86` | — | **`-7.3% [-8.5, -5.5]`** | `+17.91% / +15.42%` | **`-0.44%`** | **Adopted (`fixed_qp.`)** |
| | `f2_gates_nostatic`: above + `nonbase.pre_transform_zero_scale=2`, `key_intra_coarse=0` | `-7.1% [-8.5, -5.0]` | `-7.9% [-9.1, -5.9]` | `+21.83% / +20.25%` | `-0.37%` | Diminishing return |
| **AV1 `fast`** (`-0.140`) | `f1_movingkey`: `fixed_qp_moving_key=6` | `-0.7% [-1.3, -0.3]` | `-0.7% [-1.0, -0.4]` | `+0.10% / -0.00%` | ∞ (free!) | Subset of winner |
| | `f1_layers3`: `layers.count=3`, `adaptive=1`, `propagation=1` | `+2.0% [+0.1, +3.8]` | — | — | — | **Rejected** |
| | `f1_unified`: `unified=1`, `secondary_min_depth=0`, `static_scaling=0`, `moving_key=6` | `-2.2% [-3.1, -1.3]` | `-2.4% [-3.4, -1.4]` | `+4.46% / +4.89%` | `-0.51%` | Beaten by `keepstatic` |
| | **`f1_unified_keepstatic`**: `unified=1`, `secondary_min_depth=0`, `moving_key=6` | — | **`-2.9% [-3.3, -2.3]`** | `+5.00% / +5.66%` | **`-0.54%`** | **Adopted (`fixed_qp.`)** |

---

## 3. Step 4 Carry-Over Across All Codecs & Rungs

| Codec / Rungs | Carry-over recommendation (`fixed_qp.` only, zero CBR impact) |
|---|---|
| **H.264 `faster`, `fast`** | Both pin `rate.fixed_qp_profile=0`, `rate.fixed_qp_moving_key=0`, and `nonbase.h264.inter_zero_luma_scale=3`. High-confidence carry-over of `fixed_qp.rate.fixed_qp_profile=1`, `fixed_qp.rate.fixed_qp_moving_key=6`, and `fixed_qp.nonbase.h264.inter_zero_luma_scale=2` (`~-3%` to `-6%` J). |
| **HEVC `fast`** | Pins `rate.fixed_qp_profile=0`, `rate.fixed_qp_moving_key=0` (already has `depth_removal_min_quantizer=0.86` on base frames, `0` on `light.`). Carry over `fixed_qp.rate.cadence_static_scaling=0`, `fixed_qp.rate.fixed_qp_moving_key=6` (and test `fixed_qp.light.planner.depth_removal_min_quantizer=0.86`). |
| **VVC `faster`, `fast`** | Both pin `rate.fixed_qp_profile=0` and `rate.fixed_qp_moving_key=0`. Carry over `fixed_qp.rate.cadence_static_scaling=0` and `fixed_qp.rate.fixed_qp_moving_key=6`. |
| **VP9 `veryfast`, `faster`, `fast`** | `vp9/fast` already got `fixed_qp.` period-8/boost-4 (`0f2b19047`); add `fixed_qp.rate.fixed_qp_moving_key=6` (and test `fixed_qp.structure.secondary_min_depth=0` on `vp9/fast`, plus period-8/boost-4 on `vp9/veryfast` and `vp9/faster`). |
| **AV1 `veryfast`, `faster`** | Both use `layers.count=3` and pin `rate.fixed_qp_moving_key=0`; carry over `fixed_qp.rate.fixed_qp_moving_key=6`. Do **not** add `layers.count=3` to `av1/fast` (`+2.0%` worse). |
| **AV2 `faster`, `fast`** | Already small swing (`+5.5%` vs `x264-medium`, `-3.5..-4.8%` vs `x264-medium~psnr`); check `fixed_qp.rate.fixed_qp_moving_key=6` only if pinned to `0`. |

---

## 4. AWS Spend (All `eu-north-1` Spot, Cap `$1.00`)
- **150-frame 3-codec screen (`i-0f3fe2c9f27cd88ed`, `c6i.24xlarge` spot, 11.1 min @ `$0.4368/h`):** **`$0.08`**.
- **600-frame 3-codec confirmation (same warm box `i-0f3fe2c9f27cd88ed`, 14.1 min @ `$0.4368/h`):** **`$0.10`** (+ idle tail `~$0.07`).
- **Fixed-QP CPU A/B #1 (`c8i.2xlarge` + `c8g.2xlarge` spot, 0.09 h each):** **`$0.01`**.
- **Fixed-QP CPU A/B #2 (`c8i.2xlarge` + `c8g.2xlarge` spot, 0.06 h each):** **`$0.01`**.
- **Total Brief 19 AWS spend:** **`~$0.27`** (cap `$1.00`, 0 on-demand, 0 region spills).
