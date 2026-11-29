# Psychovisual RD (`--psy-rd STRENGTH`, `psy.rd_strength`, default off)

Owner order 2026-11-29: psy-rd as a switchable option, default off, cheap, across
codecs, with a switch on the demo page. Off (strength 0) every stream is identical to
before (preset_identity 387/387 against main 9a884f731, `--strip-metadata`).

It is not a quality lever for the front: PSNR-YUV, VMAF and MS-SSIM are fidelity
metrics, and psy-rd trades fidelity for retained texture (grain, foliage, fabric) that
the eye prefers. It is judged by eye, and is off in every preset (CCTV and machine
analysis want fidelity).

## What it is

SVT-AV1's `--ac-bias` texture-energy term (the successor of SVT-AV1-PSY's psy-rd,
`Source/Lib/Codec/ac_bias.c`, BSD-2-Clause + AOM patent licence; `THIRD_PARTY.md`), in
the style of x264's psy-rd, reimplemented: a candidate whose reconstruction holds more
or less texture energy than the source pays `strength · Σ_tiles |E(source) − E(recon)|`
on top of its squared error. E of an 8x8 tile (4x4 where a block edge is below 8) is its
Hadamard absolute sum without the DC ("SATD minus SAD" against zero). The strength falls
on frames others predict from (SVT's factors: key 0.3, layer 0 0.6, 1 0.8, 2 0.9).

- **Shared, in the engine** (`crates/nc-encoder/src/psy_rd.rs`): the parameter, the
  per-frame term (`PsyRd`), the energy measure and the engine's coded-cost decisions:
  whole-CU pricing (`cu_pricing.rs`), the RD partition search (`rd_split.rs`), key leaf
  RD (`leaf_rd.rs`), through `Encoder::node_trial_cost_of`. The source's energies are
  cached per block across its candidates (`SourceEnergies`).
- **Codecs supply only their pricing's inputs** (`CodecBackend::set_psy_rd`, the
  final decision stage's candidates only, where a rung already prices them):
  sample-domain `PsyRd::view_penalty` / `cached_view_penalty` of the pricing's own
  reconstruction in H.264 (`backend/final_cost.rs`), VVC (`inter_cost.rs`) and AV2
  (`block_coder.rs final_luma_cost`); transform-domain `PsyRd::coefficient_penalty` of
  the coefficients the pricing already has in HEVC (`backend/key_cost.rs`), AV1
  (`backend/final_cost.rs`) and VP9 (`backend/final_cost.rs`). The term never turns the
  final stage on: it scores only candidates a rung already prices (that is what keeps
  it cheap; turning the stage on cost +27 % / +9 % on HEVC / AV1 medium on the branch).
- **Kernel** (`nc-dsp`, SATD family): `Dsp::ac_energy_8x8_tiles`, each 8x8 tile's
  normalised Hadamard absolute sum less its normalised DC in one pass, one call per
  64x64 region: scalar reference; AVX2 two tiles per ymm; AVX-512 four per zmm (16-wide
  quads, 32-wide rows); NEON and simd128 on their existing 8x8 Hadamard graph. Exactly
  the old SATD-minus-SAD value: psy-on streams are byte-identical before and after the
  kernel, and across tiers (avx2 = avx512 md5 on the three test streams). checkasm
  (10 shapes x 6 patterns): avx2, avx512 (SPR), simd128 (node), neon (Jetson) all ok.
  4x4 tiles keep the SATD and SAD kernels per tile. Assembly (release, x86): the AVX-512
  body has no spills; AVX2 takes the DC from the widened rows (a `vpsadbw` per loaded
  row was scheduled after the transform and spilled seven rows) and keeps five ymm
  spills, the shared 8x8 graph's register pressure with 16 registers.
- **Options**: CLI `--psy-rd STRENGTH` (0-8), C API `nc_encoder_config.psy_rd`
  (float, 0 = off; appended to the struct like `still_camera`), browser encoder
  constructor's last argument `psyRd`, all through `nc_encoder::SessionSwitches`
  (the switch wins over a `psy.rd_strength` override). Docs: web/docs cli.html
  (`#psy-rd`), c-api.html, browser.html; web/README.md.
- **Demo page**: Advanced → "Psychovisual RD" (Off / Light 1 / Medium 2 / Strong 4)
  beside the still-camera toggle; the rate line says `psy-rd off` or the strength;
  the CLI line and the debug report carry it, and `tools/web/replay-debug-report.py`
  replays it. Test: `web/tests/psy-rd.py` (off by default, one view at 2, the encoder
  inits, the native replay of the report with zero mismatches).

## CPU on-cost (instructions, psy-rd 1 vs off)

crowd_mot17_09 720p, 30 frames, 500 kbps CBR, medium. x86: `perf stat -e
instructions:u` with `NC_DSP_ISA` forcing the tier, build box (Xeon 8488C, SPR); NEON:
`tools/dev/jperf.py` on the Jetson Orin Nano (no perf there).

| Tier | H.264 | HEVC | AV1 |
|---|---|---|---|
| AVX-512 | +0.89 % | +1.09 % | +0.19 % |
| AVX2 | +1.31 % | +1.23 % | +0.19 % |
| NEON (Jetson; cycles) | +1.23 % (+1.44 %) | +1.13 % (+1.33 %) | +0.15 % (+0.51 %) |

Before the kernel (SATD + SAD calls per tile, the branch's measure): AVX-512 +3.83 /
+2.91 / +0.73 %, AVX2 +3.33 / +2.45 / +0.55 %. Off costs nothing (no measure runs).

## Measured effect (information, not a gate)

Build box, one build, psy-rd off against 1, 2 and 4, medium, 150 frames, CBR 150 / 300
/ 500 / 750 kbps, four quick clips (crowd_mot17_09, pan_jaad_0117, bodycam_airport,
lowlight_pp22_004), our reconstruction scored while it encodes (nceval.point, CPU
PSNR-YUV, VMAF v1, MS-SSIM). Per clip and metric BD-rate against off (`jreal.curve_bd`,
MS-SSIM in dB), meaned over the clips; J = the three metrics' mean (equal thirds; a
single-ladder BD, not the full J_real with its temporal terms). Negative = fewer bits
for the same score. Script `remote-out/psy/quality.py` of the worktree (not kept).

| Codec | Strength | J | PSNR-YUV | VMAF v1 | MS-SSIM |
|---|---|---|---|---|---|
| H.264 | 1 | -0.05 % | -0.05 | -0.13 | +0.03 |
| H.264 | 2 | -0.11 % | +0.15 | -0.35 | -0.12 |
| H.264 | 4 | +0.23 % | +0.51 | -0.13 | +0.31 |
| HEVC | 1 | -0.48 % | +0.20 | -1.57 | -0.07 |
| HEVC | 2 | -0.86 % | -0.35 | -1.96 | -0.26 |
| HEVC | 4 | +0.04 % | +0.30 | -0.04 | -0.15 |
| AV1 | 1 | -0.35 % | -0.55 | +0.20 | -0.69 |
| AV1 | 2 | -0.87 % | -0.60 | -1.43 | -0.58 |
| AV1 | 4 | +0.06 % | -0.25 | +0.58 | -0.14 |

Reading: on four clips the metrics move little either way (per-clip spread ±1-5 %,
the largest on bodycam), so at 1-2 the switch costs no measured fidelity and at 4 it
starts to (PSNR worse). Four clips are too few to call the small gains real; nothing
here is a front claim. AV1 leaves pan_jaad_0117 unchanged (no final-stage pricing
reached there). The visual effect (texture kept on grain and foliage) is the point;
the branch's A/B files are in `~/nanocodec-data/psy-rd-visual/` (round 2 tune, local).

### On by default? Adoption screen, 2026-11-29

`nceval.quick` (benchmark conditions, both chips), `psy.rd_strength=2` at medium, commit
07d702084: **HEVC DOES NOT IMPROVE** at stage 1 (16 clips: dJ +0.09 % on both chips, dCPU
+0.42 % c8i / +0.64 % c8g, score +0.15, upper bound +0.49): the four-clip -0.86 % above did
not hold. **AV1**: stage 1 mean -0.05 (on to stage 2); stage 2's encodes finished but the
local scoring was killed (`score.py` exit -9 under its 2 GB scope) and the screen
re-requested all 368 jobs per chip, so it was cancelled within the $1.5 budget: no
verdict. It stays off everywhere.

## Not ported (on `feature/psy-rd`)

The branch's `--tune psy` also had SVT-AV1-HDR noise normalisation (`psy.noise_norm`,
one raised AC level per coded luma block, every codec) and the final stage routed onto
textured blocks (`psy.route_min_energy_lambdas`). Both are left on the branch: the
order is psy-rd in mode decision, cheap; routing cost +5.5 % (HEVC medium) and noise
normalisation is a quantiser change. The branch's VP9 NEWMV range fix
(`motion::MV_LIMIT` in `new_mv_codable`) is also still only there.
