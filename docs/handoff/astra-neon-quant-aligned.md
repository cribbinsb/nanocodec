# NEON aligned quantization trial

Candidate `93957162` includes `1e4aa13e` plus an aligned general loop;
original source is `9cee3706`. Power-of-two-only adoption was shelved after
mixed whole-encoder results. The combined candidate is **shelved** under the coordinator’s 2026-11-14
00:34 UTC rule: require at least 0.5% whole-encoder improvement after one
attempt. Its measured gains, −0.344% Default and −0.276% Fast, miss that
threshold. Runtime commits `9ad999b9` and `954e8472` are reverted in reverse
order; the measurements, validation evidence and prior decision remain recorded.

The general loop starts at coefficient zero, avoiding three scalar AC tail
coefficients on normal block lengths. DC is computed before any store.
After vector/tail processing, the provisional first output and its nonzero
count are replaced by the saved DC result. Below four coefficients, the
scalar tail already uses DC parameters, so replacement changes nothing.
Every vector group is loaded before its stores, preserving in-place use.
Length zero returns early; otherwise output zero is always written before
its final read. Count correction subtracts exactly the provisional stored
value's nonzero contribution. Power-of-two paths and other ISAs are unchanged
from `1e4aa13e`; no approximate arithmetic or narrower range is introduced.

The aligned grouping follows the inspected libaom/SVT quantize_fp_neon
layout, with our exact reciprocal and scalar DC retained. Their different
contracts remain documented in `astra-neon-quant.md`; step 73 reference
levels are not interchangeable with ours.

## Paired micro screen

Three mechanically extracted source binaries: original, power-only, and
combined. Matched rustc opt-level=3, one codegen unit, driver and reference
archives; no Cargo/CLI build. Thirty zero/sparse/dense fixtures, steps 64/73,
lengths 16/64/256 and 1024 at scales 1/2. Five alternating variant orders,
core 3, exclusive Jetson lock, 50,002 calls minus 2-call setup subtraction, warm buffers.
Timing held the lock for 13 seconds. Dense 256 paired median is flat; large dense
is flat to slightly slower. Both minima and paired medians are retained.

| N | scale | step | pattern | original | power-only | combined | min change | paired median change |
|---:|---:|---:|---|---:|---:|---:|---:|---:|
| 16 | 0 | 64 | zero | 95.39 | 44.51 | 44.38 | -53.47% | -53.75% |
| 16 | 0 | 64 | sparse | 95.46 | 44.85 | 44.31 | -53.58% | -53.50% |
| 16 | 0 | 64 | dense | 95.41 | 44.68 | 44.29 | -53.58% | -53.58% |
| 16 | 0 | 73 | zero | 47.68 | 48.44 | 34.76 | -27.09% | -27.38% |
| 16 | 0 | 73 | sparse | 54.27 | 55.46 | 45.75 | -15.70% | -15.20% |
| 16 | 0 | 73 | dense | 56.81 | 57.92 | 53.89 | -5.15% | -6.11% |
| 64 | 0 | 64 | zero | 344.94 | 111.75 | 112.62 | -67.35% | -67.34% |
| 64 | 0 | 64 | sparse | 345.75 | 111.79 | 112.62 | -67.43% | -67.41% |
| 64 | 0 | 64 | dense | 345.83 | 111.22 | 112.34 | -67.51% | -67.47% |
| 64 | 0 | 73 | zero | 72.74 | 73.12 | 61.11 | -16.00% | -16.28% |
| 64 | 0 | 73 | sparse | 85.85 | 86.90 | 72.28 | -15.80% | -14.49% |
| 64 | 0 | 73 | dense | 161.43 | 163.75 | 154.25 | -4.45% | -1.62% |
| 256 | 0 | 64 | zero | 1347.07 | 382.21 | 382.89 | -71.58% | -71.52% |
| 256 | 0 | 64 | sparse | 1347.09 | 382.72 | 382.72 | -71.59% | -71.54% |
| 256 | 0 | 64 | dense | 1346.87 | 382.58 | 383.57 | -71.52% | -71.52% |
| 256 | 0 | 73 | zero | 194.75 | 195.15 | 183.98 | -5.53% | -5.65% |
| 256 | 0 | 73 | sparse | 206.97 | 208.38 | 196.16 | -5.22% | -5.22% |
| 256 | 0 | 73 | dense | 580.26 | 582.05 | 574.45 | -1.00% | -0.08% |
| 1024 | 1 | 64 | zero | 5355.73 | 1465.38 | 1473.58 | -72.49% | -72.48% |
| 1024 | 1 | 64 | sparse | 5354.27 | 1465.28 | 1474.12 | -72.47% | -72.47% |
| 1024 | 1 | 64 | dense | 5353.88 | 1466.15 | 1473.94 | -72.47% | -72.47% |
| 1024 | 1 | 73 | zero | 689.59 | 690.46 | 678.08 | -1.67% | -1.74% |
| 1024 | 1 | 73 | sparse | 702.33 | 705.43 | 690.20 | -1.73% | -1.48% |
| 1024 | 1 | 73 | dense | 2258.75 | 2240.39 | 2256.67 | -0.09% | +0.13% |
| 1024 | 2 | 64 | zero | 5355.20 | 1465.73 | 1473.53 | -72.48% | -72.46% |
| 1024 | 2 | 64 | sparse | 5354.48 | 1465.87 | 1473.33 | -72.48% | -72.47% |
| 1024 | 2 | 64 | dense | 5355.57 | 1464.83 | 1474.23 | -72.47% | -72.47% |
| 1024 | 2 | 73 | zero | 690.24 | 690.48 | 679.65 | -1.53% | -1.55% |
| 1024 | 2 | 73 | sparse | 702.32 | 705.63 | 693.38 | -1.27% | -1.27% |
| 1024 | 2 | 73 | dense | 2260.32 | 2240.58 | 2266.51 | +0.27% | +0.39% |

