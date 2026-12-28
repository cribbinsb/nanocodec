//! Public decoder fuzz targets: input layout, seeds and bounded run commands.

# Decoder fuzzing

One cargo-fuzz target per decoder (`decode_h264`, `decode_hevc`, `decode_vvc`,
`decode_av1`, `decode_vp9`, `decode_av2`). Each drives the entry points a
stranger's bytes reach, so a finding is a finding in shipped code:

| Config byte `& 3` | Path | Input after the config byte |
| --- | --- | --- |
| 0 | browser (`nc-web` `BrowserDecoder`): `decode_shown`, then the shown picture read row by row | packets separated by `NCPK` |
| 1 | C API receiver (`nc-capi`): `decode` (AV1 `decode_optional`) | packets separated by `NCPK` |
| 2 | command-line decoder: the CLI's own framing (`crates/nc-cli/src/framing.rs`, compiled in) and its per-codec streaming calls (H.264 `decode_nal` + output queue, HEVC/VVC `push_nal` + output + flush, AV1/VP9/AV2 IVF) | a whole Annex-B or IVF file |
| 3 | as 2 with `--all-layers 1` (AV1 `decode_all_layers`, VP9 superframes) | a whole IVF file |

Bits 2..5 are the AV1 operating point (VP9: `> 0` decodes the base layer
only); bit 6 gives the decoder small limits (`SMALL_LIMITS`: picture size,
memory and kept frames); bit 7 skips AV1 film grain and, on path 0, wants no
picture of every other packet. The packet paths first read every packet's
headers alone (`PacketParser`). One decoder instance takes every packet of
an input, so references, probability contexts, reordering and layer state
carry over. `fuzz_targets/common/mod.rs` holds the shared layout code and
`common/drive.rs` the per-decoder drivers, which `replay/` also runs.

The RTP receiver has its own target, `depacketize_rtp`: the first byte's low four bits pick the
payload format (H.264, HEVC, VVC, AV1, VP9), bits 4 to 6 deliver-after-loss, the Dependency
Descriptor and a two-packet reorder window; the rest is datagrams separated by `NCPK`.

## Seeds

`fuzz/build_seeds.py --codec C --out DIR STREAM...` turns streams (Annex-B or
IVF; H.264/HEVC in IVF as in `web/streams-ref`) into seeds of every layout,
each holding at most 8 leading frames within `--max-len` (65536). Sources
used: retained landing-conformance streams (every shipped preset, layers,
refresh, starved keys, SVC), the official vectors under
`~/nanocodec-data/conformance`, `web/streams-ref`, and short encodes of our
own (colour-signalled, tiny and odd sizes, `--resize`, LTR, film grain,
L2T3/L3T3). Merge them into a minimal corpus with `-merge=1`.

Deep, cheap sessions use small inputs: `--max-len 4096 --max-frames 3
--headers` over 3-frame encodes of 16x16 to 64x64 pictures (every preset
and tool) adds header-only seeds (parameter sets, sequence headers, a VP9
superframe index, IVF headers, truncated first packets), run with
`-max_len=4096` and the codec's dictionary `dict/<codec>.dict` (start
codes, NAL/OBU header bytes, VP9 frame markers and superframe markers).

## Build and run

Every cargo call goes through `~/nanocodec-data/bin/cargo-capped`; cargo-fuzz
has no `-j`, so set `CARGO_BUILD_JOBS=4`. Nightly with address sanitizer:

```sh
export CARGO_TARGET_DIR=$HOME/nanocodec-data/targets/<agent> CARGO_BUILD_JOBS=4
~/nanocodec-data/bin/cargo-capped +nightly fuzz build --fuzz-dir fuzz --sanitizer address
```

Copy the built binary aside before running it, so a rebuild cannot change a
session under way. One session (at most three workers machine-wide, one
memory-capped scope, at most 25 minutes):

```sh
systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 \
  "$BINARY" "$CORPUS" -dict=fuzz/dict/$CODEC.dict -max_len=65536 -rss_limit_mb=4096 \
  -malloc_limit_mb=2048 -timeout=10 -max_total_time=1500 -fork=3 \
  -ignore_crashes=1 -ignore_ooms=1 -ignore_timeouts=1 \
  -artifact_prefix="$ARTIFACTS/" -print_final_stats=1
```

(`dict/common.dict` holds the entries every codec's dictionary shares). A clean exit proves nothing by itself: read the final
`oom/timeout/crash` counters and the artifact directory. A timeout is a
finding only when the decode time is out of proportion to the coded picture
area (a valid 49-frame 832x480 VVC stream takes ~45 s under the sanitizer).
Replay an artifact with `"$BINARY" ARTIFACT`, minimise it with
`-minimize_crash=1 -runs=N`, fix the cause, and land the minimised input as
a regression test in the decoder crate.

## Regression corpus

Every finding's inputs are kept in `~/nanocodec-data/fuzz/regressions/<codec>/`
(`tools/dev/retention.toml`), and the merged corpora of a round in
`~/nanocodec-data/fuzz/round<N>-<date>/<codec>/{corpus,artifacts}`. Each
finding's inputs are also checked in under the decoder crate's
`tests/data/fuzz-*` and run by its `tests/malformed.rs` (no panic, the
expected error, bounded time), so `cargo test` replays them. Replay the
regression corpus and the latest round's corpora in the WASM build (below)
after a decoder change.

## Replay, natively and as WASM

`replay/` runs inputs through the same drivers without libFuzzer, so the
decoders can be checked as the browser runs them:

```sh
cd fuzz/replay
RUSTFLAGS="-C target-feature=+simd128" cargo build --release --target wasm32-wasip1
python3 pack.py CORPUS_DIR... > archive.bin
node ../../tools/ci/wasi-run.mjs \
  "$CARGO_TARGET_DIR"/wasm32-wasip1/release/nc-fuzz-replay.wasm CODEC < archive.bin
```

Redirect a file rather than piping: node's WASI stdin reports `EAGAIN`
on a pipe that is not yet full.

A panic traps the module; the last `input N` line on stderr names the
input (`pack.py` prints the index-to-path map).

Campaign results: `docs/results/fuzzing.md`; working log:
`docs/handoff/astra-fuzz.md`.
