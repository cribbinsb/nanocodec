//! Public decoder fuzz targets and bounded reproduction commands.

# Decoder fuzzing

All six targets call public decoder APIs. They accept normal parse errors and
let panics, sanitizer failures, timeouts and resource failures reach libFuzzer.
The independent workspace leaves the root manifests unchanged.

| Target | Input representation | Stateful coverage within one input |
| --- | --- | --- |
| `decode_h264` | Annex-B access unit or short sequence | `decode_nal`, output queue and flush |
| `decode_hevc` | Annex-B access unit | Packet decode only |
| `decode_vvc` | Annex-B access unit or short sequence | Shared Annex-B parser, `push_nal`, output drain and flush |
| `decode_av1` | IVF frame payload / AV1 temporal unit, without IVF headers | Packet decode only |
| `decode_vp9` | Up to four packets, each prefixed by its little-endian **u16** length | References and probability contexts persist across those packets |
| `decode_av2` | IVF frame payload, without IVF headers | Packet decode only |

Every input creates fresh decoders. Raw IVF bytes are not valid seeds for these
packet APIs. VP9 needs its length prefixes even for a single key packet, and a
packet over 65535 bytes cannot be represented by that target. Do not silently
truncate such packets into claimed valid seeds. In the web reference directory,
H.264 and HEVC may also be carried in IVF: extract their Annex-B payloads first.

## Build and run

Coordinate the host slot before building. At most **one heavy build per team**,
and **four active fuzz workers total** across all campaigns. Every cargo build
uses `~/nanocodec-data/bin/cargo-capped`. Cargo-fuzz has no `-j` switch; set
`CARGO_BUILD_JOBS=4` for its delegated cargo invocation (ordinary cargo commands
use `-j4`). Use nightly with address sanitizer explicitly:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_TARGET_DIR="$HOME/nanocodec-data/targets/astra-fuzz-current"
export CARGO_BUILD_JOBS=4 NC_BUILD_MEM=8G
~/nanocodec-data/bin/cargo-capped +nightly fuzz build \
  --fuzz-dir fuzz --sanitizer address decode_vvc
```

Build in a persistent bounded systemd user unit with `MemoryMax=8G`,
`MemorySwapMax=0` and an explicit PATH. Once built, run the recorded binary
directly so campaign segments do not rebuild unexpectedly. Record its path,
SHA-256, source commit, compiler and sanitizer before starting. A campaign uses
**one aggregate 8 GiB/no-swap scope** for all its workers, not four separate
8 GiB allowances. Each worker uses a separate corpus, artifacts and log path:

```sh
"$FUZZ_BINARY" "$CORPUS" \
  -fork=1 -ignore_crashes=1 -ignore_ooms=1 -ignore_timeouts=1 \
  -max_total_time=900 -timeout=10 -rss_limit_mb=1500 \
  -malloc_limit_mb=1024 -max_len=1048576 -print_final_stats=1 \
  -artifact_prefix="$ARTIFACTS/"
```

Two 900-second segments target about 30 minutes per codec; record actual worker
seconds, executions/hour, corpus size, coverage and artifacts from each final
log, not the supervisor wall time. Keep individual jobs below 30 minutes. Fork
supervisors do not fuzz inputs; `-fork=1` creates one active fuzz worker. The
limits above bound the campaign, not the decoder's supported stream size. A
valid seed exceeding a limit needs explicit classification, not a claimed
successful fuzz run.

A successful supervisor exit does not prove zero findings: inspect all
`oom/timeout/crash` counters and artifact directories. Preserve inputs, minimise
with `cargo +nightly fuzz tmin TARGET INPUT` through cargo-capped, then replay
with the frozen sanitizer binary. Decoder fixes are authorized for the current
campaign; coordinate ownership, fix each confirmed crash/hang, and add a
regression test. Do not hide failures by filtering the harness input or changing
expected results. Distinguish configured resource-limit findings from memory
safety faults and report both.

Seed bounded representative packets from retained landing-conformance streams,
official vectors and `web/streams-ref`, with a manifest of source hashes and byte
ranges. Preserve inter-picture reference sequences where the target supports
them. Do not copy whole video collections. Campaign evidence and remaining
coverage gaps belong in `docs/handoff/astra-fuzz.md`.