## Validation

Three extracted production NEON tests pass: 2,214 new alignment/DC/length
cases, 20,520 retained power-of-two boundary cases, 54 threshold cases.
Coverage includes scalar equality, in-place/out-of-place, DC and AC steps
that disagree on zero/nonzero, counts, output canaries, ragged tails and
AV2 scales 3–5. Thirty micro fixtures also pass the scalar gate. Strict
native and AArch64 nc-dsp all-targets clippy pass. Full NEON checkasm passed 2,407,736 cases (seed 1592594996, 200 iterations)
on validation source c7609e4cf9191cf9529a37cab85e1c07544c4b53, with exact
93957162 quantizer source and N32-only 3e854b05, without a selector.
Quantizer source SHA256 is
`2e53b0d8b394a05af171999df6f9497c765d68bdc8ad20f8753acef2f77a6fe8`;
checkasm binary SHA256 is
`9317233fa897b3fbca3c1fa8f6780511c7f6c2db8890644686b56c6c4990b3db`.
Manifest/log: `work/astra-av1-forward-neon/combined-manifest.json` and
`combined-checks.log`. Whole-encoder validation follows below.

Root's independent-arm selector was audited: current neon.rs matches `93957162`,
frozen original quant/forward modules match `9cee3706` byte-for-byte. Quant arm
selects new quant and original forward32; forward32 arm selects original
quant and new forward32. Default arm is baseline. Full quant checkasm must
set `NC_ENCODER_DSP_TRIAL=quant` explicitly.

Artifacts: `~/nanocodec-data/work/astra-neon-quant-aligned/` on host/Jetson,
including paired.json (raw rounds/order), run.log, exact.log, hashes.sha256,
mechanically extracted sources and scripts. DC-only follow-up results are recorded below before whole-encoder measurement.

## DC-only follow-up

The requested large-DC fixture (DC 8192, all AC zero, AC step 73, DC step 4 or 73)
passes scalar equality for all three implementations. Five alternating
rounds use the same subtraction protocol; actual timing held the lock for 2 seconds
following an external chart-run wait. Including DC in the first AC vector
can disable the old zero shortcut. At 64/256 this costs about 2 cycles/call;
N16 still wins, and N1024 is approximately flat to slightly slower. This
regression must remain visible in the whole-encoder adoption decision.

