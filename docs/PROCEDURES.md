# Procedures

How to do the recurring jobs on this project. Any agent taking over work
should read this, `CLAUDE.md` (rules), `docs/STATUS.md` (where things stand),
and the handoff note for its area in `docs/handoff/`.

## Machines and paths

| What | Where |
|---|---|
| Repo | `/home/mark/stuff/cribbinsb/nanocodec` (branch `phase0-harness`) |
| Data root | `/home/mark/nanocodec-data` (clips, work, results, targets, anchors) |
| Anchor tools | `~/nanocodec-data/anchors/<arch>/bin` (built by `tools/anchors/build_anchors.sh`) |
| Results DB | `~/nanocodec-data/results/results.sqlite` |
| Clip sets | `~/nanocodec-data/clips/{quick,main,long,quick360,hires}.json` |
| Jetson | `ssh mark@192.168.1.35`; repo copy `/home/mark/nanocodec-tools/src/nanocodec`; same data layout. Always `cd` explicitly; never disturb other processes (port 8077 service). |
| Rust | `~/.cargo/bin` on both machines (not on PATH by default) |

## Rules for agents working in parallel

- **Builds:** use your own `CARGO_TARGET_DIR=~/nanocodec-data/targets/<area>`, and point the harness at it with `NC_NANOCODEC_BIN=.../release`. Never measure the shared `target/release`.
- **Commits:**
  - commit from your own worktree (`~/nanocodec-data/worktrees/<area>`), or with a private `GIT_INDEX_FILE`;
  - never `git add` in the shared index;
  - one logical change per commit, with the attribution lines.
- **The main checkout** (`/home/mark/stuff/cribbinsb/nanocodec`) is a read-only mirror of HEAD, refreshed by the coordinator. Agents never edit, stage or reset it; they work in their own worktrees and land commits with `git update-ref`.
- **Load:** one sweep or heavy job at a time per agent, at most 8 workers.
- **Timing:** only on a quiet machine. Check `uptime` and others' encoder processes first; otherwise use callgrind instruction counts.
- **Disk:**
  - the work directory has a 100 GiB budget (enforced) and 200 GiB must stay free;
  - delete YUVs and scratch as you go;
  - symlink clips, never copy them;
  - never write to `/mldata`.
- **Handoff:** before stopping (or near your turn limit), commit and update `docs/handoff/<area>.md`: state, numbers, next steps, gotchas.

## Build and check

```sh
export PATH=$HOME/.cargo/bin:$PATH
cargo build --release                      # or with CARGO_TARGET_DIR=...
tools/ci/check.sh                          # fmt, clippy -D warnings (x86/aarch64/wasm32), tests, checkasm, layering
tools/ci/nanocodec_conformance.sh          # all codecs: bit-exact vs JM/HM/aomdec/dav1d/ffmpeg
```

## Measure compression (BD-rate)

- **Harness:** run from `eval/`.

  ```sh
  python3 -m nceval sweep  --clipset ~/nanocodec-data/clips/quick.json \
      --encoders nanocodec-av1,svtav1-m12,openh264-baseline \
      --intra-period-seconds 10 --temporal-layers 1 --workers 8
  python3 -m nceval report --clipset ~/nanocodec-data/clips/quick.json \
      --intra-period-seconds 10 --temporal-layers 1 \
      --anchor openh264-baseline --metric psnr_yuv,vmaf_neg,xpsnr_y
  ```

  - Every stream passes the two-decoder conformance gate before any metric is stored.
  - Results are fingerprinted (encoder binary/flags + clip), so reruns skip what is current.
- **Reference anchors:** `python3 -m nceval reference` (config `eval/configs/reference.json`).
- **Fast check (about 5 min, no harness):** `python3 -I tools/dev/fastbd.py <codec> <anchor> <binary> [ENV=VAL ...]` (e.g. `av1 svtav1-m12 ...`). PSNR-YUV BD-rate from our verified reconstruction against the anchor points already in the DB.
- **Headline anchors:** openh264-baseline (the target bar), openh264-high, and svtav1-m12 (the primary guide; we aim for parity).

## Measure speed

- **Instruction counts (load-independent, preferred):**

  ```sh
  valgrind --tool=callgrind --callgrind-out-file=cg.out <binary> encode --codec h264 \
      --input ~/nanocodec-data/clips/quick/crowd_mot17_09.yuv --width 1280 --height 720 \
      --fps 30 --qp 36 --frames 20 --intra-period 300 --output o.264
  callgrind_annotate --inclusive=yes cg.out | head -40
  ```

  - openh264-baseline on the same command (via `openh264-harness`, `--complexity medium --cabac 0 --background-detection 1`, other features 0) is **44.3M instructions/frame**.
- **Wall/CPU time:**
  - `python3 -m nceval speed --clip <clip> --encoders ... --core 6 --runs 5` on the PC;
  - the same on the Jetson with `--core 3` from its repo copy, with `NC_DATA_ROOT=/home/mark/nanocodec-data`;
  - quiet machine only.

## Kernels

- **Every SIMD kernel has a scalar reference.** `cargo run --release -p nc-checkasm` checks bit-exactness; `-- --bench` gives timings.
- **Comparison with SVT-AV1's own kernels and assembly:** `tools/bench-svt/` (`run.sh`, `ASM.md`).
- **Conventions:** see `docs/ARCHITECTURE.md`.

## Clips

- **Extraction:** `eval/clipset/extract.py`. It enforces the 50%-of-source-bitrate rule and the scene-cut guard; list known cuts to split clips at them.
- **Inventory:** `~/nanocodec-data/inventory/`.
- **Synthetic noise:** `eval/clipset/add_noise.py`.
