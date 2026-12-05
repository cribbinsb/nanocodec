#!/usr/bin/env python3
"""The layer-decision feature study's encoder capture (docs/handoff/layer-decision-model.md,
"Feature study"): every job of a pool_ab run coded again with `--frame-stats` in one arm, each
capture reduced at once to per-frame statistics (one CSV per encode) and deleted.

    python3 tools/dev/layer_capture.py logs RUN --arm F|L|A|... --out DIR [--param a.b=v]
    python3 tools/dev/layer_capture.py reduce CAPTURE.bin OUT.csv

- **Arms:** `layer_truth.ARMS` (F, L, A) plus the option arms of OPTION_ARMS.
- **Box:** the capture build codes each job (its benchmark argv less the pool side's layer
  params, then the arm's), with `--structure-log` and `--rate-log` beside it; the stream's
  SHA-256 is recorded (checked against the scored stream by the reader) and the stream and the
  capture deleted, so the box holds a few captures at a time (about 0.1 GB each at 1884x720).
- **reduce (numpy only, runs on the box):** per frame, from `frame_stats.rs`'s record: the
  frame context (step, lambda, noise sigma, reference distance, temporal layer; rate control's
  state kept but marked leak-prone by the analysis), and from the superblocks, the motion grid
  and the final leaves: prediction-error statistics (zero-vector and best SAD, their gain,
  textured-block figures, percentiles, concentration), residual statistics (energy before
  quantisation, its shape, against the step and the noise floor, the second reference's
  residual), motion-vector statistics (lengths, histogram, zero share, a global affine fit and
  its residual, neighbour agreement, temporal coherence with the previous frame's field,
  sub-sample share), texture and noise (variance, gradient, coherence, noise floor, static and
  still shares, the persistence of the per-block error pattern) and the coded leaves' modes.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

os.environ.setdefault("OMP_NUM_THREADS", "1")
os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")
import numpy as np  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))

FORMAT = 1
FRAME_U32 = 12
FRAME_F32 = 7
SB_DTYPE = np.dtype([("x", "<u4"), ("y", "<u4"), ("inside", "<u4"), ("f", "<f4", (26,))])
SB_F = ["luma_variance", "grad_x", "grad_y", "coherence", "bvar_mean", "bvar_std",
        "static_share", "still_share", "still_run", "zero_sad", "best_sad", "mv_x", "mv_y",
        "mv_sx", "mv_sy", "residual_energy", "second_res", "second_zero", "sv_x", "sv_y",
        "c_variance", "c_gradient", "c_zero_sad", "c_vector_sad", "c_residual", "c_noise"]
CELL_DTYPE = np.dtype([("sad", "<f4"), ("vx", "<f4"), ("vy", "<f4")])
LEAF_DTYPE = np.dtype([("x", "<u2"), ("y", "<u2"), ("lw", "u1"), ("lh", "u1"), ("mode", "u1"),
                       ("skip", "u1"), ("mvx", "<i2"), ("mvy", "<i2"), ("qpo", "<i2"),
                       ("pos", "<u2")])
#: A superblock counts as textured above this mean 8x8 variance (luma samples squared):
#: flat areas' SADs are noise and say nothing about how far prediction reaches.
TEXTURED_VARIANCE = 25.0
MV_BINS = (0.0, 1.0, 2.0, 4.0, 8.0)


def read_frames(path: Path):
    """Yield (header dict, superblocks, cells, leaves) per frame of a capture."""
    data = path.read_bytes()
    if int.from_bytes(data[:4], "little") != FORMAT:
        raise SystemExit(f"{path}: not a format {FORMAT} capture")
    off = 4
    while off < len(data):
        u = np.frombuffer(data, "<u4", FRAME_U32, off)
        off += 4 * FRAME_U32
        f = np.frombuffer(data, "<f4", FRAME_F32, off)
        off += 4 * FRAME_F32
        (index, key, tl, q, w, h, sbl, kd, rd, grid, nsb, nleaf) = (int(v) for v in u)
        sb = np.frombuffer(data, SB_DTYPE, nsb, off)
        off += SB_DTYPE.itemsize * nsb
        cells = np.frombuffer(data, CELL_DTYPE, nsb * grid * grid, off).reshape(nsb, grid, grid)
        off += CELL_DTYPE.itemsize * nsb * grid * grid
        leaves = np.frombuffer(data, LEAF_DTYPE, nleaf, off)
        off += LEAF_DTYPE.itemsize * nleaf
        head = dict(frame=index, key=key, temporal_layer=tl, quantizer=q, width=w, height=h,
                    sb_log2=sbl, key_distance=kd, ref_distance=rd, grid=grid,
                    step=float(f[0]), lambda_=float(f[1]), noise_sigma=float(f[2]),
                    rate_fullness=float(f[3]), rate_budget=float(f[4]),
                    rate_level_q=float(f[5]), rate_cadence=float(f[6]))
        yield head, sb, cells, leaves


def pct(v: np.ndarray, q) -> float:
    return float(np.percentile(v, q)) if v.size else np.nan


def top_share(v: np.ndarray, share: float = 0.1) -> float:
    """Share of the total in the largest `share` of the values (concentrated vs diffuse)."""
    if v.size == 0 or v.sum() <= 0:
        return np.nan
    s = np.sort(v)[::-1]
    return float(s[: max(1, int(len(s) * share))].sum() / s.sum())


def kurtosis(v: np.ndarray) -> float:
    if v.size < 4 or v.std() == 0:
        return np.nan
    z = (v - v.mean()) / v.std()
    return float((z ** 4).mean())


def field(sb, cells, head):
    """The picture's motion grid: per cell its best SAD and vector, as 2-D arrays."""
    size = 1 << head["sb_log2"]
    g = head["grid"]
    cs = size // g
    cols = (head["width"] + cs - 1) // cs + g
    rows = (head["height"] + cs - 1) // cs + g
    sad = np.full((rows, cols), np.nan, np.float32)
    vx = np.full((rows, cols), np.nan, np.float32)
    vy = np.full((rows, cols), np.nan, np.float32)
    ins = np.nonzero(sb["inside"])[0]
    r0 = (sb["y"][ins] // cs).astype(np.int64)
    c0 = (sb["x"][ins] // cs).astype(np.int64)
    dr, dc = np.meshgrid(np.arange(g), np.arange(g), indexing="ij")
    rr = (r0[:, None, None] + dr).ravel()
    cc = (c0[:, None, None] + dc).ravel()
    sad[rr, cc] = cells["sad"][ins].ravel()
    vx[rr, cc] = cells["vx"][ins].ravel()
    vy[rr, cc] = cells["vy"][ins].ravel()
    return sad, vx, vy, cs


def affine_fit(vx, vy, cs):
    """Least-squares affine motion model of the field: translation, zoom (mean divergence),
    and the residual's rms (non-rigid motion)."""
    ok = np.isfinite(vx)
    if ok.sum() < 8:
        return (np.nan,) * 4
    r, c = np.nonzero(ok)
    x, y = (c + 0.5) * cs, (r + 0.5) * cs
    x, y = x - x.mean(), y - y.mean()
    a = np.stack([np.ones_like(x), x, y], 1)
    bx, *_ = np.linalg.lstsq(a, vx[ok], rcond=None)
    by, *_ = np.linalg.lstsq(a, vy[ok], rcond=None)
    res = np.hypot(vx[ok] - a @ bx, vy[ok] - a @ by)
    return float(bx[0]), float(by[0]), float((bx[1] + by[2]) / 2 * 1000), float(
        np.sqrt((res ** 2).mean()))


def reduce_frame(head, sb, cells, leaves, prev) -> dict:
    out = {k: v for k, v in head.items()}
    step, sigma, rd = head["step"], head["noise_sigma"], max(head["ref_distance"], 1)
    ins = sb["inside"].astype(bool)
    f = {n: sb["f"][ins, i].astype(np.float64) for i, n in enumerate(SB_F)}
    out["n_sb"] = int(ins.sum())
    # texture and noise (source)
    for n in ("luma_variance", "coherence", "bvar_mean", "c_gradient", "c_noise",
              "static_share", "still_share", "still_run"):
        out[f"sb_{n}_mean"] = float(f[n].mean()) if f[n].size else np.nan
    tex = f["bvar_mean"] > TEXTURED_VARIANCE
    out["textured_share"] = float(tex.mean()) if tex.size else np.nan
    out["c_noise_p50"] = pct(f["c_noise"], 50)
    if head["key"] or not ins.any():
        prev.clear()
        return out
    # prediction error at the frame's own reference distance
    z, b = f["zero_sad"], f["best_sad"]
    for n, v in (("zero_sad", z), ("best_sad", b)):
        out[f"{n}_mean"] = float(v.mean())
        out[f"{n}_tex_mean"] = float(v[tex].mean()) if tex.any() else np.nan
        for q in (10, 50, 90):
            out[f"{n}_p{q}"] = pct(v, q)
        out[f"{n}_step"] = float(v.mean() / step) if step > 0 else np.nan
        out[f"{n}_noise"] = float(v.mean() / max(sigma, 0.25))
    out["sad_gain"] = float(1 - b.sum() / z.sum()) if z.sum() > 0 else np.nan
    out["sad_gain_tex"] = float(1 - b[tex].sum() / z[tex].sum()) if tex.any() and z[tex].sum() > 0 else np.nan
    out["best_over_zero_p50"] = pct(b / np.maximum(z, 1e-3), 50)
    out["best_sad_per_dist"] = float(b.mean() / rd)
    out["best_sad_top10"] = top_share(b)
    # residual statistics at the search vector (before quantisation)
    e = f["residual_energy"]
    out["res_mean"] = float(e.mean())
    out["res_p50"], out["res_p90"] = pct(e, 50), pct(e, 90)
    out["res_top10"] = top_share(e)
    out["res_kurt"] = kurtosis(e)
    out["res_rms_step"] = float(np.sqrt(e.mean()) / step) if step > 0 else np.nan
    out["res_over_noise"] = float(e.mean() / max(sigma, 0.25) ** 2)
    out["res_below_step_share"] = float((np.sqrt(e) < step / 8).mean()) if step > 0 else np.nan
    out["res_over_cnoise"] = float(e.mean() / max(f["c_noise"].mean(), 1.0))
    out["c_vector_sad_mean"] = float(f["c_vector_sad"].mean())
    out["c_zero_sad_mean"] = float(f["c_zero_sad"].mean())
    sr = f["second_res"]
    out["second_res_mean"] = float(sr[sr > 0].mean()) if (sr > 0).any() else np.nan
    out["second_over_first"] = float(sr[sr > 0].mean() / max(e[sr > 0].mean(), 1e-3)) if (sr > 0).any() else np.nan
    out["sb_mv_spread"] = float(np.hypot(f["mv_sx"], f["mv_sy"]).mean())
    # the motion grid (8x8 cells)
    sad, vx, vy, cs = field(sb, cells, head)
    ok = np.isfinite(vx)
    ln = np.hypot(vx[ok], vy[ok])
    out["mv_len_mean"], out["mv_len_p50"] = float(ln.mean()), pct(ln, 50)
    out["mv_len_p90"], out["mv_len_max"] = pct(ln, 90), float(ln.max())
    out["mv_len_per_dist"] = float(ln.mean() / rd)
    edges = MV_BINS
    out["mv_zero_share"] = float((ln == 0).mean())
    for lo, hi in zip(edges, edges[1:] + (np.inf,)):
        out[f"mv_bin_{hi:g}"] = float(((ln > lo) & (ln <= hi)).mean())
    tx, ty, zoom, fit_res = affine_fit(vx, vy, cs)
    out.update(gm_tx=tx, gm_ty=ty, gm_zoom=zoom, gm_res=fit_res,
               gm_res_rel=fit_res / max(np.hypot(tx, ty), 0.25))
    dx = np.hypot(vx[:, 1:] - vx[:, :-1], vy[:, 1:] - vy[:, :-1])
    dy = np.hypot(vx[1:] - vx[:-1], vy[1:] - vy[:-1])
    nb = np.concatenate([dx[np.isfinite(dx)], dy[np.isfinite(dy)]])
    out["mv_neigh_diff"] = float(nb.mean()) if nb.size else np.nan
    out["mv_neigh_agree"] = float((nb <= 1).mean()) if nb.size else np.nan
    s = sad[ok]
    out["cell_sad_mean"], out["cell_sad_p90"] = float(s.mean()), pct(s, 90)
    out["cell_sad_top10"] = top_share(s)
    out["cell_sad_kurt"] = kurtosis(s)
    if prev.get("shape") == sad.shape:
        both = ok & prev["ok"]
        if both.sum() > 8:
            a, p = sad[both], prev["sad"][both]
            out["sad_persist"] = float(np.corrcoef(a, p)[0, 1]) if a.std() > 0 and p.std() > 0 else np.nan
            ux, uy = vx[both] / rd, vy[both] / rd
            px, py = prev["vx"][both], prev["vy"][both]
            out["mv_temporal_diff"] = float(np.hypot(ux - px, uy - py).mean())
            num = (ux * px + uy * py).sum()
            den = np.sqrt((ux ** 2 + uy ** 2).sum() * (px ** 2 + py ** 2).sum())
            out["mv_temporal_corr"] = float(num / den) if den > 0 else np.nan
    prev.update(shape=sad.shape, ok=ok, sad=sad, vx=vx / rd, vy=vy / rd)
    # coded leaves (area-weighted)
    if leaves.size:
        area = (1 << leaves["lw"].astype(np.int64)) * (1 << leaves["lh"].astype(np.int64))
        tot = area.sum()
        for name, m in (("intra", 0), ("inter", 1), ("secondary", 2), ("static", 4)):
            out[f"leaf_{name}_share"] = float(area[leaves["mode"] == m].sum() / tot)
        out["leaf_skip_share"] = float(area[leaves["skip"] == 1].sum() / tot)
        inter = (leaves["mode"] == 1) & (leaves["skip"] == 0)
        if inter.any():
            frac = ((leaves["mvx"][inter] % 4) != 0) | ((leaves["mvy"][inter] % 4) != 0)
            out["leaf_subpel_share"] = float((area[inter] * frac).sum() / area[inter].sum())
            out["leaf_mv_len"] = float((area[inter] * np.hypot(leaves["mvx"][inter], leaves["mvy"][inter]) / 4).sum() / area[inter].sum())
        out["leaf_log2_mean"] = float((area * (leaves["lw"] + leaves["lh"]) / 2).sum() / tot)
        out["leaf_qpo_std"] = float(leaves["qpo"].astype(float).std())
        out["leaf_positions"] = float(leaves["pos"].astype(float).mean())
    return out


def reduce_capture(path: Path) -> list[dict]:
    prev: dict = {}
    return [reduce_frame(*rec, prev) for rec in read_frames(path)]


def write_csv(rows: list[dict], out: Path) -> None:
    cols: list[str] = []
    for r in rows:
        cols += [c for c in r if c not in cols]
    with open(out, "w") as fh:
        fh.write(",".join(cols) + "\n")
        for r in rows:
            fh.write(",".join("" if (v := r.get(c)) is None or (isinstance(v, float) and not np.isfinite(v))
                              else (f"{v:.6g}" if isinstance(v, float) else str(v)) for c in cols) + "\n")


def reduce_cmd(a) -> None:
    write_csv(reduce_capture(Path(a.capture)), Path(a.out))


def arm_params(arm: str) -> list[str]:
    import layer_truth
    return list(layer_truth.ARMS[arm])


def strip_arm_params(argv: list[str]) -> list[str]:
    """The job's benchmark command less every `--param` an arm sets (layers.*, rate.cadence*)."""
    out, skip = [], False
    for i, arg in enumerate(argv):
        if skip:
            skip = False
            continue
        if arg == "--param" and (argv[i + 1].startswith("layers.")
                                 or argv[i + 1].startswith("rate.cadence_")):
            skip = True
            continue
        out.append(arg)
    return out


def code_one(binary: str, store: str, out: Path, item) -> str:
    name, argv, clip = item
    if (out / f"{name}.done").exists():
        return name
    stream, cap = out / f"{name}.stream", out / f"{name}.bin"
    paths = {"{INPUT}": "/dev/stdin", "{OUTPUT}": str(stream)}
    args = [paths.get(x, x) for x in argv] + [
        "--frame-stats", str(cap), "--structure-log", str(out / f"{name}.structure.csv"),
        "--rate-log", str(out / f"{name}.rate.csv")]
    cmd = f"zstd -qdc {store}/{clip}.yuv.zst | nice -n 19 {binary} " + " ".join(
        f"'{x}'" for x in args)
    done = subprocess.run(["bash", "-c", cmd], capture_output=True, text=True)
    if done.returncode:
        return f"FAILED {name}: {done.stderr[-300:]}"
    digest = hashlib.sha256(stream.read_bytes()).hexdigest()
    stream.unlink()
    try:
        write_csv(reduce_capture(cap), out / f"{name}.frames.csv")
    except Exception as error:  # noqa: BLE001 - one bad capture must not stop the run
        return f"FAILED {name}: reduce {error!r}"
    finally:
        cap.unlink()
    (out / f"{name}.done").write_text(digest + "\n")
    return name


def box(a) -> None:
    items = json.loads(Path(a.jobs).read_text())
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    store = str(Path.home() / "nanocodec-data/work/pool-ab/clips-150")
    failed = 0
    with cf.ThreadPoolExecutor(a.workers) as pool:
        for i, line in enumerate(pool.map(lambda it: code_one(a.binary, store, out, it), items)):
            if line.startswith("FAILED"):
                failed += 1
                print(line, flush=True)
            if i % 50 == 0:
                print(f"{i}/{len(items)}", flush=True)
    print(f"done, {failed} failed", flush=True)


def logs(a) -> None:
    """The arm's capture of every base job of a pool_ab run, coded on the build box."""
    import layer_truth
    jobs = json.loads((a.run / "jobs.json").read_text())
    base = [j for j in jobs if not j["family"].endswith("~cand")]
    params = arm_params(a.arm) + a.param
    tag = a.tag or a.arm
    items = [(f"{tag}__{layer_truth.safe(j['id'])}",
              [*strip_arm_params(j["argv"][1:]), *(x for p in params for x in ("--param", p))],
              j["input"]) for j in base]
    done = a.out / tag
    items = [it for it in items if not (done / f"{it[0]}.done").exists()]
    if not items:
        check_dir(done, [f"{tag}__{layer_truth.safe(j['id'])}" for j in base])
        return
    # unique per output directory and arm: parallel captures of several codecs share the box
    rel = f"remote-out/layer-capture/{a.out.name}-{tag}"
    plan = REPO / "remote-out" / f"layer-capture-{a.out.name}-{tag}.json"
    plan.parent.mkdir(exist_ok=True)
    plan.write_text(json.dumps(items))
    print(f"plan: {len(items)} capture encodes of arm {a.arm} ({tag}) on the build box", flush=True)
    # the capture build is this worktree's own gate build on the box
    command = [str(Path.home() / "nanocodec-data/bin/nc-remote"), "run", "--expect-minutes",
               str(a.expect_minutes), *(["--justify", a.justify] if a.justify else []),
               "--data", str(plan), "--fetch", rel, "--",
               # a private copy: another job of this worktree may rebuild the target meanwhile
               f"rm -rf -- {rel} && cargo build --profile gate -p nanocodec-cli -q && "
               f"mkdir -p {rel} && cp target/gate/nanocodec {rel}.bin && "
               f"python3 tools/dev/layer_capture.py box --jobs {plan.relative_to(REPO)} "
               f"--out {rel} --binary $PWD/{rel}.bin --workers {a.workers}"]
    if subprocess.run(command, cwd=REPO).returncode:
        raise SystemExit(f"CAPTURE FAILED {a.out.name} {tag}: the box job failed or was refused")
    a.out.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsync", "-a", f"{REPO / rel}/", f"{a.out}/{tag}/"], check=True)
    subprocess.run(["rm", "-r", "--", str(REPO / rel)], check=True)
    check_dir(done, [f"{tag}__{layer_truth.safe(j['id'])}" for j in base])


#: Columns every reduced capture must hold (a reader relies on them).
REQUIRED = ("frame", "key", "temporal_layer", "ref_distance", "step", "best_sad_mean",
            "res_mean", "mv_len_mean", "leaf_intra_share")


def check_dir(directory: Path, names: list[str]) -> None:
    """The manifest check: every expected encode has its stream digest, a non-empty reduced
    capture with the required columns and every frame, and its structure and rate logs; any
    gap names the missing encodes and stops (partial data never flows on)."""
    bad = []
    for name in names:
        frames = directory / f"{name}.frames.csv"
        if not (directory / f"{name}.done").exists() or not frames.exists():
            bad.append(f"{name}: not captured")
            continue
        with open(frames) as fh:
            header = fh.readline().strip().split(",")
            rows = sum(1 for _ in fh)
        missing = [c for c in REQUIRED if c not in header]
        if missing or rows < 2:
            bad.append(f"{name}: {rows} rows, missing columns {missing}")
        for kind in ("structure", "rate"):
            if not (directory / f"{name}.{kind}.csv").exists():
                bad.append(f"{name}: no {kind} log")
    if bad:
        print("\n".join(bad[:20]))
        raise SystemExit(f"CAPTURE INCOMPLETE {directory}: {len(bad)} of {len(names)} encodes "
                         "missing or damaged (run again for the rest)")
    print(f"CAPTURE COMPLETE {directory}: {len(names)} encodes")


def check(a) -> None:
    import layer_truth
    jobs = json.loads((a.run / "jobs.json").read_text())
    check_dir(a.dir, [f"{a.tag}__{layer_truth.safe(j['id'])}" for j in jobs
                      if not j["family"].endswith("~cand")])


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("reduce")
    r.add_argument("capture")
    r.add_argument("out")
    b = sub.add_parser("box")
    b.add_argument("--jobs", required=True)
    b.add_argument("--out", required=True)
    b.add_argument("--binary", required=True)
    b.add_argument("--workers", type=int, default=44)
    lg = sub.add_parser("logs")
    lg.add_argument("run", type=Path)
    lg.add_argument("--arm", required=True)
    lg.add_argument("--tag")
    lg.add_argument("--param", action="append", default=[])
    lg.add_argument("--out", type=Path, required=True)
    lg.add_argument("--workers", type=int, default=44)
    lg.add_argument("--expect-minutes", type=int, default=15)
    lg.add_argument("--justify", help="nc-remote's reason for a job over 15 min")
    ck = sub.add_parser("check")
    ck.add_argument("run", type=Path)
    ck.add_argument("dir", type=Path)
    ck.add_argument("--tag", required=True)
    a = p.parse_args()
    {"reduce": reduce_cmd, "box": box, "logs": logs, "check": check}[a.command](a)


if __name__ == "__main__":
    main()
