# Shared encoder CDF adaptation: rejected whole-program trial

2026-11-14, coordinator queue item 1b, step 1. **Runtime candidate a28aa180 is
shelved.** It is exact and improves several per-call costs, but all 12 Jetson
encoder minimum-cycle comparisons regress, as do all 21 paired AV1 decoder runs.
This landing is documentation only. The previous decoder symbol work c09528b6
remains landed and independent; no candidate runtime or test commits land here.

## Scope and contracts

The trial routed AV1 Cdf::adapt and AV2 entropy::Cdf::adapt through
nc_dsp::av1_symbol::av1_adapt_cdf, preserving AV1 cost-cache invalidation and
both codecs' rate/counter schedules. AV1 partial alphabets retain zero padding:
partition 4/8-of-10, UV 13-of-14 and transform types 2/5/7/12-of-16.
AV2 offsets 0..13 produce rates 2..15; its count saturates at 32 and inheritance
restarts it at three quarters. The same AV2 method serves coding, decoding and
adaptive scratch estimates; frozen estimates still do not adapt.

Blind sharing was rejected by microbenchmarks. The final hybrid uses scalar
arithmetic on NEON when the active alphabet is below eight or capacity is nine
or ten; other larger cases use vectors. x86 active alphabets of at most three
use scalar arithmetic. The final scalar helper retains u32 intermediates until
storage, removing a measured dependent u16 mask before shifting. The independent
u16 reference remains unchanged. The separate fused decoder-step API, with its
AV1 rate 4..7 contract, is not used for AV2 adaptation.

## Fresh Jetson baseline profiles

Frozen cd97f35f is crate-source equivalent to landed c09528b6. Three chart clips,
720p, 150 frames, CBR 600 kbit/s, buffer 1000 ms, intra period 300, Default/Fast.
One sampled cycles:u profile at 4000 Hz plus one counter run per case establishes
priorities, not repeated adoption timing. Self shares are sampled periods, not
call counts; inlining prevents deriving total adaptation cost from its standalone
symbol row. Baseline binary and raw profiles are in work/astra-entropy.

### AV1

| Preset/clip | Mcycles/frame | Minstructions/frame | Coeff cost | Coeff write | write_interval | write_symbol sum | cost refill sum | Load1m range |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| default/lowlight_city_night | 33.811 | 84.266 | 5.392% | 1.660% | 1.245% | 0.728% | 0.835% | 0.00–0.08 |
| default/crowd_mot17_09 | 36.834 | 85.149 | 2.457% | 1.188% | 1.302% | 0.816% | 0.907% | 0.08–0.22 |
| default/bodycam_bc1 | 43.160 | 106.312 | 1.264% | 1.156% | 1.123% | 0.689% | 0.631% | 0.22–0.28 |
| fast/lowlight_city_night | 21.535 | 49.115 | 1.488% | 2.655% | 1.976% | 1.093% | 0.276% | 0.17–0.24 |
| fast/crowd_mot17_09 | 24.659 | 55.740 | 0.994% | 2.091% | 1.976% | 1.110% | 0.240% | 0.24–0.30 |
| fast/bodycam_bc1 | 31.252 | 76.055 | 0.437% | 1.964% | 1.489% | 1.010% | 0.126% | 0.30–0.35 |

### AV2

| Preset/clip | Mcycles/frame | Minstructions/frame | normalize | code_valid | Writer symbol sum | Cdf adapt sum | writer code_levels sum | Load1m range |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| default/lowlight_city_night | 49.809 | 121.560 | 1.020% | 0.484% | 0.951% | 0.146% | 1.086% | 0.17–0.29 |
| default/crowd_mot17_09 | 50.470 | 112.468 | 0.832% | 0.467% | 0.828% | 0.233% | 0.650% | 0.29–0.40 |
| default/bodycam_bc1 | 63.192 | 146.854 | 0.654% | 0.426% | 0.638% | 0.142% | 0.582% | 0.40–0.50 |
| fast/lowlight_city_night | 36.065 | 85.568 | 1.499% | 0.926% | 0.809% | 0.141% | 1.203% | 0.19–0.25 |
| fast/crowd_mot17_09 | 36.850 | 80.992 | 1.086% | 0.834% | 0.608% | 0.167% | 0.836% | 0.25–0.37 |
| fast/bodycam_bc1 | 43.229 | 99.498 | 1.168% | 0.634% | 0.694% | 0.201% | 0.831% | 0.37–0.42 |