| N | scale | DCstep | original cycles | power-only | aligned | min change | paired median change |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 16 | 0 | 4 | 48.12 | 49.08 | 45.04 | -6.40% | -7.15% |
| 16 | 0 | 73 | 49.04 | 48.69 | 45.86 | -6.49% | -6.49% |
| 64 | 0 | 4 | 72.89 | 74.01 | 74.53 | +2.25% | +1.83% |
| 64 | 0 | 73 | 73.34 | 74.60 | 74.65 | +1.79% | +0.15% |
| 256 | 0 | 4 | 194.73 | 196.38 | 196.76 | +1.05% | +1.05% |
| 256 | 0 | 73 | 194.81 | 196.08 | 196.83 | +1.03% | +1.00% |
| 1024 | 1 | 4 | 689.06 | 689.40 | 683.73 | -0.77% | +0.37% |
| 1024 | 1 | 73 | 689.08 | 689.12 | 691.62 | +0.37% | +0.32% |
| 1024 | 2 | 4 | 688.33 | 689.17 | 688.54 | +0.03% | +0.35% |
| 1024 | 2 | 73 | 689.20 | 689.87 | 692.11 | +0.42% | +0.35% |

Raw follow-up results: `dc/paired.json`, `dc/run.log` and source/script files.

## Whole encoder: measured gain below the new adoption threshold

One matched benchmark binary at `3f191fc3004ff4a247f82db6da56800aff45a270`,
SHA256 `07f6469de7b909817b837a1eca5f6f9be5101e2784ab68f8739029c42ed7da6d`.
Profiling profile, fat LTO, one codegen unit, dependency debug level 2;
the final CLI link uses `-C debuginfo=0`. At DSP construction only,
`NC_ENCODER_DSP_TRIAL=baseline` selects original quantization and forward32;
`quant` selects this combined quantizer and **original forward32**. Thus
these results do not include the separate N32-forward improvement. The
benchmark selector and cloned modules are not production changes.

Three alternating baseline/candidate rounds per case, 150 frames, 720p,
CBR 600 kbit/s, intra period 300, buffer 1000 ms, core 3 under the exclusive
Jetson lock. Lowlight/bodycam use 30000/1001 fps; crowd uses 30 fps. Counts
cover the whole encoder including input; output goes to /dev/null. Cycle
changes below compare each arm's minimum; instruction changes similarly
compare minimum retired user instructions. Paired rounds remain visible.

| Preset | Clip | Minimum cycle change | Paired cycle changes | Instruction change |
|---|---|---:|---|---:|
| default | lowlight_city_night | -0.106% | +0.717%, -0.256%, -0.106% | -0.233% |
| default | crowd_mot17_09 | -0.626% | -0.622%, -0.532%, -1.540% | -0.208% |
| default | bodycam_bc1 | -0.296% | -0.736%, +0.645%, -0.616% | -0.102% |
| fast | lowlight_city_night | -0.520% | -0.495%, -1.541%, -0.520% | -0.208% |
| fast | crowd_mot17_09 | -0.285% | -0.501%, -0.938%, -0.285% | -0.226% |
| fast | bodycam_bc1 | -0.099% | +0.296%, -0.099%, +1.454% | -0.127% |

Summing per-case minima gives weighted cycle changes of **−0.344% Default**
and **−0.276% Fast**. Medians of paired aggregate changes are −0.260% and
−0.179%, respectively. All six instruction counts decrease (−0.102% to
−0.233%). These measurements support a small aggregate encoder gain.
They do not establish a confidence interval or a guarantee for every case:
bodycam Fast regresses in two paired rounds (+0.296%, +1.454%) despite its
−0.099% minimum comparison. Other paired timing variation is retained above.
The DC-only micro regression remains recorded alongside the small aggregate gain.

All eight **13-frame** stream/reconstruction/own-decoded hash comparisons
pass: AV1 Default/Fast on all three clips and shared AV2 Default/Fast on
crowd. These are short identity checks, not 150-frame hash verification or
the coordinator's full conformance gate. Other ISAs are untouched; strict
native lint passed. The standalone power-of-two rejection remains valid and
preserved in `astra-neon-quant.md`. The combined kernel was initially landed
at `68bc764f`, then its runtime changes were reverted under the new threshold.
No further quantizer variants or measurements are authorized by this close-out.

Raw whole artifacts: `work/astra-encoder-dsp-whole/arms-quant-{identity,cycles-default,cycles-fast}/results.json`,
`arms-binary.json`, and `arms-source-manifest.json`. The manifest records
byte-identical original modules and independent selector arms. Post-revert
verification belongs to the coordinator; no chart publication is claimed here.
