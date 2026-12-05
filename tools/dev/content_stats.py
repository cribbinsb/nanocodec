#!/usr/bin/env python3
"""Content statistics of every clip we can draw on: the graded dev pool, the benchmark
populations and the unused source library, in one feature space (owner, 2026-12-05: "measure
the whole set, store various stats (motion complexity, smoothness, noise, whatever) and do some
kind of PCA"). Content only: no clip is encoded, and no encoder result of a sealed clip is read.

    python3 tools/dev/content_stats.py catalogue OUT_DIR     # enumerate + ffprobe -> catalogue.json
    python3 tools/dev/content_stats.py measure OUT_DIR [--sets pool,benchmark,library] [--limit N]
    python3 tools/dev/content_stats.py merge OUT_DIR          # shards -> windows.parquet, clips.parquet

`measure` is resumable (one shard per clip under OUT_DIR/shards, existing shards skipped), so it
is re-run as clips are added. Per clip it measures up to WINDOWS windows of WINDOW_FRAMES frames
(start, middle, end of the clip) on this PC's GPU, at the coded size for pool and benchmark clips
(their raw .yuv.zst) and, for library sources, decoded by ffmpeg and scaled down to at most
LIBRARY_HEIGHT lines (the benchmark's usual coded height). Per frame it takes
tools/dev/layer_source_features.py's features (motion at distance 1/2/4, prediction error,
noise, brightness, texture) and adds, from the distance-1 vector field:
  - global motion: an affine fit per frame over the textured blocks: translation and
    zoom/rotation magnitude, the fit residual and its share of the field's variance (coherent
    camera motion, as a drone or pan, against independent object motion);
  - static share (zero vector, best SAD under STATIC_SAD), exactly-still textured share (a
    screen-content hint), error growth (distance-4 / distance-1 best SAD);
  - detail at full and quarter resolution, edge density, flat-block share, colourfulness
    (Hasler and Suesstrunk on U/V), 8x8 blockiness (source compression);
and per window: the global motion's smoothness (mean frame-to-frame change of the translation
over its mean size: smooth drone/pan low, shaky bodycam high) and the scene-cut rate.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import pandas as pd
import torch

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path[:0] = [str(HERE), str(REPO / "eval")]
import layer_source_features as lsf  # noqa: E402
from nceval import devclips  # noqa: E402

DATA = Path.home() / "nanocodec-data"
POOL_RAW = DATA / "bench" / "devscreen" / "clips"
BENCH_RAW = DATA / "clips" / "bench_raw"
#: The benchmark populations measured (content only): BP-4 "ours" (the history clips are 30 of
#: it) and VC-1K. AOM-CTC is downloaded on rented boxes only and is not here.
BENCH_SETS = {"ours": (REPO / "eval/clipset/heldout_2026-11-23b-bp4.manifest.json", "bp4-ours"),
              "vc1k": (REPO / "eval/clipset/vc1k_2026-11-18-bp4.manifest.json", "bp4-vc1k")}
HISTORY = REPO / "eval/clipset/fast-subset.json"
#: Clip sets whose sources are sealed or already spent: a library file whose path matches one
#: of their sources or families is skipped (it is a benchmark or a sealed clip).
SEALED_MANIFESTS = ("heldout_2026-11-23b-bp4.manifest.json", "heldout_2026-11-23.json",
                    "independent.json", "independent_long.json", "vc1k.json",
                    "vc1k_2026-11-18-bp4.manifest.json", "aomctc_bp3.manifest.json",
                    "pgo_training_2026-11-23.json", "pgo_training_2026-12-01.json",
                    # the dev pool's own sources: library candidates are new to it
                    "vc1k_dev.json", "pool.json", "main.json", "long.json")
OTHER = "/mldata/downloaded_datasets/other"
#: The unused library, most relevant to the benchmark's sources first (measure order).
#: Fetched for the representative dev set (tools/dev/fetch_commons_videos.py).
FETCHED = "/mldata/nanocodec-datasets/dev-clips-20261205/wikimedia"
LIBRARY_GLOBS = (f"{OTHER}/wikimedia_commons_videos/*/*", f"{FETCHED}/*/*", f"{OTHER}/vc1k/*", f"{OTHER}/zenodo_goat_drone/**/*",
                 f"{OTHER}/RefDrone/**/*", f"{OTHER}/youtube_ugc/original_videos_h264/*",
                 f"{OTHER}/vcd2/*", f"{OTHER}/vcd2_more/*", f"{OTHER}/epic_kitchens_100_slice/**/*",
                 f"{OTHER}/UCF_Crimes/UCF_Crimes/**/*", f"{OTHER}/gopro_nah/**/*",
                 f"{OTHER}/vincent_wolf_stock/**/*", f"{OTHER}/netflix_open_content/**/*",
                 f"{OTHER}/xiph_derf/**/*", f"{OTHER}/uvg/**/*", f"{OTHER}/blender_open_movies/**/*",
                 f"{OTHER}/nasa_videos/**/*", f"{OTHER}/eso_videos/**/*",
                 f"{OTHER}/noaa_ocean_exploration/**/*", "/mldata/tracking_original/*/video/**/*",
                 "/mldata/video/*")
VIDEO_EXT = {".mp4", ".mkv", ".webm", ".mov", ".avi", ".y4m", ".ogv", ".mpg", ".mpeg", ".m4v",
             ".ts", ".mxf"}
#: Library files shorter than this are not usable as a 150-frame clip.
MIN_SECONDS = 5.0
WINDOW_FRAMES = 150
WINDOWS = 3
LIBRARY_HEIGHT = 540
#: Static block: zero vector and best SAD per sample under this (quarter resolution).
STATIC_SAD = 1.5
#: Edge: full-resolution gradient magnitude (|dx| + |dy|) above this.
EDGE_GRADIENT = 24.0
#: Flat: quarter-resolution 4x4 block variance under this.
FLAT_VARIANCE = 2.0
#: Scene cut: distance-1 best SAD above CUT_RATIO x the window median and CUT_SAD absolute.
CUT_RATIO, CUT_SAD = 6.0, 8.0
#: The motion search runs on every SEARCH_STRIDE-th frame (lsf.frame_features): it is the cost.
SEARCH_STRIDE = 3
#: Library measure order and caps (a seeded sample of a large source): the benchmark's own
#: source kinds first (Wikimedia categories, UGC, vcd2 calls, epic_kitchens, UCF CCTV), then
#: other camera material. Sources not named come last, capped at OTHER_CAP.
LIBRARY_PRIORITY = (("wm_", None), ("vc1k", 300), ("vcd2", 300), ("youtube_ugc", None),
                    ("epic_kitchens_100_slice", None), ("UCF_Crimes", 150), ("xiph_derf", None),
                    ("uvg", None), ("netflix_open_content", None), ("vincent_wolf_stock", None),
                    ("video", None), ("nasa_videos", None), ("eso_videos", None),
                    ("noaa_ocean_exploration", None), ("tracking_original", 200))
#: Library clips are measured on LIBRARY_WINDOWS windows (one, at LIBRARY_START of the clip):
#: enough to match a candidate to a benchmark clip; a selected clip is measured again whole.
LIBRARY_WINDOWS, LIBRARY_START = 1, 0.1
OTHER_CAP = 50


# --- the catalogue ------------------------------------------------------------------------

def probe(path: str) -> dict | None:
    """Size, frame rate, duration and bitrate of a library file (None if not a video)."""
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                        "stream=width,height,avg_frame_rate,r_frame_rate,nb_frames,bit_rate:"
                        "format=duration,bit_rate", "-of", "json", path],
                       capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        return None
    j = json.loads(r.stdout or "{}")
    st = (j.get("streams") or [{}])[0]
    fmt = j.get("format", {})
    if not st.get("width"):
        return None
    num, den = (st.get("avg_frame_rate") or "0/1").split("/")
    fps = float(num) / float(den) if float(den) else 0.0
    if not 1.0 <= fps <= 121.0:
        num, den = (st.get("r_frame_rate") or "0/1").split("/")
        fps = float(num) / float(den) if float(den) else 0.0
    dur = float(fmt.get("duration") or 0.0)
    kbps = float(st.get("bit_rate") or fmt.get("bit_rate") or 0) / 1000
    return {"width": st["width"], "height": st["height"], "fps": fps, "duration": dur,
            "source_kbps": kbps}


def sealed_sources() -> set[str]:
    out = set()
    for name in SEALED_MANIFESTS:
        d = json.loads((REPO / "eval/clipset" / name).read_text())
        for c in d.get("clips", []) if isinstance(d, dict) else d:
            if isinstance(c, dict):
                out.update(str(c[k]) for k in ("family", "source") if c.get(k))
    return out


def is_sealed(path: str, sealed: set[str]) -> bool:
    stem = path.rsplit(".", 1)[0]
    return any(path.startswith(s) or s.startswith(stem) for s in sealed)


def library_files() -> list[str]:
    import glob
    seen, out = set(), []
    for g in LIBRARY_GLOBS:
        for p in sorted(glob.glob(g, recursive=True)):
            if Path(p).suffix.lower() in VIDEO_EXT and p not in seen and Path(p).is_file():
                seen.add(p)
                out.append(p)
    return out


def catalogue(out: Path) -> None:
    rows = []
    pool = devclips.graded_dev_pool()
    for c in pool:
        rows.append({"name": c["name"], "set": "pool", "class": c["content_class"],
                     "raw": str(POOL_RAW / f"{c['name']}.yuv.zst"), "width": c["width"],
                     "height": c["height"], "fps": float(c["fps"]),
                     "frames": c["frames_available"], "source_kbps": c["source_kbps"],
                     "source": c.get("family", "")})
    history = {c["name"] for c in json.loads(HISTORY.read_text())["clips"]}
    for bset, (manifest, raw_dir) in BENCH_SETS.items():
        for c in json.loads(manifest.read_text())["clips"]:
            rows.append({"name": c["name"], "set": "benchmark", "bench": bset,
                         "history": c["name"] in history,
                         "class": c.get("content_class") or c.get("class") or "",
                         "raw": str((BENCH_RAW / raw_dir / f"{c['name']}.yuv.zst").resolve()),
                         "width": c["width"], "height": c["height"], "fps": float(
                             eval_fps(c["fps"])), "frames": c.get("frames_available",
                                                                  c.get("frames", 150)),
                         "source_kbps": c.get("source_kbps", 0.0),
                         "source": c.get("source", "")})
    missing = [r["raw"] for r in rows if not Path(r["raw"]).exists()]
    if missing:
        raise SystemExit(f"{len(missing)} raw clips missing, e.g. {missing[:3]}")
    sealed = sealed_sources()
    files = [p for p in library_files() if not is_sealed(p, sealed)]
    with ThreadPoolExecutor(8) as ex:
        probes = list(ex.map(probe, files))
    skipped = 0
    for p, pr in zip(files, probes):
        if pr is None or pr["duration"] < MIN_SECONDS or pr["height"] < 240:
            skipped += 1
            continue
        rel = p.replace(FETCHED, "wikimedia_fetched").replace(OTHER + "/", "") \
            .replace("/mldata/", "")
        rows.append({"name": "lib:" + rel, "set": "library", "class": rel.split("/")[0] if
                     "wikimedia" not in rel else "wm_" + rel.split("/")[1], "raw": "",
                     "source": p, "frames": int(pr["duration"] * pr["fps"]), **pr})
    (out / "catalogue.json").write_text(json.dumps(rows, indent=0))
    n = pd.DataFrame(rows).groupby("set").size().to_dict()
    hours = sum(r["frames"] / max(r["fps"], 1) for r in rows if r["set"] == "library") / 3600
    print(f"catalogue: {n}; library {hours:.1f} h; {skipped} library files skipped "
          f"(not video, under {MIN_SECONDS} s or under 240 lines)")


def eval_fps(v) -> float:
    if isinstance(v, str) and "/" in v:
        a, b = v.split("/")
        return float(a) / float(b)
    return float(v)


# --- reading windows -----------------------------------------------------------------------

def window_starts(frames: int) -> list[int]:
    if frames <= WINDOW_FRAMES:
        return [0]
    last = frames - WINDOW_FRAMES
    return sorted({0, last // 2, last})[:WINDOWS]


def split(raw: bytes, w: int, h: int) -> tuple[np.ndarray, np.ndarray]:
    size = w * h * 3 // 2
    n = len(raw) // size
    if n < 2:
        raise RuntimeError(f"read {n} frames")
    a = np.frombuffer(raw[: n * size], np.uint8).reshape(n, size)
    return a[:, : w * h].reshape(n, h, w), a[:, w * h:].reshape(n, 2, -1)


def raw_reader(row: dict):
    """A window reader over the clip's raw frames, decompressed once up to the last window."""
    w, h = row["width"], row["height"]
    size = w * h * 3 // 2
    end = (window_starts(int(row["frames"]))[-1] + WINDOW_FRAMES) * size
    # zstd skips a symbolic link as input: read its target
    raw = subprocess.run(["bash", "-c", f"zstd -qdc {Path(row['raw']).resolve()} | head -c {end}"],
                         capture_output=True).stdout

    def read(start: int) -> tuple[np.ndarray, np.ndarray]:
        return split(raw[start * size: (start + WINDOW_FRAMES) * size], w, h)
    # a stored clip may hold fewer frames than its source lists (frames_available)
    return read, len(raw) // size