Raw profiles/arguments/loads: work/astra-entropy/{av1,av2}-{default,fast}-baseline/;
full symbol rows: summary.json and summary.txt.

## Per-call screen

Source-faithful probes include rate calculation, count update and amortized CDF
reset, but exclude cost-cache invalidation, writer/context lookup, copying and
whole-program cache pressure. One hot context per 64 updates; uniform or squared
CDF, balanced or 90.625%-zero symbols, fresh or saturated counts. Ranges cover
those cases, not dynamic workload weights. The common AV2 offset triplets are
static table frequencies, not measured call frequencies.

| Probe | Case | Candidate / original scalar cycles |
|---|---|---:|
| Naive shared NEON | AV1 N2 | 2.805–2.937× |
| Naive shared NEON | AV1 N4 | 2.177–2.520× |
| Naive shared NEON | AV1 N8 | 0.777–0.977× |
| Naive shared NEON | AV1 N16 | 0.560–0.653× |
| Hybrid vector path | AV1 N8 | 0.750–0.876× |
| Hybrid vector path | AV1 N16 | 0.554–0.649× |
| Final widened scalar helper | AV1 N2 | 0.904–0.946× |
| Final widened scalar helper | AV1 N4 | 0.934–0.971× |
| Final widened scalar helper | AV1 N9 / N10 | 0.918–0.963× / 0.918–0.955× |
| Final widened scalar helper | AV2 N2, offsets [3,4,5] | 0.970–0.997× |
| Final widened scalar helper | AV2 N2, offsets [4,4,5] | 0.965–0.989× |

Unchanged vector rows are from the preceding hybrid screen; the final helper
screen targeted changed scalar paths, five rotating paired rounds. Full-reader
N3/N4 probes improved 12.7–16.6% versus current, but were slower than the preceding
hybrid on those cases. These local gains justified one whole comparison, not
adoption. Every capacity 2..16 and representative partial alphabets was measured.

Full tables, exclusions, source hashes and raw counters:
work/astra-cdf-adapt/{BASELINE,COMPLETE-TABLE,BOUNDARY,PARTIAL,HYBRID,WIDE}.md and
adjacent JSON. Private runtime sequence ab651947 → 2e43e591 → a28aa180 remains
preserved in astra-entropy; no runtime ancestry is included in this docs branch.

## Exactness and integration checks

- 288,000 full-capacity updates, 10,240 partial updates and 2,048,000 full-reader
  comparisons pass, including AV2 rates 2..15.
- Actual production symbol checkasm passes 768,000 NEON cases and 768,000 WASM
  SIMD128 cases, seed 1592594996, 2000 iterations. WASM is focused kernel coverage,
  not whole browser integration.
- Final arithmetic passes 22 focused native tests: AV1 CDF/cache/partials (4),
  writer/deferred spans (5), AV2 entropy/estimates/extreme rates (9), independent
  AVM CDF traces and inheritance/reset (4). Strict all-target lint passes on x86
  and AArch64 for nc-dsp, nc-av1, nc-av2 and nc-checkasm.
- All 12 encoder identity cases, 13 frames each, pass: AV1/AV2 × Default/Fast ×
  three clips; compressed stream, streamed reconstruction and own decode SHA256
  agree. No raw video files were written. This is not independent conformance.
- Three full AV1 decoder streams match baseline, candidate and dav1d 1.5.4 hashes.

Logs: work/astra-entropy-regressions/validate-narrow.log;
work/astra-cdf-adapt/{wide-checkasm,wasm-checkasm}/; work/astra-entropy/cdf-identity/.

## Whole Jetson encoder: no cycle gain

150 frames per clip, three alternating rounds, core 3 under the exclusive timing
lock and 8 GiB/no-swap scope. Lock released between four collections. Positive
change means slower; aggregate minima sum the per-clip minima for each binary.

