# AV1 CDEF direct-edge trial — rejected

2026-11-13. Source baseline: 0c6ba1d92064046450ce50dd4149fa7fca3f4e30. No production changes, landing, or whole CLI build.

The bounded prototype cannot recover the current CdefSource copy cost: the actual NEON 8×8 interior filter becomes 57–70% slower, and complete 64-row band processing becomes 73–99% slower with dense, 50%, and 12.5% block activity. Stop this trial.

## Measured scope

Jetson Cortex-A78 core 3, existing exclusive timing lock, generic CPU rustc -O, panic abort, one codegen unit. Hardware instructions/cycles are median C/2C slopes from three alternating-order rounds. The entire sweep held the timing lock six seconds. Raw data: edge-counts.json; readable output: measure-edge.log; exact source and assembly retained alongside this report.

| Operation | Current cycles | Candidate cycles |
|---|---:|---:|
| 8×8 interior call, eight directions | 454–484 | 748–787 |
| 1280×64 dense, three directions | 454k–491k | 875k–918k |
| 1920×64 dense, three directions | 688k–747k | 1,296k–1,376k |
| Current 720p 4:2:0 copy only, packed/padded stride | 167k–177k | — |
| Current 1080p 4:2:0 copy only, packed/padded stride | 422k–455k | — |

Kernel measurements include an identical fixture reset and top/left setup in both arms. Band measurements include an identical frame reset; baseline copies the original source band, candidate saves original top rows and left columns. These are kernel/band measurements, not whole encoder results. Timed candidate covers 8×8 interior blocks with available halo; it does not establish full-frame unavailable-edge or 4×4 NEON performance.

## Reference and correctness

Current cdef/band.rs copies all rows for globally enabled filtering, including skipped blocks. CdefSource retains four rows across 64-row bands. Copy payload including retained-row moves is 1,495,040 bytes at 720p and 3,356,160 bytes at 1080p for enabled 4:2:0 planes. Read-plus-write traffic is twice that payload; this is not a memory-bus cycle estimate.

Dav1d 1.5.4 src/cdef_apply_tmpl.c backup2lines/backup2x8 preserves original neighboring rows/columns and refreshes left state across skips. src/arm/64/cdef.S padding_func_edged still packs a 12×12 byte input window for an 8×8 block. Its in-place API therefore does not eliminate all copying.

The mechanically extracted current narrow NEON filter is the baseline. The candidate changes only source loads and the output schedule: read saved top/left pixels directly, retain four output vectors, then store after every source read. This is necessary because the current row-pair stores overwrite pixels needed by later negative taps. Candidate aliasing uses raw pointers; it does not construct overlapping Rust shared/mutable slices.

Independent scalar output comparison passed 288 full-buffer cases covering directions, strengths, activity, and the 64-row boundary. A separate safe scalar storage oracle passed 776 cases/4,324 filtered blocks, including 4/8 sizes, missing frame neighbors, skipped units, odd tails, and boundary state. Every timed baseline/candidate fixture hash matched before measurement.

## Why this candidate loses

Measured instruction count rises from 1,284–1,366 to 2,338–2,393 per matched interior call. Emitted code confirms actual repeated edge selection and byte merging: conditional top-row selection, scalar byte/halfword loads, masks/ORs, and scalar-to-vector moves. It also writes each delayed vector into stack-backed output storage (str q2 to the output-array address in the row-pair loop) and reloads saved scalar/vector values inside that loop. This conclusion uses actual loop instructions, not stack frame size alone. Reducing the bulk memcpy does not compensate for these costs.

No claim that all possible edge-specialized implementations are impossible: this tested loader and delayed-store implementation fails the required per-call threshold decisively. No further speculative variants or full builds were launched.