def library_size(row: dict) -> tuple[int, int]:
    h = min(row["height"], LIBRARY_HEIGHT)
    w = int(round(row["width"] * h / row["height"] / 2)) * 2
    return w, h - h % 2


def read_library(row: dict, start: int) -> tuple[np.ndarray, np.ndarray]:
    w, h = library_size(row)
    t = start / max(row["fps"], 1.0)
    r = subprocess.run(["ffmpeg", "-v", "error", "-hwaccel", "cuda", "-ss", f"{t:.3f}", "-i", row["source"],
                        "-frames:v", str(WINDOW_FRAMES), "-vf",
                        f"scale={w}:{h}:flags=area,format=yuv420p", "-f", "rawvideo", "-"],
                       capture_output=True, timeout=600)
    if r.returncode != 0:
        raise RuntimeError(r.stderr.decode()[-300:])
    return split(r.stdout, w, h)


# --- the added statistics ------------------------------------------------------------------

def global_motion(vx: torch.Tensor, vy: torch.Tensor, tex: torch.Tensor) -> dict:
    """Affine fit of the distance-1 vector field per frame over textured blocks (all blocks
    when fewer than 16 are textured). Vectors in luma samples."""
    n, rows, cols = vx.shape
    yy, xx = torch.meshgrid(torch.linspace(-1, 1, rows, device=vx.device),
                            torch.linspace(-1, 1, cols, device=vx.device), indexing="ij")
    basis = torch.stack([torch.ones_like(xx), xx, yy], -1).reshape(-1, 3)
    out = {k: np.zeros(n) for k in ("gm_tx", "gm_ty", "gm_zoomrot", "gm_resid", "gm_r2")}
    for i in range(n):
        m = tex[i].reshape(-1)
        if m.sum() < 16:
            m = torch.ones_like(m)
        a = basis[m]
        v = torch.stack([vx[i].reshape(-1)[m], vy[i].reshape(-1)[m]], -1) * 4
        coef = torch.linalg.lstsq(a, v).solution
        res = v - a @ coef
        var = ((v - v.mean(0)) ** 2).sum()
        out["gm_tx"][i], out["gm_ty"][i] = coef[0, 0].item(), coef[0, 1].item()
        out["gm_zoomrot"][i] = coef[1:].abs().mean().item()
        out["gm_resid"][i] = res.norm(dim=1).mean().item()
        out["gm_r2"][i] = 1 - (res ** 2).sum().item() / max(var.item(), 1e-6)
    return out


