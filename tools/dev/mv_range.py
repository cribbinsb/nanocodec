#!/usr/bin/env python3
"""How far the analysis motion search needs to reach: today's search, the candidates known
before any search, and an exhaustive whole-sample oracle, per 16x16 block and 64x64
superblock of the active dev set (dev-A). Evidence for the analysis redesign; it decides nothing.

    python3 tools/dev/mv_range.py record --binary BIN --out DIR [--clips NAMES] \\
        [--clip-dir DIR] [--codec h264] [--preset medium] [--rung 800] [--frames 30] \\
        [--workers N]
    python3 tools/dev/mv_range.py oracle DIR --clip-dir DIR [--every 4] [--device cuda]
    python3 tools/dev/mv_range.py report DIR [--json OUT]
    python3 tools/dev/mv_range.py gate DIR [DIR ...] [--loss-budget 0.001] [--seed S]
    python3 tools/dev/mv_range.py copy DIR [DIR ...] [--seed S]
    python3 tools/dev/mv_range.py backfill DIR --skip-records DIR --clip-dir DIR --out DIR

Why (owner, 2026-12-03): "please have your 'offline model' collect stats on required MV search
range; the bigger picture will be to improve the analysis code".

A dataset directory holds `records/`, `recon/` and `oracle/` (`/mldata/nanocodec-datasets/
mv-oracle-*`, nceval.datasets). `record` codes each clip once (H.264 at `--preset`, the benchmark's CBR command at the rung's
ladder rate, the preset's layers; the analysis is the shared engine's, so one codec stands for
all) with `--recon` and the label dump, and keeps per clip: the reconstruction (zstd), and per
macroblock of every inter frame the analysis' results (`sb/analysis_search`: the analysis
superblock's search path, the quarter-level window's centre, the quarter-level and HME vectors,
the camera model's vector; `sb/gated_per_sample`; the 16x16 field's vector and SAD,
`leaf/static_analysis_*`) and the coded vector, with each frame's temporal layer and reference
distance. Raw dumps are deleted.

Each record also keeps the candidate normalisers of a zero-vector gate (what a block's change
is measured against): per frame the quantizer, its sample step, lambda and the noise sigma
the encoder used, and per
16x16 luma block of every frame the coding error of its reconstruction against its source
(`mb_coded_sse`; a block's reference carries the row of its reference frame,
`frame_index - frame_reference_distance`) and the source's spatial variance (`mb_variance`,
sum of squared deviations from the block mean). They are computed from the clip and the
reconstruction already at hand; the encode is the preset's own. `--codec` picks the codec
whose reconstruction (and coded vectors) is recorded: the analysis is shared, the references
it searches are each codec's own. Per 16x16 block of every frame the record also holds what
the encode coded there (`mb_coded_copy`: a zero-vector copy of the primary reference with no
residual; `mb_coded_mv`, `mb_coded_residual`, `mb_coded_min_log2`, `mb_coded_bits`), its luma
SAD at the zero vector against its reference's reconstruction (`mb_zero_sad`) and the reuse
term's refinement state (`mb_reuse`, the label dump's cell table averaged). `--no-recon` keeps
no reconstruction (records only: the oracle cannot run on such a set).

`oracle` (on a GPU) searches every `--every`-th inter frame exhaustively over whole samples,
+-128 x +-64 luma per frame of reference distance, against the reference's reconstruction (what
the analysis searches against), and keeps per 16x16 block: the best vector and SAD; the SAD at
each free candidate (zero, last frame's 16x16 vector scaled to this distance, the camera model,
the left, top and top-right neighbours' vectors and their median, and today's vector); and the
best SAD within radius r (0, 1, 2, 4, 8, 16, 32, 64, 128, the larger of the two directions)
around each candidate. Per 64x64 superblock: the best vector and SAD, and the SAD at zero and
at today's HME vector. A window is cut at the window's edge, never past it.

`backfill` gives a dataset recorded before the normaliser columns (mv-oracle-2026-12-03, H.264
medium rung 800) those columns in a new directory, without coding again: each block's coded
SSE and variance from its reconstruction and the clip, and each frame's step and λ from the
H.264 skip records of the same build, rung and frames (the frame's area-weighted mean QP; the
H.264 step 0.625 x 2^(QP/6)); the noise sigma is not known there (NaN). The oracle is linked.

`report` tabulates them, pooled and per content class. `gate` reads one or more datasets
(rungs, codecs) and judges the static / zero-vector gate's candidate forms as classifiers
against the oracle (`nceval.gate_forms`: one threshold fitted on half the pool's families,
reported on the other half by rung, codec and content class).
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import time
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "eval"))
sys.path.insert(0, str(REPO / "tools" / "bench"))
sys.path.insert(0, str(REPO / "tools" / "dev"))
from nceval import fairness, rate_ladder, tempdirs  # noqa: E402
import fit_gate  # noqa: E402  (the pool, the clip copies, the dump's tables)
from plan import KEY_INTERVAL  # noqa: E402

#: A dataset's parts (nceval.datasets; its README.md says what made them).
RECORDS, RECON, ORACLE = "records", "recon", "oracle"
#: Macroblock side, luma samples; the analysis superblock's.
MB, SB = 16, 64
#: Vector units of a coded H.264 vector per luma sample.
QUARTER = 4
#: The oracle's half-window per frame of reference distance, luma samples.
ORACLE_X, ORACLE_Y = 128, 64
#: Radii of the windows around each candidate (the larger of the two directions).
RADII = (0, 1, 2, 4, 8, 16, 32, 64, 128)
#: Samples of one batch of the search's difference tensor (int32): about 1.6 GiB with its
#: block sums, so the oracle stays inside GPU_MEMORY on the shared GPU.
BATCH_SAMPLES = 400_000_000
#: The share of the GPU's memory the oracle may hold (the GPU is shared: the screens'
#: scorer needs 8 GiB of 32, other projects use it too).
GPU_MEMORY = 0.35
#: The free candidates, in the oracle's column order.
CANDIDATES = ("zero", "colocated", "camera", "left", "top", "top_right", "median", "today")
#: `sb/analysis_search` columns.
PATH, SEED, QX, QY, HX, HY, CX, CY = range(8)
#: `nc_analysis::motion::SbSearch` as recorded.
PATHS = ("static", "one position", "window at zero", "hierarchical")
#: Today's reach around the window's centre (luma samples): the quarter level's window
#: (+-16 x +-4 quarter samples), the half level's (+-4 x +-1 half samples) and the full-pel
#: window (x -4..3, y -1..1) (`nc_analysis::motion`).
HME_REACH = (16 * 4 + 4 * 2 + 4, 4 * 4 + 1 * 2 + 1)
WINDOW_REACH = (4, 1)
#: An inter frame's `leaf/mode`.
MODE_INTER = 1
#: `static_analysis_best_sad` where the field has no block.
NO_SAD = np.iinfo(np.uint32).max


# --- record ---------------------------------------------------------------------------------

def table(dump: Path, name: str, columns: tuple[str, ...]) -> dict[str, np.ndarray]:
    """`columns` of a dump's table; a column the build does not write (an older binary:
    `sb/skip_vector` before 2026-12-03 18:30) is left out."""
    return {c: np.load(dump / name / f"{c}.npy") for c in columns
            if (dump / name / f"{c}.npy").exists()}


#: IVF file and frame header sizes (AV1 streams).
IVF_HEADER, IVF_FRAME_HEADER = 32, 12
#: H.264 NAL unit types of a coded slice (non-IDR, IDR), Rec. ITU-T H.264 Table 7-1.
H264_SLICES = (1, 5)


def stream_frame_bytes(data: bytes) -> np.ndarray:
    """Bytes of each coded frame of a stream, in coding order: IVF frame headers (AV1), or an
    H.264 Annex B stream split before each slice whose first_mb_in_slice is 0 (one slice a
    frame; a parameter set or SEI counts with the frame after it)."""
    if data[:4] == b"DKIF":
        sizes, pos = [], IVF_HEADER
        while pos + IVF_FRAME_HEADER <= len(data):
            size = int.from_bytes(data[pos:pos + 4], "little")
            sizes.append(size)
            pos += IVF_FRAME_HEADER + size
        return np.array(sizes, np.int64)
    starts, pos = [], data.find(b"\0\0\1")
    while pos >= 0:
        starts.append(pos + 3)
        pos = data.find(b"\0\0\1", pos + 3)
    # A frame begins at its first slice, or at the non-slice units just before it.
    begins, pending = [], None
    for start in starts:
        header = data[start] & 0x1F
        if header in H264_SLICES and data[start + 1] & 0x80:  # ue(v) 0: first_mb_in_slice 0
            begins.append(start if pending is None else pending)
            pending = None
        elif header not in H264_SLICES and pending is None:
            pending = start
    edges = [0, *begins[1:], len(data)]
    return np.diff(np.array(edges, np.int64))


def block_stats(source: np.ndarray, recon: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Per 16x16 block of luma frames `source` and `recon` ([frames, h, w] uint8): the
    reconstruction's squared error against the source and the source's sum of squared
    deviations from its block mean, each [frames, h // 16, w // 16] uint32 (a partial block at
    the right or bottom edge is left out, as the oracle's grid leaves it)."""
    frames, h, w = source.shape
    rows, cols = h // MB, w // MB
    sse = np.zeros((frames, rows, cols), np.uint32)
    variance = np.zeros((frames, rows, cols), np.uint32)
    # A frame at a time: the int64 blocks of a whole clip would hold gigabytes per worker.
    for f in range(frames):
        src = source[f, :rows * MB, :cols * MB].astype(np.int64).reshape(rows, MB, cols, MB)
        rec = recon[f, :rows * MB, :cols * MB].astype(np.int64).reshape(rows, MB, cols, MB)
        sse[f] = ((src - rec) ** 2).sum(axis=(1, 3))
        total, squares = src.sum(axis=(1, 3)), (src * src).sum(axis=(1, 3))
        variance[f] = squares - (total * total) // (MB * MB)
    return sse, variance


