# Astra dispatch benchmark coverage

D1 adds missing entries to `nc-checkasm --bench`, without changing kernels.
The benchmark size is now a width/height pair so real frame widths can be
reported accurately rather than forced into the DSP's <=64 block-size enum.

| Dispatch table | Benchmark coverage |
|---|---|
| pixel | SAD/SAD-x4 at every width; both quad functions; macroblock SAD; scan; both grid row modes; 4x4 and 8x8 tiled SATD |
| sample | moments and downscale |
| txfm | every forward/inverse size, full/sparse 64 and 32, gain, quantize, dequantize |
| codec_txfm | every HEVC forward/inverse and bounded DCT; HEVC dequantize and quantize-from; H.264 4/8 forward/inverse, Hadamard, fused macroblock, dequantize and shared scale quantizer |
| mc | AV1, HEVC luma/chroma, H.264 luma/chroma at every dispatched width |
| diff | residual, residual-SAD, add-residual, variance, subpixel variance at every width |
| cdef | direction search and 4/8 filters |
| sao | edge statistics and application |
| deblock | H.264/HEVC luma/chroma, both orientations |
| convert | deinterleave |

Also benchmarks AV1 4/6/8/14-tap deblocking (currently outside the ISA tables),
and four input rows at widths 640, 1280 and 1884 for downscale/deinterleave.
The latter are input luma/NV12 row widths: output/chroma widths are half.
In-place filters reset their inputs each iteration, including that constant
copy cost in the timing. Orientation has a distinct benchmark name so ratios
match the correct scalar case. No output or oracle tolerance changed.

Validation: host/AArch64/WASM checkasm clippy clean; NEON and Node SIMD128
checkasm pass 275820 cases. Full `--bench` runs complete on Jetson core 3,
both native NEON and Node v20.20.2 WASM. Evidence:
`~/nanocodec-data/work/astra-simd/d1-{check,arm,wasm-bench}.log`.
Host is busy, so no host wall-time speed claim is made.