def image_stats(y8: np.ndarray, chroma: np.ndarray, dev) -> dict:
    y = torch.from_numpy(np.ascontiguousarray(y8)).to(dev).float()
    gx = (y[:, :, 1:] - y[:, :, :-1]).abs()
    gy = (y[:, 1:] - y[:, :-1]).abs()
    g = gx[:, :-1] + gy[:, :, :-1]
    q = torch.nn.functional.avg_pool2d(y[:, None], 4)[:, 0]
    qm = torch.nn.functional.avg_pool2d(q[:, None], 4)[:, 0]
    qv = torch.nn.functional.avg_pool2d(q[:, None] ** 2, 4)[:, 0] - qm ** 2
    c = torch.from_numpy(np.ascontiguousarray(chroma)).to(dev).float() - 128
    u, v = c[:, 0], c[:, 1]
    cf = torch.sqrt(u.std(1) ** 2 + v.std(1) ** 2) + 0.3 * torch.sqrt(u.mean(1) ** 2 +
                                                                       v.mean(1) ** 2)
    w = gx.shape[2]
    cols = torch.arange(w, device=dev)
    at = (cols % 8 == 7)
    hb = gx[:, :, at].mean((1, 2)) / gx[:, :, ~at].mean((1, 2)).clamp(min=0.1)
    rows_ = torch.arange(gy.shape[1], device=dev)
    atr = (rows_ % 8 == 7)
    vb = gy[:, atr].mean((1, 2)) / gy[:, ~atr].mean((1, 2)).clamp(min=0.1)
    out = {"grad_full": g.mean((1, 2)), "edge_share": (g > EDGE_GRADIENT).float().mean((1, 2)),
           "flat_share": (qv < FLAT_VARIANCE).float().mean((1, 2)), "colourfulness": cf,
           "blockiness": (hb + vb) / 2}
    return {k: t.cpu().numpy() for k, t in out.items()}