#: Leaf modes of a copy from the primary reference (labels.rs `MODE_INTER`, `MODE_STATIC_SKIP`).
MODE_INTER, MODE_STATIC_SKIP = 1, 4


def zero_sads(source: np.ndarray, recon: np.ndarray, reference: np.ndarray) -> np.ndarray:
    """Per 16x16 block of each frame f, the luma SAD at the zero vector against the
    reconstruction of frame `reference[f]` ([frames] indices; -1: none, SAD 0)."""
    frames, h, w = source.shape
    rows, cols = h // MB, w // MB
    out = np.zeros((frames, rows, cols), np.uint32)
    for f, r in enumerate(reference):
        if r < 0:
            continue
        diff = np.abs(source[f, :rows * MB, :cols * MB].astype(np.int32)
                      - recon[r, :rows * MB, :cols * MB].astype(np.int32))
        out[f] = diff.reshape(rows, MB, cols, MB).sum(axis=(1, 3))
    return out


def coded_grid(leaf: dict, frames: int, rows: int, cols: int) -> dict[str, np.ndarray]:
    """What the encode coded at each 16x16 block of each frame, from the leaf table:
    `copy` every leaf over it a zero-vector copy of the primary reference with no residual,
    `mv` the vector (quarter samples) of the leaf at its top-left sample, `residual` some
    leaf over it coded a residual, `min_log2` its smallest leaf side, `bits` the leaves'
    coded bits where the static trial recorded them (NaN elsewhere, shared by area)."""
    copy = np.ones((frames, rows, cols), bool)
    residual = np.zeros((frames, rows, cols), bool)
    mv = np.zeros((frames, rows, cols, 2), np.int16)
    min_log2 = np.full((frames, rows, cols), 255, np.uint8)
    bits = np.full((frames, rows, cols), np.nan, np.float32)
    columns = zip(leaf["frame"], leaf["x"], leaf["y"], leaf["log2"], leaf["mode"],
                  leaf["skip"], leaf["mv"], leaf["static_coded_bits"])
    for f, x, y, log2, mode, skip, vector, leaf_bits in columns:
        f, x, y = int(f), int(x), int(y)
        if f >= frames:
            continue
        w, h = 1 << int(log2[0]), 1 << int(log2[1])
        r0, c0 = y // MB, x // MB
        r1, c1 = min(rows, (y + h + MB - 1) // MB), min(cols, (x + w + MB - 1) // MB)
        if r0 >= rows or c0 >= cols:
            continue
        cells = (f, slice(r0, r1), slice(c0, c1))
        is_copy = (int(mode) == MODE_STATIC_SKIP
                   or (int(mode) == MODE_INTER and bool(skip) and not vector.any()))
        copy[cells] &= is_copy
        residual[cells] |= not (bool(skip) or int(mode) == MODE_STATIC_SKIP)
        min_log2[cells] = np.minimum(min_log2[cells], min(int(log2[0]), int(log2[1])))
        if x % MB == 0 and y % MB == 0:
            mv[f, r0, c0] = vector
            if w >= MB and h >= MB:
                mv[cells] = vector
        if np.isfinite(leaf_bits):
            share = float(leaf_bits) * MB * MB / (w * h) if w * h >= MB * MB else float(leaf_bits)
            block = bits[cells]
            bits[cells] = np.where(np.isnan(block), share, block + share)
    return {"copy": copy, "mv": mv, "residual": residual, "min_log2": min_log2, "bits": bits}


def cell_grid(cell: dict, frames: int, rows: int, cols: int) -> np.ndarray:
    """The reuse term's per-8x8 state (`cell/reuse`: error, age, owed error, last coded error
    and step, finest step held, flags, offset) averaged over each 16x16 block, NaN where no
    cell was recorded."""
    out = np.full((frames, rows, cols, 8), np.nan, np.float32)
    total = np.zeros((frames, rows, cols, 8), np.float64)
    count = np.zeros((frames, rows, cols, 1), np.float64)
    f, r, c = cell["frame"].astype(int), cell["y"].astype(int) // MB, cell["x"].astype(int) // MB
    keep = (f < frames) & (r < rows) & (c < cols)
    np.add.at(total, (f[keep], r[keep], c[keep]), np.nan_to_num(cell["reuse"][keep]))
    np.add.at(count, (f[keep], r[keep], c[keep]), 1.0)
    np.divide(total, count, out=out, where=count > 0, casting="unsafe")
    return out


def record_one(a, clip: dict, scratch: Path) -> str:
    """Code one clip with the reconstruction and the dump; keep the compact record."""
    name = clip["name"]
    target = a.out / RECORDS / f"{name}.npz"
    if target.exists():
        return f"{name}: kept"
    work = scratch / name
    work.mkdir()
    yuv = work / "clip.yuv"
    frames = min(a.frames, clip.get("frames_available") or a.frames)
    w, h = clip["width"], clip["height"]
    fit_gate.write_frames(a.clip_dir / f"{name}.yuv.zst", yuv, w * h * 3 // 2 * frames)
    num, den = rate_ladder.frame_rate(clip["fps"])
    kbps = rate_ladder.scaled_kbps(a.rung, w, h, clip["fps"])
    argv = fairness.command(f"nanocodec-{a.codec}@{a.preset}", "cbr", {
        "BIN": str(a.binary.parent), "INPUT": str(yuv), "OUTPUT": str(work / "out.bin"),
        "W": w, "H": h, "FPS_NUM": num, "FPS_DEN": den, "N": frames, "KEYINT": KEY_INTERVAL,
        "KBPS": kbps, "CFG": ""})
    argv[0] = str(a.binary)
    for p in a.param:
        argv += ["--param", p]
    dump = work / "dump"
    argv += ["--recon", str(work / "recon.yuv"), "--label-dump", str(dump),
             "--label-tables", "frame,sb,leaf,cell", "--label-static-trials", "--label-cells"]
    done = subprocess.run(argv, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if done.returncode != 0:
        shutil.rmtree(work)
        return f"{name}: FAILED: {done.stderr[-300:]}"
    frame = table(dump, "frame", ("index", "key", "temporal_layer", "reference_distance",
                                  "quantizer", "step", "lambda", "noise_sigma", "rate"))
    sb = table(dump, "sb", ("frame", "x", "y", "analysis_search", "gated_per_sample", "zero_sad",
                            "skip_vector"))
    leaf = table(dump, "leaf", ("frame", "x", "y", "log2", "mode", "mv", "skip",
                                "has_static_trial", "static_analysis_mv",
                                "static_analysis_best_sad", "static_skip_mv", "static_coded_bits"))
    rows, cols = h // MB, w // MB
    coded = coded_grid(leaf, frames, rows, cols)
    # No cell table where no frame recorded one (the term off): all NaN.
    cell = table(dump, "cell", ("frame", "x", "y", "reuse")) if (dump / "cell").exists() \
        else {"frame": np.zeros(0), "x": np.zeros(0), "y": np.zeros(0), "reuse": np.zeros((0, 8))}
    cells = cell_grid(cell, frames, rows, cols)
    leaf = {k: v for k, v in leaf.items() if k != "static_coded_bits"}
    # One row a macroblock: the leaf at its top-left sample.
    at_mb = (leaf["x"] % MB == 0) & (leaf["y"] % MB == 0)
    leaf = {k: v[at_mb] for k, v in leaf.items()}
    source, reconstruction = read_luma(yuv, w, h, frames), read_luma(work / "recon.yuv", w, h,
                                                                       frames)
    coded_sse, variance = block_stats(source, reconstruction)
    distance = np.zeros(frames, np.int64)
    distance[frame["index"].astype(int)] = frame["reference_distance"]
    reference = np.where(distance > 0, np.arange(frames) - distance, -1)
    zero_sad = zero_sads(source, reconstruction, reference)
    del source, reconstruction
    frame_bytes = stream_frame_bytes((work / "out.bin").read_bytes())
    recon = work / "recon.yuv.zst"
    if a.keep_recon:
        subprocess.run(["zstd", "-q", "-3", "-T1", str(work / "recon.yuv"), "-o", str(recon)],
                       check=True)
    np.savez_compressed(
        target, clip=name, content_class=clip.get("content_class", ""), width=w, height=h,
        frames=frames, kbps=kbps, preset=a.preset, codec=a.codec, rung=a.rung,
        params=" ".join(a.param), mb_coded_sse=coded_sse, mb_variance=variance,
        mb_zero_sad=zero_sad, mb_reuse=cells, frame_bytes=frame_bytes,
        **{f"mb_coded_{k}": v for k, v in coded.items()},
        **{f"frame_{k}": v for k, v in frame.items()},
        **{f"sb_{k}": v for k, v in sb.items()},
        **{f"leaf_{k}": v for k, v in leaf.items()})
    if a.keep_recon:
        shutil.move(str(recon), a.out / RECON / f"{name}.recon.yuv.zst")
    shutil.rmtree(work)
    return f"{name}: {frames} frames"


def record(a) -> None:
    for part in (RECORDS, RECON):
        (a.out / part).mkdir(parents=True, exist_ok=True)
    # A machine without the pool's sources (the build box) takes the entries made here.
    clips = json.loads(a.clip_set.read_text())["clips"] if a.clip_set \
        else fit_gate.clip_entries(a.clips)
    if a.clip_set and a.clips:
        clips = [c for c in clips if c["name"] in a.clips]
    print(f"plan: {len(clips)} encodes, {a.workers} at once", flush=True)
    with tempdirs.temp_dir("mv-range") as scratch:
        with ThreadPoolExecutor(a.workers) as pool:
            for line in pool.map(lambda c: record_one(a, c, Path(scratch)), clips):
                print(line, flush=True)


# --- oracle ---------------------------------------------------------------------------------

def read_luma(path: Path, w: int, h: int, frames: int) -> np.ndarray:
    """Luma of the first `frames` frames of raw I420 file `path`, [frames, h, w] uint8."""
    size = w * h * 3 // 2
    raw = np.fromfile(path, dtype=np.uint8, count=size * frames)
    return raw.reshape(frames, size)[:, :w * h].reshape(frames, h, w)


def read_frames(path: Path, w: int, h: int, frames: int) -> np.ndarray:
    """Luma of the first `frames` frames of a zstd raw I420 file, [frames, h, w] uint8."""
    raw = subprocess.run(["zstd", "-dcq", str(path)], capture_output=True, check=True).stdout
    size = w * h * 3 // 2
    data = np.frombuffer(raw[:size * frames], np.uint8).reshape(-1, size)
    return data[:, :w * h].reshape(-1, h, w)


def median3(a: np.ndarray, b: np.ndarray, c: np.ndarray) -> np.ndarray:
    return np.maximum(np.minimum(a, b), np.minimum(np.maximum(a, b), c))


def field(rec: dict, frame: int, cols: int, rows: int, key: str) -> np.ndarray:
    """A per-macroblock column of `frame` as a [rows, cols, ...] grid (zero where absent)."""
    at = rec["leaf_frame"] == frame
    values = rec[key][at]
    out = np.zeros((rows, cols, *values.shape[1:]), values.dtype)
    x, y = rec["leaf_x"][at] // MB, rec["leaf_y"][at] // MB
    keep = (x < cols) & (y < rows)
    out[y[keep], x[keep]] = values[keep]
    return out


def sb_grid(rec: dict, frame: int, cols: int, rows: int) -> np.ndarray:
    """`sb/analysis_search` of `frame` per macroblock, [rows, cols, 8]."""
    at = rec["sb_frame"] == frame
    out = np.full((rows, cols, 8), -1, np.int16)
    x, y = rec["sb_x"][at] // MB, rec["sb_y"][at] // MB
    keep = (x < cols) & (y < rows)
    out[y[keep], x[keep]] = rec["sb_analysis_search"][at][keep]
    return out


def candidates(rec: dict, frame: int, previous: int | None, distance: int, prev_distance: int,
               cols: int, rows: int) -> np.ndarray:
    """The free candidates of every macroblock of `frame`, [rows, cols, K, 2] whole samples."""
    today = field(rec, frame, cols, rows, "leaf_static_analysis_mv").astype(np.int32) // QUARTER
    out = np.zeros((rows, cols, len(CANDIDATES), 2), np.int32)
    if previous is not None:
        last = field(rec, previous, cols, rows, "leaf_static_analysis_mv").astype(np.float64)
        out[:, :, 1] = np.rint(last / QUARTER * distance / max(prev_distance, 1))
        out[:, :, 2] = sb_grid(rec, previous, cols, rows)[:, :, [CX, CY]]
    left, top, right = np.zeros_like(today), np.zeros_like(today), np.zeros_like(today)
    left[:, 1:] = today[:, :-1]
    top[1:] = today[:-1]
    right[1:, :-1] = today[:-1, 1:]
    out[:, :, 3], out[:, :, 4], out[:, :, 5] = left, top, right
    out[:, :, 6] = median3(left, top, right)
    out[:, :, 7] = today
    return out


def search(src, ref, cands, distance: int, torch) -> dict[str, np.ndarray]:
    """The exhaustive whole-sample search of one frame on the GPU (`src`, `ref`: [H, W] int16
    tensors, multiples of 16): per macroblock the best vector and SAD, and per candidate the
    best SAD within each radius; per superblock the best vector and SAD."""
    dev = src.device
    h, w = src.shape
    rx, ry = ORACLE_X * distance, ORACLE_Y * distance
    pad = torch.nn.functional.pad(ref[None, None].float(), (rx, rx, ry, ry), mode="replicate")
    pad = pad[0, 0].to(torch.int16)
    rows, cols = h // MB, w // MB
    big = torch.iinfo(torch.int32).max
    best = torch.full((rows, cols), big, dtype=torch.int32, device=dev)
    best_mv = torch.zeros((rows, cols, 2), dtype=torch.int32, device=dev)
    k = cands.shape[2]
    radii = torch.tensor(RADII, device=dev)
    within = torch.full((rows, cols, k, len(RADII)), big, dtype=torch.int32, device=dev)
    sb_rows, sb_cols = h // SB, w // SB
    sb_best = torch.full((sb_rows, sb_cols), big, dtype=torch.int64, device=dev)
    sb_mv = torch.zeros((sb_rows, sb_cols, 2), dtype=torch.int32, device=dev)
    cand = torch.as_tensor(cands, device=dev)
    all_dxs = torch.arange(-rx, rx + 1, device=dev)
    # Positions a batch: the difference tensor [h, chunk, w] stays within BATCH_SAMPLES.
    chunk = max(1, BATCH_SAMPLES // (h * w))
    for dy, first in ((dy, first) for dy in range(-ry, ry + 1)
                      for first in range(0, all_dxs.numel(), chunk)):
        dxs = all_dxs[first:first + chunk]
        band = pad[ry + dy:ry + dy + h]                        # [h, w + 2 rx]
        windows = band.unfold(1, w, 1)[:, first:first + chunk]  # [h, n, w]
        diff = (src[:, None, :] - windows).abs().to(torch.int32)
        sads = diff.reshape(rows, MB, -1, cols, MB).sum(dim=(1, 4))   # [rows, n, cols]
        del diff
        sads = sads.permute(0, 2, 1)                            # [rows, cols, n]
        low, at = sads.min(dim=2)
        better = low < best
        best = torch.where(better, low, best)
        best_mv[..., 0] = torch.where(better, dxs[at], best_mv[..., 0])
        best_mv[..., 1] = torch.where(better, torch.full_like(at, dy), best_mv[..., 1])
        # Each candidate's windows: the larger of the two distances, bucketed by radius.
        far = torch.maximum((dxs[None, None, None, :] - cand[..., 0:1]).abs(),
                            (dy - cand[..., 1:2]).abs())        # [rows, cols, k, nx]
        bucket = torch.searchsorted(radii, far.contiguous())
        for b in range(len(RADII)):
            values = torch.where(bucket == b, sads[:, :, None, :], big).amin(dim=3)
            within[..., b] = torch.minimum(within[..., b], values)
        sb = sads[:sb_rows * 4, :sb_cols * 4].reshape(sb_rows, 4, sb_cols, 4, -1)
        sb = sb.sum(dim=(1, 3), dtype=torch.int64)
        low, at = sb.min(dim=2)
        better = low < sb_best
        sb_best = torch.where(better, low, sb_best)
        sb_mv[..., 0] = torch.where(better, dxs[at].to(torch.int32), sb_mv[..., 0])
        sb_mv[..., 1] = torch.where(better, torch.full_like(at, dy, dtype=torch.int32),
                                    sb_mv[..., 1])
    # A window of radius r holds every smaller one's positions.
    within = torch.cummin(within, dim=3).values
    return {"best": best.cpu().numpy(), "best_mv": best_mv.cpu().numpy(),
            "within": within.cpu().numpy(), "sb_best": sb_best.cpu().numpy(),
            "sb_mv": sb_mv.cpu().numpy()}


#: R4's block sizes (luma side) and the 16x16 candidates each takes (`CANDIDATES` indices):
#: 8x8 and 32x32 take zero, co-located and the median of the 16x16 holding (or starting) them;
#: 64x64 every free candidate of its top-left 16x16.
SIZE_CANDIDATES = {8: (0, 1, 6), 32: (0, 1, 6), 64: (0, 1, 2, 3, 4, 5, 6)}


def size_candidates(cands16: np.ndarray, size: int) -> np.ndarray:
    """[rows, cols, k, 2] candidates of the `size` grid from the 16x16 grid's."""
    picked = cands16[:, :, list(SIZE_CANDIDATES[size])]
    if size < MB:
        return np.repeat(np.repeat(picked, MB // size, axis=0), MB // size, axis=1)
    step = size // MB
    return picked[::step, ::step]


def search_sizes(src, ref, cands: dict[int, np.ndarray], distance: int,
                 torch) -> dict[int, dict[str, np.ndarray]]:
    """`search` at several block sizes in one sweep of the window: per size its best vector
    and SAD and each candidate's best SAD within each radius (`cands[size]`)."""
    dev = src.device
    h, w = src.shape
    rx, ry = ORACLE_X * distance, ORACLE_Y * distance
    pad = torch.nn.functional.pad(ref[None, None].float(), (rx, rx, ry, ry), mode="replicate")
    pad = pad[0, 0].to(torch.int16)
    big = torch.iinfo(torch.int64).max
    radii = torch.tensor(RADII, device=dev)
    state = {}
    for size, c in cands.items():
        rows, cols = h // size, w // size
        k = c.shape[2]
        state[size] = {"best": torch.full((rows, cols), big, dtype=torch.int64, device=dev),
                       "best_mv": torch.zeros((rows, cols, 2), dtype=torch.int32, device=dev),
                       "within": torch.full((rows, cols, k, len(RADII)), big,
                                            dtype=torch.int64, device=dev),
                       "cand": torch.as_tensor(c[:rows, :cols], device=dev)}
    all_dxs = torch.arange(-rx, rx + 1, device=dev)
    chunk = max(1, BATCH_SAMPLES // (h * w))
    fine = min(cands)
    for dy, first in ((dy, first) for dy in range(-ry, ry + 1)
                      for first in range(0, all_dxs.numel(), chunk)):
        dxs = all_dxs[first:first + chunk]
        band = pad[ry + dy:ry + dy + h]
        windows = band.unfold(1, w, 1)[:, first:first + chunk]
        diff = (src[:, None, :] - windows).abs().to(torch.int32)
        base = diff.reshape(h // fine, fine, -1, w // fine, fine).sum(dim=(1, 4),
                                                                      dtype=torch.int64)
        del diff
        base = base.permute(0, 2, 1)                            # [rows, cols, n]
        for size, st in state.items():
            f = size // fine
            rows, cols = h // size, w // size
            sads = base[:rows * f, :cols * f].reshape(rows, f, cols, f, -1).sum(dim=(1, 3))
            low, at = sads.min(dim=2)
            better = low < st["best"]
            st["best"] = torch.where(better, low, st["best"])
            st["best_mv"][..., 0] = torch.where(better, dxs[at].to(torch.int32),
                                                st["best_mv"][..., 0])
            st["best_mv"][..., 1] = torch.where(better, torch.full_like(at, dy, dtype=torch.int32),
                                                st["best_mv"][..., 1])
            cand = st["cand"]
            far = torch.maximum((dxs[None, None, None, :] - cand[..., 0:1]).abs(),
                                (dy - cand[..., 1:2]).abs())
            bucket = torch.searchsorted(radii, far.contiguous())
            for b in range(len(RADII)):
                values = torch.where(bucket == b, sads[:, :, None, :], big).amin(dim=3)
                st["within"][..., b] = torch.minimum(st["within"][..., b], values)
    return {size: {"best": st["best"].cpu().numpy(), "best_mv": st["best_mv"].cpu().numpy(),
                   "within": torch.cummin(st["within"], dim=3).values.cpu().numpy(),
                   "candidates": st["cand"].cpu().numpy()}
            for size, st in state.items()}


def sad_at(src: np.ndarray, ref: np.ndarray, x: int, y: int, side: int, mv) -> int:
    """SAD of the `side` block at (x, y) against `ref` displaced by `mv` (edges replicated)."""
    h, w = ref.shape
    ys = np.clip(np.arange(y, y + side) + int(mv[1]), 0, h - 1)
    xs = np.clip(np.arange(x, x + side) + int(mv[0]), 0, w - 1)
    block = ref[np.ix_(ys, xs)].astype(np.int32)
    return int(np.abs(src[y:y + side, x:x + side].astype(np.int32) - block).sum())


def oracle_one(path: Path, a, torch) -> str:
    rec = dict(np.load(path, allow_pickle=True))
    name = str(rec["clip"])
    target = path.parent.parent / (f"{ORACLE}-sizes" if a.sizes else ORACLE) / f"{name}.oracle.npz"
    if target.exists():
        return f"{name}: kept"
    w, h, frames = int(rec["width"]), int(rec["height"]), int(rec["frames"])
    source = read_frames(a.clip_dir / f"{name}.yuv.zst", w, h, frames)
    recon = read_frames(path.parent.parent / RECON / f"{name}.recon.yuv.zst", w, h, frames)
    h16, w16 = h // MB * MB, w // MB * MB
    rows, cols = h16 // MB, w16 // MB
    index, key = rec["frame_index"], rec["frame_key"].astype(bool)
    distance = rec["frame_reference_distance"]
    inter = [i for i in range(index.size) if not key[i] and distance[i] > 0]
    out: dict[str, list] = {}
    previous = None
    for n, i in enumerate(inter):
        frame, d = int(index[i]), int(distance[i])
        if n % a.every == a.every - 1:
            cands = candidates(rec, frame, previous[0] if previous else None, d,
                               previous[1] if previous else 1, cols, rows)
            src = torch.as_tensor(source[frame, :h16, :w16].astype(np.int16), device=a.device)
            ref = torch.as_tensor(recon[frame - d, :h16, :w16].astype(np.int16), device=a.device)
            if a.sizes:
                sized = search_sizes(src, ref, {size: size_candidates(cands, size)
                                                for size in a.sizes}, d, torch)
                line = {"frame": frame, "distance": d}
                for size, got in sized.items():
                    line.update({f"s{size}_{k}": v for k, v in got.items()})
                for k, v in line.items():
                    out.setdefault(k, []).append(v)
                previous = (frame, d)
                continue
            found = search(src, ref, cands, d, torch)
            sbs = sb_grid(rec, frame, cols, rows)
            today_sad = field(rec, frame, cols, rows, "leaf_static_analysis_best_sad")
            coded = field(rec, frame, cols, rows, "leaf_mv")
            mode = field(rec, frame, cols, rows, "leaf_mode")
            hme_sad = np.array([[sad_at(source[frame], recon[frame - d], sx * SB, sy * SB, SB,
                                        sbs[sy * 4, sx * 4, [HX, HY]])
                                 for sx in range(w16 // SB)] for sy in range(h16 // SB)])
            line = {"frame": np.full((rows, cols), frame), "distance": np.full((rows, cols), d),
                    "layer": np.full((rows, cols), int(rec["frame_temporal_layer"][i])),
                    "candidates": cands, "today_sad": today_sad, "coded": coded,
                    "mode": mode, "analysis": sbs,
                    "gated": field_sb_gated(rec, frame, cols, rows),
                    "hme_sad": hme_sad, **found}
            for k, v in line.items():
                out.setdefault(k, []).append(v)
        previous = (frame, d)
    if not out:
        return f"{name}: no frames"
    np.savez_compressed(target, clip=name, content_class=str(rec["content_class"]),
                        width=w, height=h, **{k: np.stack(v) for k, v in out.items()})
    return f"{name}: {len(out['frame'])} frames"


def field_sb_gated(rec: dict, frame: int, cols: int, rows: int) -> np.ndarray:
    at = rec["sb_frame"] == frame
    out = np.full((rows, cols), np.nan, np.float32)
    x, y = rec["sb_x"][at] // MB, rec["sb_y"][at] // MB
    keep = (x < cols) & (y < rows)
    # `gated_per_pixel`: the column's name in records made before 2026-12-03 16:00.
    gated = rec.get("sb_gated_per_sample", rec.get("sb_gated_per_pixel"))
    out[y[keep], x[keep]] = gated[at][keep]
    return out


def yield_to_landing() -> None:
    """Wait between clips while a landing candidate waits for the shared GPU scorer
    (`pool_ab.py --priority landing`): research yields the GPU to landing checks."""
    import pool_ab
    while any(t.startswith(pool_ab.PRIORITIES["landing"] + "-") for t in pool_ab.live_tickets()):
        time.sleep(10)


def oracle(a) -> None:
    import torch
    (a.directory / (f"{ORACLE}-sizes" if a.sizes else ORACLE)).mkdir(exist_ok=True)
    paths = sorted((a.directory / RECORDS).glob("*.npz"))
    print(f"plan: {len(paths)} clips, every {a.every}th inter frame, on {a.device}", flush=True)
    if a.device.startswith("cuda"):
        torch.cuda.set_per_process_memory_fraction(GPU_MEMORY)
    with torch.no_grad():
        for path in paths:
            yield_to_landing()
            print(oracle_one(path, a, torch), flush=True)
            if a.device.startswith("cuda"):
                torch.cuda.empty_cache()


# --- report ---------------------------------------------------------------------------------

def load_oracles(directory: Path) -> list[dict]:
    return [dict(np.load(p, allow_pickle=True))
            for p in sorted((directory / ORACLE).glob("*.oracle.npz"))]


def report(a) -> dict:
    import mv_range_report
    return mv_range_report.report(load_oracles(a.directory), a)


#: H.264's quantiser step at QP 0 and QP per step doubling (H.264 Table 8-14 rounded).
H264_STEP_AT_QP0, H264_QP_PER_DOUBLING = 0.625, 6.0


def backfill(a) -> None:
    for part in (RECORDS, ORACLE):
        (a.out / part).mkdir(parents=True, exist_ok=True)
    for path in sorted((a.directory / ORACLE).glob("*.oracle.npz")):
        name = path.name[:-len(".oracle.npz")]
        target = a.out / RECORDS / f"{name}.npz"
        skip = a.skip_records / f"h264-{name}-medium-shipped-800.npz"
        if target.exists() or not skip.exists():
            print(f"{name}: {'kept' if target.exists() else 'no skip record'}", flush=True)
            continue
        rec = dict(np.load(a.directory / RECORDS / f"{name}.npz", allow_pickle=True))
        w, h, frames = int(rec["width"]), int(rec["height"]), int(rec["frames"])
        with np.load(skip) as z:
            weight = z["area"].astype(np.float64)
            per_frame = [(z["frame"] == f) for f in range(frames)]
            qp = np.array([np.average(z["qp"][m], weights=weight[m]) if m.any() else np.nan
                           for m in per_frame])
            lam = np.array([np.average(z["lambda"][m], weights=weight[m]) if m.any()
                            else np.nan for m in per_frame])
        rec_frames = rec["frame_index"].astype(int)
        source = read_frames(a.clip_dir / f"{name}.yuv.zst", w, h, frames)
        recon = read_frames(a.directory / RECON / f"{name}.recon.yuv.zst", w, h, frames)
        coded_sse, variance = block_stats(source, recon)
        rec.update(frame_quantizer=qp[rec_frames],
                   frame_step=H264_STEP_AT_QP0 * 2 ** (qp[rec_frames] / H264_QP_PER_DOUBLING),
                   frame_lambda=lam[rec_frames], frame_noise_sigma=np.full(rec_frames.size, np.nan),
                   mb_coded_sse=coded_sse, mb_variance=variance, codec="h264", rung=800)
        np.savez_compressed(target, **rec)
        link = a.out / ORACLE / path.name
        if not link.exists():
            link.symlink_to(path.resolve())
        print(f"{name}: backfilled", flush=True)


def copy(a) -> None:
    from nceval import devclips, static_copy
    families = {c["name"]: c.get("family", c["name"]) for c in fit_gate.clip_entries(None)}
    blocks = []
    for directory in a.directories:
        for path in sorted((directory / RECORDS).glob("*.npz")):
            with np.load(path, allow_pickle=True) as r:
                record = dict(r)
            if "mb_coded_copy" not in record:
                raise SystemExit(f"{path}: recorded before the coded-decision columns")
            name = str(record["clip"])
            blocks.append(static_copy.clip_blocks(record, families.get(name, name)))
    print("\n".join(static_copy.report(blocks, a.seed or devclips.default_seed(),
                                        a.neighbours)))


def rule(a) -> None:
    from nceval import static_copy
    sums: dict[tuple, dict] = {}
    for directory in a.directories:
        for path in sorted((directory / RECORDS).glob("*.npz")):
            with np.load(path, allow_pickle=True) as r:
                record = dict(r)
            name = str(record["clip"])
            recon_path = a.recon_dir / directory.name / RECON / f"{name}.recon.yuv.zst"
            if not recon_path.exists():
                continue
            w, h, frames = int(record["width"]), int(record["height"]), int(record["frames"])
            source = read_frames(a.clip_dir / f"{name}.yuv.zst", w, h, frames)
            recon = read_frames(recon_path, w, h, frames)
            for key, s in static_copy.rule_sums(record, source, recon).items():
                total = sums.setdefault((int(record["rung"]), key), dict.fromkeys(s, 0))
                for k, v in s.items():
                    total[k] += v
    print("\n".join(static_copy.rule_table(sums)))


def gate(a) -> None:
    from nceval import devclips, gate_forms
    families = {c["name"]: c.get("family", c["name"]) for c in fit_gate.clip_entries(None)}
    blocks = []
    for directory in a.directories:
        for path in sorted((directory / ORACLE).glob("*.oracle.npz")):
            name = path.name[:-len(".oracle.npz")]
            with np.load(directory / RECORDS / f"{name}.npz", allow_pickle=True) as r, \
                    np.load(path, allow_pickle=True) as o:
                blocks.append(gate_forms.clip_blocks(dict(r), dict(o), families.get(name, name)))
    seed = a.seed or devclips.default_seed()
    print("\n".join(gate_forms.report(blocks, seed, a.loss_budget)))


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("record", help="code the clips with the reconstruction and the dump")
    r.add_argument("--binary", type=lambda s: Path(s).expanduser().resolve(), required=True)
    r.add_argument("--clips", type=lambda s: s.split(","),
                   help="named clips, DIAGNOSTIC only (default: the whole active dev set (dev-A))")
    r.add_argument("--clip-set", type=Path, help="the clips' entries as a JSON clip set "
                   "({\"clips\": [...]}, made where the pool is: the build box has no pool)")
    r.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    r.add_argument("--codec", default="h264", help="the codec whose reconstruction is recorded")
    r.add_argument("--no-recon", dest="keep_recon", action="store_false",
                   help="keep no reconstruction (the oracle cannot run on the set)")
    r.add_argument("--preset", default="medium")
    r.add_argument("--param", action="append", default=[], help="name=value, every encode")
    r.add_argument("--rung", type=int, default=800)
    r.add_argument("--frames", type=int, default=30)
    r.add_argument("--workers", type=int, default=8)
    r.add_argument("--out", type=Path, required=True)
    o = sub.add_parser("oracle", help="the exhaustive search of the recorded clips (GPU)")
    o.add_argument("directory", type=Path)
    o.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    o.add_argument("--every", type=int, default=4, help="every Nth inter frame")
    o.add_argument("--device", default="cuda")
    o.add_argument("--sizes", type=lambda v: [int(x) for x in v.split(",")],
                   help="R4: the oracle at these block sizes (8, 32, 64) into oracle-sizes/, "
                        "each with its candidates (SIZE_CANDIDATES)")
    t = sub.add_parser("report", help="the tables")
    t.add_argument("directory", type=Path)
    t.add_argument("--json", type=Path)
    g = sub.add_parser("gate", help="the static gate's forms against the oracle")
    g.add_argument("directories", type=Path, nargs="+")
    g.add_argument("--loss-budget", type=float, default=0.001,
                   help="RD cost the FIT threshold may lose, a fraction of the oracle's")
    g.add_argument("--seed", help="the FIT/CHECK split's seed (default: the day's)")
    c = sub.add_parser("copy", help="a pre-search predicate of the blocks coded as static copies")
    c.add_argument("directories", type=Path, nargs="+")
    c.add_argument("--seed", help="the FIT/CHECK split's seed (default: the day's)")
    c.add_argument("--neighbours", choices=("neighbours", "border"), default="neighbours",
                   help="this frame's left/top blocks (a per-block test) or only those outside "
                        "the superblock (a per-superblock test before the plan)")
    u = sub.add_parser("rule", help="a fixed static rule's area, recall and mistakes' J")
    u.add_argument("directories", type=Path, nargs="+")
    u.add_argument("--recon-dir", type=Path, required=True,
                   help="a directory holding <set>/recon/<clip>.recon.yuv.zst of the same encodes")
    u.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    b = sub.add_parser("backfill", help="the normaliser columns for an older dataset")
    b.add_argument("directory", type=Path)
    b.add_argument("--skip-records", type=Path, required=True)
    b.add_argument("--clip-dir", type=Path, default=fit_gate.DEV_CLIPS)
    b.add_argument("--out", type=Path, required=True)
    a = p.parse_args(argv)
    {"record": record, "oracle": oracle, "report": report, "gate": gate,
     "backfill": backfill, "copy": copy, "rule": rule}[a.command](a)


if __name__ == "__main__":
    main()
