#!/usr/bin/env python3
"""Source-side features of the layer-decision feature study at temporal distance 1, 2 and 4
(docs/handoff/layer-decision-model.md, "Feature study"), computed on this PC's GPU from the
graded pool's raw clips. They are the same in every arm (the source does not depend on the
structure coded), so no model can learn an arm's leak from them.

    python3 tools/dev/layer_source_features.py OUT.parquet [--clips a,b] [--frames 150]

Per frame t and distance d in (1, 2, 4) (t >= d; the clip's first frame is its key):
- zero-vector SAD (mean absolute difference per sample, half resolution) and best-match SAD
  of a full search at quarter resolution (4x4 blocks = 16x16 luma, +-SEARCH quarter samples =
  +-4 SEARCH luma), both over all blocks and over the textured ones (block variance above
  TEXTURED_VARIANCE at quarter resolution), their gain 1 - best / zero, the best SAD's p90 and
  top-10 % share, the vector field's mean / p90 length (luma samples), zero-vector share and
  neighbour agreement, and the share of blocks whose best vector sits on the search edge (motion
  beyond the window: prediction at that distance fails).
- brightness: luma mean, p10/p50/p90, shares below 32 and 64, contrast (std), chroma
  saturation (mean |U-128|, |V-128|), the noise estimate in the dark (luma < 64) and bright
  regions and their ratio, noise relative to contrast and to gradient.
- texture and noise: mean gradient magnitude and textured share (quarter resolution), a noise
  sigma estimate (Immerkaer's Laplacian, full-resolution luma), and the persistence of the
  distance-1 best-SAD map (its correlation with the previous frame's: coherent texture motion
  vs independent noise).
A production version would take these from the pyramid the analysis already holds (its half
and quarter levels) with the two older quarter-level pictures kept (about 58 KB each at 720p)
and a sparse block lattice: cost here is not a constraint (the study's ceiling stage).
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import torch
import torch.nn.functional as F

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "tools" / "bench")]
CLIPS = Path.home() / "nanocodec-data/bench/devscreen/clips"
DISTANCES = (1, 2, 4)
#: Search half-width at quarter resolution (quarter samples).
SEARCH = 10
#: Block side at quarter resolution.
BLOCK = 4
#: Dark: luma below this (8-bit samples).
DARK = 64
#: SAD per sample added per quarter sample of vector length (|x| + |y|).
VECTOR_PENALTY = 0.02
#: Textured: quarter-resolution block variance above this (luma samples squared).
TEXTURED_VARIANCE = 16.0


def read_frames(clip: str, w: int, h: int, frames: int) -> tuple[np.ndarray, np.ndarray]:
    """Luma [n, h, w] and both chroma planes [n, 2, h/2 * w/2] of the clip's first frames."""
    size = w * h * 3 // 2
    raw = subprocess.run(["bash", "-c", f"zstd -qdc {CLIPS / clip}.yuv.zst | head -c "
                          f"{size * frames}"], capture_output=True, check=True).stdout
    n = len(raw) // size
    a = np.frombuffer(raw[: n * size], np.uint8).reshape(n, size)
    chroma = a[:, w * h:].reshape(n, 2, -1)
    return a[:, : w * h].reshape(n, h, w), chroma