| Case | Minimum cycles change | Instructions change | Paired cycle median |
|---|---:|---:|---:|
| av1-lowlight_city_night-default | +0.0449% | -0.1565% | +0.0977% |
| av1-crowd_mot17_09-default | +0.5566% | -0.2041% | +0.5731% |
| av1-bodycam_bc1-default | +0.5241% | -0.1506% | +0.8052% |
| av1-lowlight_city_night-fast | +0.8972% | -0.1648% | +2.2261% |
| av1-crowd_mot17_09-fast | +0.7559% | -0.2665% | +0.5960% |
| av1-bodycam_bc1-fast | +0.1337% | -0.2072% | +1.1762% |
| av2-lowlight_city_night-default | +0.2061% | -0.0246% | +0.3299% |
| av2-crowd_mot17_09-default | +0.2270% | -0.0327% | +0.8749% |
| av2-bodycam_bc1-default | +0.5821% | -0.0357% | +0.6119% |
| av2-lowlight_city_night-fast | +0.7189% | -0.0313% | +0.7102% |
| av2-crowd_mot17_09-fast | +0.6549% | -0.0488% | +1.4326% |
| av2-bodycam_bc1-fast | +0.3824% | -0.0395% | -0.0742% |

| Collection | Aggregate minimum cycles change | Aggregate paired median |
|---|---:|---:|
| av1 default | +0.3902% | +0.3393% |
| av1 fast | +0.5430% | +1.3557% |
| av2 default | +0.3574% | +0.6071% |
| av2 fast | +0.5732% | +0.5977% |

Raw counters, all paired changes, order and arguments:
work/astra-entropy/cdf-{av1,av2}-{default,fast}/{results,summary}.json.

## Whole AV1 decoder guard: regression

Seven interleaved pairs per stream, 150 frames, core 3. All 21 paired cycle
changes are positive. Full pair table and raw counters: work/astra-entropy/cdf-decoder/.

| Stream | Minimum cycles change | Paired median change | Median Ir change | Load1 range |
|---|---:|---:|---:|---:|
| Own crowd 720p | +1.622% | +1.710% | +0.261% | 0.20–0.32 |
| Own crowd 1080p, 3 Mbit/s | +1.130% | +1.338% | +0.584% | 0.63–0.77 |
| SVT crowd 720p, M12 RTC, 1 Mbit/s | +0.928% | +0.963% | +1.175% | 0.89–0.91 |

## Host instruction guard

Ten crowd frames per codec/preset, Callgrind on reserved core 14 under exclusive
host timing lock and 8 GiB scope. Separate verified x86 builds, four sequential
cases per binary. These instruction savings do not prove cycle or wall-time gains.

| Case | Baseline Ir | Candidate Ir | Change |
|---|---:|---:|---:|
| av1-default | 2,052,414,683 | 2,049,528,412 | -0.1406% |
| av1-fast | 929,835,394 | 927,187,208 | -0.2848% |
| av2-default | 2,406,720,630 | 2,398,709,804 | -0.3329% |
| av2-fast | 2,034,675,919 | 2,026,598,495 | -0.3970% |

Host baseline c09528b6 and candidate a28aa180 hashes/versions were verified before
and after measurement. Merged artifact: work/astra-entropy/cdf-host-merged/results.json;
raw Callgrind files in cdf-host-{baseline,candidate}/. Identity was checked separately.

## Provenance and closure

Jetson baseline cd97f35f SHA256:
`b9f2da2d3b067276d4b184843d5d021307112bc99644e2e1f5aef1874a08dabd`.
Candidate a28aa180 SHA256:
`25da24862a21107d4c46c2ecdb09bf8b4572d2a4c70bd3cf5b62bfb14b653626`.
Both plain release/fat LTO, no custom flags, rustc 1.99.1. Candidate archive is
exact a28aa1803a088e8844ffdf9d0877289275d17593; all 943 Rust sources were touched
after extraction. Archive SHA256:
`84897845c80e1e336f98894d96ebaa057e8cdfeb6b7c3d239a14b73c235d933a`.
Full source/build manifests are in work/astra-entropy/.

Jetson physical source paths differ: work/astra-msac/full-src (baseline) versus
work/astra-entropy/board-src (candidate). This was disclosed before measurement
and accepted for the bounded comparison. Results describe the complete binaries;
they do not establish that update arithmetic alone caused the regression.
All encoder minima and decoder pairs failed the adoption direction, so no extra
build or retiming was used to seek a favorable result. The trial is closed and
shelved; runtime remains unchanged.
