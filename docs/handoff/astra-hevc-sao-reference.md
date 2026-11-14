# HEVC SAO statistics: Jetson reference screen

SAO statistics are 3.177 / 2.565 / 1.717% of HEVC Default cycles on lowlight / crowd / bodycam (2.400% weighted). No optimization trial: current NEON is faster on all 48 fixtures. Kvazaar has no native NEON strategy; this is explicitly generic C, not parity with an unavailable NEON implementation.

Current code links the pristine verified `a54cb042` profiling nc-dsp rlib. The tiny main calls public `Dsp::sao_edge_stats`, including validation and dispatch. Kvazaar v2.3.2 `6040962b` generic statistics and category helper are extracted unchanged, with BSD-3 attribution retained, GCC -O3. The adapter supplies bitdepth 8 via a minimal encoder struct containing its sole accessed field. Kvazaar also counts flat-category statistics, which nc-dsp omits; this additional work limits interpretation.

Identical packed planes include a one-pixel border. Interior square widths 14,16,30,32,62,64 exercise generic fallback and byte paths; all four directions and two patterns pass scalar and reference sum/count checks. The 66-wide reference storage is a loop fixture, not a claim about kvazaar CTB sizes. No sampled-row or image-stride claim.

Core 3, exclusive lock, three alternating C/2C rounds; median user-cycle slopes. Setup and correctness checks cancel. No whole-encoder change.

| Interior square | NC horizontal cycles | Kvazaar C cycles | Ratio | Range across 8 fixtures |
|---|---:|---:|---:|---:|
| 14×14 | 1052.5 | 1161.3 | 0.906 | 0.822–0.958 |
| 16×16 | 584.9 | 1529.0 | 0.383 | 0.372–0.386 |
| 30×30 | 3027.6 | 5217.3 | 0.580 | 0.537–0.610 |
| 32×32 | 1353.1 | 5912.7 | 0.229 | 0.224–0.234 |
| 62×62 | 9818.2 | 21745.8 | 0.451 | 0.414–0.463 |
| 64×64 | 5249.7 | 23086.3 | 0.227 | 0.221–0.228 |

Artifacts: `~/nanocodec-data/work/astra-hevc-sao-reference/`: source extraction/license, build script, raw counter pairs, summaries and log. Probe SHA256 `0513b4c8e48dc1cffb271b35e81907ac97b57287826a73938d072210c32201b4`; reference SHA256 `c1e010ead78fcf20524b4048b5bce42d6a8ae3751c64683b2e31f42b8cc48202`. Lock held 12 seconds.

Disposition: no >1.2× gap established, no runtime change or whole-encoder trial. Keep the current kernel; no shared-codec improvement claim.