def window_rows(y8: np.ndarray, chroma: np.ndarray, dev) -> tuple[pd.DataFrame, dict]:
    df, f = lsf.frame_features(y8, chroma, dev, SEARCH_STRIDE)
    for k, v in image_stats(y8, chroma, dev).items():
        df[k] = v
    n = len(df)

    def spread(values) -> np.ndarray:
        col = np.full(n, np.nan)
        col[f["idx"]] = values
        return col
    if f:
        gm = global_motion(f["vx"], f["vy"], f["tex"])
        for k, v in gm.items():
            df[k] = spread(v)
        b = f["best"].reshape(f["best"].shape[0], -1)
        ln = torch.hypot(f["vx"], f["vy"]).reshape(b.shape[0], -1)
        t = f["tex"].reshape(b.shape[0], -1)
        z = f["zero"].reshape(b.shape[0], -1)
        df["static_share"] = spread(((ln == 0) & (b < STATIC_SAD)).float().mean(1).cpu().numpy())
        df["exact_still_tex"] = spread(((z < 0.05) & t).float().sum(1).cpu().numpy() /
                                       np.maximum(t.float().sum(1).cpu().numpy(), 1))
    df["err_growth"] = df.get("s4_best", np.nan) / np.maximum(df.get("s1_best", np.nan), 0.05)
    summary = {"frames": n}
    s1 = df.get("s1_best")
    if f and s1 is not None and s1.notna().sum() > 2:
        med = np.nanmedian(s1)
        summary["cuts"] = int(((s1 > CUT_RATIO * max(med, 0.5)) & (s1 > CUT_SAD)).sum())
        tx, ty = gm["gm_tx"], gm["gm_ty"]
        mag = np.hypot(tx, ty)
        # the change of the global translation between successive searched frames, per frame
        jerk = np.hypot(np.diff(tx), np.diff(ty)) / SEARCH_STRIDE
        summary["gm_mag"] = float(np.mean(mag))
        summary["gm_jerk"] = float(np.mean(jerk)) if len(jerk) else np.nan
        summary["gm_smooth"] = float(np.mean(jerk) / (np.mean(mag) + 0.5)) if len(jerk) \
            else np.nan
    return df, summary