def brightness(y: torch.Tensor, chroma: np.ndarray, dev) -> dict:
    """Darkness and colour per frame: luma mean, percentiles, dark shares, contrast, chroma
    saturation, and the noise estimate within the dark region (luma below DARK)."""
    n = y.shape[0]
    flat = y.reshape(n, -1)
    sub = flat[:, :: max(1, flat.shape[1] // 200000)]
    q = torch.quantile(sub, torch.tensor([0.1, 0.5, 0.9], device=dev), dim=1)
    c = torch.from_numpy(np.ascontiguousarray(chroma)).to(dev).float()
    k = torch.tensor([[1, -2, 1], [-2, 4, -2], [1, -2, 1]], dtype=y.dtype, device=dev)
    r = F.conv2d(y[:, None], k[None, None]).abs()[:, 0]
    inner = y[:, 1:-1, 1:-1]
    dark = (inner < DARK).float()
    scale = np.sqrt(np.pi / 2) / 6
    out = {"luma_mean": flat.mean(1), "luma_p10": q[0], "luma_p50": q[1], "luma_p90": q[2],
           "dark32": (flat < 32).float().mean(1), "dark64": (flat < DARK).float().mean(1),
           "luma_std": flat.std(1), "chroma_sat": (c - 128).abs().mean((1, 2)),
           "noise_dark": (r * dark).sum((1, 2)) * scale / dark.sum((1, 2)).clamp(min=1),
           "noise_bright": (r * (1 - dark)).sum((1, 2)) * scale / (1 - dark).sum((1, 2)).clamp(min=1)}
    return {k: v.cpu().numpy() for k, v in out.items()}


def noise_sigma(y: torch.Tensor) -> torch.Tensor:
    """Immerkaer's fast noise estimate per frame (full resolution)."""
    k = torch.tensor([[1, -2, 1], [-2, 4, -2], [1, -2, 1]], dtype=y.dtype, device=y.device)
    r = F.conv2d(y[:, None], k[None, None]).abs()
    hh, ww = r.shape[-2:]
    return r.sum((1, 2, 3)) * np.sqrt(np.pi / 2) / (6 * hh * ww)


def search(cur: torch.Tensor, ref: torch.Tensor):
    """Best 4x4-block SAD and its vector by full search (+-SEARCH) of `ref` for `cur`."""
    n, hh, ww = cur.shape
    pad = F.pad(ref[:, None], (SEARCH,) * 4, mode="replicate")[:, 0]
    best = torch.full((n, hh // BLOCK, ww // BLOCK), float("inf"), device=cur.device)
    vx = torch.zeros_like(best)
    vy = torch.zeros_like(best)
    for dy in range(-SEARCH, SEARCH + 1):
        for dx in range(-SEARCH, SEARCH + 1):
            shifted = pad[:, SEARCH + dy: SEARCH + dy + hh, SEARCH + dx: SEARCH + dx + ww]
            sad = F.avg_pool2d((cur - shifted).abs()[:, None], BLOCK)[:, 0]
            # a rate-like penalty per quarter sample of vector keeps flat and noisy blocks at
            # the zero vector instead of a random noise match
            sad = sad + VECTOR_PENALTY * (abs(dx) + abs(dy))
            better = sad < best
            best = torch.where(better, sad, best)
            vx = torch.where(better, torch.full_like(vx, dx), vx)
            vy = torch.where(better, torch.full_like(vy, dy), vy)
    return best, vx, vy


def frame_stats(zero, best, vx, vy, tex, prefix: str) -> dict:
    """Per-frame statistics of one distance (arrays [frames, rows, cols])."""
    out = {}
    n = zero.shape[0]
    zf, bf, t = zero.reshape(n, -1), best.reshape(n, -1), tex.reshape(n, -1).float()
    out[f"{prefix}zero"] = zf.mean(1)
    out[f"{prefix}best"] = bf.mean(1)
    out[f"{prefix}zero_tex"] = (zf * t).sum(1) / t.sum(1).clamp(min=1)
    out[f"{prefix}best_tex"] = (bf * t).sum(1) / t.sum(1).clamp(min=1)
    out[f"{prefix}gain"] = 1 - bf.sum(1) / zf.sum(1).clamp(min=1e-6)
    out[f"{prefix}best_p90"] = torch.quantile(bf, 0.9, dim=1)
    s = torch.sort(bf, 1, descending=True).values
    out[f"{prefix}best_top10"] = s[:, : max(1, s.shape[1] // 10)].sum(1) / s.sum(1).clamp(min=1e-6)
    ln = torch.hypot(vx, vy).reshape(n, -1) * 4  # luma samples
    out[f"{prefix}mv_mean"] = ln.mean(1)
    out[f"{prefix}mv_p90"] = torch.quantile(ln, 0.9, dim=1)
    out[f"{prefix}mv_zero"] = (ln == 0).float().mean(1)
    edge = ((vx.abs() == SEARCH) | (vy.abs() == SEARCH)).reshape(n, -1).float()
    out[f"{prefix}mv_edge"] = edge.mean(1)
    agree = torch.cat([(torch.hypot(vx[:, :, 1:] - vx[:, :, :-1], vy[:, :, 1:] - vy[:, :, :-1]) <= 1)
                       .reshape(n, -1), (torch.hypot(vx[:, 1:] - vx[:, :-1], vy[:, 1:] - vy[:, :-1]) <= 1)
                       .reshape(n, -1)], 1).float().mean(1)
    out[f"{prefix}mv_agree"] = agree
    return {k: v.cpu().numpy() for k, v in out.items()}


def clip_features(clip: str, w: int, h: int, frames: int, dev) -> pd.DataFrame:
    y8, chroma = read_frames(clip, w, h, frames)
    df = frame_features(y8, chroma, dev)[0]
    df.insert(0, "clip", clip)
    return df


def frame_features(y8: np.ndarray, chroma: np.ndarray, dev,
                   stride: int = 1) -> tuple[pd.DataFrame, dict]:
    """The per-frame features of luma [n, h, w] and chroma [n, 2, h/2 * w/2], with the
    distance-1 search's fields (quarter-resolution best SAD, vectors, textured map, the frame
    indices `idx` they belong to) for callers that derive more from them
    (tools/dev/content_stats.py). `stride` > 1 searches every stride-th frame only (motion
    columns NaN in between; s1_persist then correlates successive searched frames): the search
    is the cost, and a clip's motion statistics need not every frame."""
    fields = {}
    y = torch.from_numpy(np.ascontiguousarray(y8)).to(dev).float()
    n = y.shape[0]
    sigma = noise_sigma(y).cpu().numpy()
    bright = brightness(y, chroma, dev)
    half = F.avg_pool2d(y[:, None], 2)[:, 0]
    quarter = F.avg_pool2d(half[:, None], 2)[:, 0]
    hq, wq = (quarter.shape[1] // BLOCK) * BLOCK, (quarter.shape[2] // BLOCK) * BLOCK
    quarter = quarter[:, :hq, :wq]
    hh, wh = hq * 2, wq * 2
    half = half[:, :hh, :wh]
    mean = F.avg_pool2d(quarter[:, None], BLOCK)[:, 0]
    var = F.avg_pool2d(quarter[:, None] ** 2, BLOCK)[:, 0] - mean ** 2
    tex = var > TEXTURED_VARIANCE
    gx = (quarter[:, :, 1:] - quarter[:, :, :-1]).abs().mean((1, 2))
    gy = (quarter[:, 1:] - quarter[:, :-1]).abs().mean((1, 2))
    df = pd.DataFrame({"frame": np.arange(n), "noise_sigma_src": sigma,
                       "grad_q": (gx + gy).cpu().numpy() / 2,
                       "textured_q": tex.float().mean((1, 2)).cpu().numpy(), **bright})
    df["noise_rel_std"] = sigma / np.maximum(df.luma_std, 1.0)
    df["noise_rel_grad"] = sigma / np.maximum(df.grad_q, 0.1)
    df["noise_dark_ratio"] = df.noise_dark / np.maximum(df.noise_bright, 0.05)
    for d in DISTANCES:
        if n <= d:
            continue
        idx = torch.arange(d, n, stride, device=dev)
        cur, ref = quarter[idx], quarter[idx - d]
        best, vx, vy = search(cur, ref)
        # zero SAD at half resolution, pooled to the same 16x16-luma blocks
        zero = F.avg_pool2d((half[idx] - half[idx - d]).abs()[:, None], 2 * BLOCK)[:, 0]
        st = frame_stats(zero, best, vx, vy, tex[idx], f"s{d}_")
        rows = idx.cpu().numpy()
        for k, v in st.items():
            col = np.full(n, np.nan)
            col[rows] = v
            df[k] = col
        if d == 1:
            fields = {"best": best, "vx": vx, "vy": vy, "tex": tex[idx], "zero": zero,
                      "idx": rows}
            b = best.reshape(best.shape[0], -1)
            b = b - b.mean(1, keepdim=True)
            num = (b[1:] * b[:-1]).sum(1)
            den = torch.sqrt((b[1:] ** 2).sum(1) * (b[:-1] ** 2).sum(1)).clamp(min=1e-6)
            col = np.full(n, np.nan)
            col[rows[1:]] = (num / den).cpu().numpy()
            df["s1_persist"] = col
    return df, fields


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    p.add_argument("out", type=Path)
    p.add_argument("--clips")
    p.add_argument("--frames", type=int, default=150)
    p.add_argument("--jobs", type=Path, default=Path.home() /
                   "nanocodec-data/scratch/pool-ab/layer-truth-h264-veryfast-FA3/jobs.json")
    a = p.parse_args()
    sizes = {}
    for j in json.loads(a.jobs.read_text()):
        sizes[j["input"]] = (j["w"], j["h"])
    clips = a.clips.split(",") if a.clips else sorted(sizes)
    dev = torch.device("cuda")
    parts = []
    for i, clip in enumerate(clips):
        w, h = sizes[clip]
        parts.append(clip_features(clip, w, h, a.frames, dev))
        if i % 10 == 0:
            print(f"{i}/{len(clips)} {clip}", flush=True)
        torch.cuda.empty_cache()
    pd.concat(parts, ignore_index=True).to_parquet(a.out)
    print(f"{len(clips)} clips -> {a.out}")


if __name__ == "__main__":
    main()