# --- measuring ----------------------------------------------------------------------------

def shard_name(name: str) -> str:
    return "".join(ch if ch.isalnum() or ch in "-_." else "_" for ch in name)[:180] + ".parquet"


def library_order(rows: list[dict]) -> list[dict]:
    """The library rows in LIBRARY_PRIORITY order, each source capped (seeded by name)."""
    lib = [r for r in rows if r["set"] == "library"]
    out, taken = [], set()
    for prefix, cap in (*LIBRARY_PRIORITY, ("", OTHER_CAP)):
        group = sorted((r for r in lib if r["class"].startswith(prefix) and
                        r["name"] not in taken),
                       key=lambda r: hashlib.sha256(r["name"].encode()).hexdigest())
        group = group[:cap] if cap else group
        taken.update(r["name"] for r in group)
        out += group
    return out


def measure(out: Path, sets: list[str], limit: int | None, part: str = "0/1",
            classes: tuple[str, ...] = ()) -> None:
    rows = [r for r in json.loads((out / "catalogue.json").read_text()) if r["set"] in sets
            and (not classes or r["class"].startswith(classes))]
    rows = [r for s in sets for r in (library_order(rows) if s == "library" else
                                      [x for x in rows if x["set"] == s])]
    shards = out / "shards"
    shards.mkdir(exist_ok=True)
    dev = torch.device("cuda")
    done = failed = 0
    index, parts_n = (int(x) for x in part.split("/"))
    for i, r in enumerate(rows[:limit]):
        if i % parts_n != index:
            continue
        path = shards / shard_name(r["name"])
        if path.exists():
            continue
        parts = []
        try:
            if r["set"] == "library":
                read = (lambda st, r=r: read_library(r, st))
                starts = [int(LIBRARY_START * max(int(r["frames"]) - WINDOW_FRAMES, 0))]
            else:
                read, frames = raw_reader(r)
                starts = window_starts(frames)
            for wi, start in enumerate(starts):
                y8, ch = read(start)
                df, summary = window_rows(y8, ch, dev)
                df["window"], df["start"] = wi, start
                for k, v in summary.items():
                    df["w_" + k] = v
                parts.append(df)
        except (RuntimeError, subprocess.TimeoutExpired, torch.cuda.OutOfMemoryError) as e:
            failed += 1
            print(f"FAILED {r['name']}: {str(e)[:200]}", flush=True)
            (out / "failed.txt").open("a").write(f"{r['name']}\t{str(e)[:200]}\n")
            torch.cuda.empty_cache()
            continue
        d = pd.concat(parts, ignore_index=True)
        d.insert(0, "clip", r["name"])
        d.to_parquet(path)
        done += 1
        torch.cuda.empty_cache()
        if done % 10 == 0:
            print(f"{done} measured, {failed} failed; last {r['name']}", flush=True)
    print(f"DONE {done} measured, {failed} failed")


def merge(out: Path) -> None:
    cat = pd.DataFrame(json.loads((out / "catalogue.json").read_text()))
    frames = pd.concat([pd.read_parquet(p) for p in sorted((out / "shards").glob("*.parquet"))],
                       ignore_index=True)
    frames.to_parquet(out / "frames.parquet")
    num = frames.drop(columns=["clip", "frame", "start", "window"]).columns
    win = frames.groupby(["clip", "window"])[list(num)].median().reset_index()
    win.to_parquet(out / "windows.parquet")
    per_clip = win.drop(columns=["window"]).groupby("clip").median()
    p90 = frames.groupby("clip")[["s1_best", "s1_mv_mean", "gm_resid"]].quantile(0.9) \
        .add_suffix("_q90")
    clips = cat.set_index("name").join(per_clip.join(p90), how="inner")
    clips.index.name = "clip"
    clips.reset_index().to_parquet(out / "clips.parquet")
    print(f"merged: {len(frames)} frames, {len(win)} windows, {len(clips)} clips")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("cmd", choices=("catalogue", "measure", "merge"))
    p.add_argument("out", type=Path)
    p.add_argument("--sets", default="pool,benchmark,library")
    p.add_argument("--limit", type=int)
    p.add_argument("--classes", default="", help="only classes starting with one of these "
                   "comma-separated prefixes")
    p.add_argument("--part", default="0/1", help="I/N: every N-th clip from the I-th (parallel)")
    a = p.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    if a.cmd == "catalogue":
        catalogue(a.out)
    elif a.cmd == "measure":
        measure(a.out, a.sets.split(","), a.limit, a.part,
                tuple(x for x in a.classes.split(",") if x))
    else:
        merge(a.out)


if __name__ == "__main__":
    main()
