#!/usr/bin/env python3
"""Can the coarse (quarter-level) search tell from inside its first window which way the
motion lies? And does the owner's coarse-space walk (add one adjacent coarse tile on the
best-looking side, repeat while it improves) reach the wide scan's answer? Evidence for the
analysis redesign (docs/analysis/analysis-skip-holistic-2026-12-03.md section 6); it changes
nothing.

    python3 tools/dev/coarse_walk.py run [--json OUT] [--clips a,b] [--device cuda]

Inputs: the 2026-12-03 dataset (`me_closed_loop.DATASET`: oracle frames, records) and the
sources. As the encoder's HME does, the coarse level is the SOURCE downscaled twice by 2x2
rounded means, searched against the reference frame's source at the same level. Per oracle
frame and per block (a 64x64 superblock = 16x16 coarse block; a 16x16 = 4x4 coarse block)
the coarse SAD of every position within +-32 d x +-16 d coarse samples (the oracle's
+-128 d x +-64 d luma; d = reference distance) is computed on the GPU. The *wide* answer is
that map's minimum.

The first window is centred on the best of zero, last frame's HME vector at this superblock
(scaled to the distance) and last frame's camera vector, as today's centre; its half-sizes
(wx, wy) are `WINDOWS`: today's 16 x 4, a small 4 x 1, a single ring 1 x 1. A block is
*outside* when the wide minimum beats the window's by more than max(2 %, `ABS` per sample).

Measured per window, pooled, by content class and by distance:
- edge: the window's minimum on the window's edge (precision for outside / false alarm);
- direction: the side picked by (i) where the minimum lies (the centre-to-minimum direction,
  a third of the half-size as dead zone) and (ii) the SAD gradient across the window (mean of
  the left third against the right third, top against bottom), against the true side
  (8 ways, and the dominant axis of 4), against chance;
- walk (rule E): while the minimum of the searched area lies on its edge, add the adjacent
  tile on that side (`tile` reading: a tile the size of the first window; `step` reading:
  the window moved one coarse step, i.e. one new row or column), up to `MAX_TILES`; reached
  when the walk's minimum is within the outside margin of the wide one; positions spent; led
  away when the walk stops short of the wide answer.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import me_closed_loop as cl  # noqa: E402
import me_policy as mp  # noqa: E402

#: The coarse level's scale (luma samples per coarse sample).
SCALE = 4
#: The wide range per frame of distance, coarse samples (the oracle's, / SCALE).
RANGE_X, RANGE_Y = 32, 16
#: First windows: half-sizes (wx, wy) in coarse samples.
WINDOWS = {"today 33x9": (16, 4), "small 9x3": (4, 1), "ring 3x3": (1, 1)}
#: Outside margin: the wide minimum beats the window's by more than 2 % and this per sample.
SHARE, ABS = 0.02, 1.0
#: Walk bound (tiles or steps added).
MAX_TILES = {"tile": 8, "step": 32}
#: Block sides at the coarse level: superblock (64 luma) and macroblock (16 luma).
LEVELS = {"sb64": 16, "mb16": 4}


def downscale(plane: np.ndarray) -> np.ndarray:
    """One 2x2 rounded-mean level (`nc_dsp` `downscale_2x`)."""
    h, w = plane.shape[0] // 2 * 2, plane.shape[1] // 2 * 2
    p = plane[:h, :w].astype(np.uint16)
    return ((p[0::2, 0::2] + p[1::2, 0::2] + p[0::2, 1::2] + p[1::2, 1::2] + 2) >> 2) \
        .astype(np.uint8)


def coarse(plane: np.ndarray) -> np.ndarray:
    return downscale(downscale(plane))


def maps(src, ref, rx: int, ry: int, sides: dict[str, int], t) -> dict[str, object]:
    """Per level, the coarse SAD of every block at every position: [rows, cols, 2ry+1, 2rx+1]
    int32 (edges replicated)."""
    h, w = src.shape
    pad = t.nn.functional.pad(ref[None, None].float(), (rx, rx, ry, ry), mode="replicate")
    pad = pad[0, 0].to(t.int16)
    nx = 2 * rx + 1
    out = {}
    for name, side in sides.items():
        rows, cols = h // side, w // side
        out[name] = t.empty((rows, cols, 2 * ry + 1, nx), dtype=t.int32, device=src.device)
    for dy in range(2 * ry + 1):
        windows = pad[dy:dy + h].unfold(1, w, 1)                       # [h, nx, w]
        diff = (src[:, None, :] - windows).abs().to(t.int32)
        for name, side in sides.items():
            rows, cols = h // side, w // side
            d = diff[:rows * side, :, :cols * side]
            out[name][:, :, dy, :] = d.reshape(rows, side, nx, cols, side).sum(dim=(1, 4)) \
                .permute(0, 2, 1)
        del diff
    return out


def window_min(m, cy, cx, wy, wx, t):
    """Minimum of each block's map within its window [cy-wy..cy+wy] x [cx-wx..cx+wx] (map
    indices; `cy`, `cx` [B]): (sad, y, x)."""
    B, ny, nx = m.shape
    ys = t.arange(ny, device=m.device)[None, :, None]
    xs = t.arange(nx, device=m.device)[None, None, :]
    inside = ((ys - cy[:, None, None]).abs() <= wy) & ((xs - cx[:, None, None]).abs() <= wx)
    v = t.where(inside, m, t.iinfo(t.int32).max).reshape(B, -1)
    s, at = v.min(dim=1)
    return s, at // nx, at % nx


def sign_dead(v, dead):
    return t_sign(v) * (v.abs() > dead)


def t_sign(v):
    return (v > 0).long() - (v < 0).long()


def walk(m, cy, cx, wy, wx, reading: str, t):
    """Rule E from the first window: (sad, y, x, positions, tiles) per block."""
    B, ny, nx = m.shape
    dev = m.device
    ys = t.arange(ny, device=dev)[None, :, None]
    xs = t.arange(nx, device=dev)[None, None, :]
    searched = ((ys - cy[:, None, None]).abs() <= wy) & ((xs - cx[:, None, None]).abs() <= wx)
    big = t.iinfo(t.int32).max
    flat = lambda mask: t.where(mask, m, big).reshape(B, -1)
    s, at = flat(searched).min(dim=1)
    by, bx = at // nx, at % nx
    ty, tx = cy.clone(), cx.clone()           # the last tile's centre
    pos = searched.reshape(B, -1).sum(1).float()
    tiles = t.zeros(B, dtype=t.long, device=dev)
    active = t.ones(B, dtype=t.bool, device=dev)
    for _ in range(MAX_TILES[reading]):
        # The minimum on the last tile's edge, on a side not past the range: step that way.
        sy = t.where((by - ty) == wy, 1, t.where((by - ty) == -wy, -1, 0)) if wy else \
            t.zeros_like(by)
        sx = t.where((bx - tx) == wx, 1, t.where((bx - tx) == -wx, -1, 0))
        if reading == "tile":
            ny_, nx_ = ty + sy * (2 * wy + 1), tx + sx * (2 * wx + 1)
        else:
            ny_, nx_ = ty + sy, tx + sx
        move = active & ((sy != 0) | (sx != 0))
        ny_ = ny_.clamp(wy, ny - 1 - wy)
        nx_ = nx_.clamp(wx, nx - 1 - wx)
        move = move & ((ny_ != ty) | (nx_ != tx))
        if not move.any():
            break
        tile = ((ys - ny_[:, None, None]).abs() <= wy) & ((xs - nx_[:, None, None]).abs() <= wx)
        new = tile & ~searched & move[:, None, None]
        pos += new.reshape(B, -1).sum(1)
        searched |= new
        s2, at2 = flat(searched).min(dim=1)
        better = move & (s2 < s)
        tiles += move
        s = t.where(better, s2, s)
        by = t.where(better, at2 // nx, by)
        bx = t.where(better, at2 % nx, bx)
        ty = t.where(move, ny_, ty)
        tx = t.where(move, nx_, tx)
        active = better
    return s, by, bx, pos, tiles


def frame_tables(name: str, a, t, out: dict) -> None:
    o = mp.load_one(a.oracle_dir / f"{name}.oracle.npz")
    rec = dict(np.load(a.records_dir / f"{name}.npz", allow_pickle=True))
    w, h = int(rec["width"]), int(rec["height"])
    frames = [int(f) for f in o["frame"][:, 0, 0]]
    dists = [int(d) for d in o["distance"][:, 0, 0]]
    src = cl.read_luma(a.clip_dir / f"{name}.yuv.zst", w, h,
                       sorted(set(frames) | {f - d for f, d in zip(frames, dists)}))
    index = [int(i) for i in rec["frame_index"]]
    klass = str(rec["content_class"]) or "-"
    for f, d in zip(frames, dists):
        prev = max((i for i in index if i < f), default=None)
        cur = t.as_tensor(coarse(src[f]).astype(np.int16), device=a.device)
        ref = t.as_tensor(coarse(src[f - d]).astype(np.int16), device=a.device)
        hq, wq = cur.shape[0] // 16 * 16, cur.shape[1] // 16 * 16
        cur, ref = cur[:hq, :wq], ref[:hq, :wq]
        rx, ry = RANGE_X * d, RANGE_Y * d
        level_maps = maps(cur, ref, rx, ry, LEVELS, t)
        for level, side in LEVELS.items():
            m4 = level_maps[level]
            rows, cols = m4.shape[:2]
            m = m4.reshape(rows * cols, 2 * ry + 1, 2 * rx + 1)
            per = side * side
            # Centres: zero, last frame's HME vector and camera at the block's superblock.
            cands = [np.zeros((rows, cols, 2))]
            if prev is not None:
                g = cl.grid(rec, prev, hq * SCALE // 16, wq * SCALE // 16,
                            "sb_analysis_search", 0).astype(np.float64)
                k = side * SCALE // 16                       # macroblocks a block side
                g = g[::k, ::k][:rows, :cols]
                prev_d = max(int(rec["frame_reference_distance"][index.index(prev)]), 1)
                cands.append(np.rint(g[..., [4, 5]] * d / prev_d / SCALE))   # last HME vector
                cands.append(np.rint(g[..., [6, 7]] / SCALE))                # camera
            cand = t.as_tensor(np.stack(cands, 2).reshape(rows * cols, -1, 2), device=a.device,
                               dtype=t.long)
            cx = (cand[..., 0] + rx).clamp(0, 2 * rx)
            cy = (cand[..., 1] + ry).clamp(0, 2 * ry)
            b = t.arange(rows * cols, device=a.device)[:, None]
            csad = m[b, cy, cx]
            pick = csad.argmin(1, keepdim=True)
            cx, cy = cx.gather(1, pick)[:, 0], cy.gather(1, pick)[:, 0]
            wide, wat = m.reshape(rows * cols, -1).min(1)
            wide_y, wide_x = wat // (2 * rx + 1), wat % (2 * rx + 1)
            for wname, (wx, wy) in WINDOWS.items():
                ccx = cx.clamp(wx, 2 * rx - wx)
                ccy = cy.clamp(wy, 2 * ry - wy)
                s, by, bx = window_min(m, ccy, ccx, wy, wx, t)
                margin = t.maximum(SHARE * s.float(), t.full_like(s.float(), ABS * per))
                outside = wide.float() < s.float() - margin
                edge = ((bx - ccx).abs() == wx) | (((by - ccy).abs() == wy) & (wy > 0))
                dx_t, dy_t = wide_x - ccx, wide_y - ccy
                tx = t.where(dx_t.abs() > wx, t_sign(dx_t), 0)
                ty = t.where(dy_t.abs() > wy, t_sign(dy_t), 0)
                facing = edge & (((bx - ccx) * tx > 0) & ((bx - ccx).abs() == wx) |
                                 ((by - ccy) * ty > 0) & ((by - ccy).abs() == wy))
                # (i) centre-to-minimum direction, a third of the half-size dead.
                px = sign_dead(bx - ccx, wx / 3)
                py = sign_dead(by - ccy, wy / 3) if wy else t.zeros_like(by)
                # (ii) gradient: thirds of the window.
                ys = t.arange(2 * ry + 1, device=a.device)[None, :, None]
                xs = t.arange(2 * rx + 1, device=a.device)[None, None, :]
                inwin = ((ys - ccy[:, None, None]).abs() <= wy) & \
                    ((xs - ccx[:, None, None]).abs() <= wx)
                rel_x = xs - ccx[:, None, None]
                rel_y = ys - ccy[:, None, None]
                third_x = max(1, (2 * wx + 1) // 3)
                third_y = max(1, (2 * wy + 1) // 3)

                def mean_of(mask):
                    mm = (inwin & mask).float()
                    return (m.float() * mm).sum((1, 2)) / mm.sum((1, 2)).clamp(min=1)
                left, right = mean_of(rel_x < -wx + third_x), mean_of(rel_x > wx - third_x)
                top, bottom = mean_of(rel_y < -wy + third_y), mean_of(rel_y > wy - third_y)
                gx = t.where((left - right).abs() > 0.02 * (left + right) / 2,
                             t.where(right < left, 1, -1), 0)
                gy = t.where((top - bottom).abs() > 0.02 * (top + bottom) / 2,
                             t.where(bottom < top, 1, -1), 0) if wy else t.zeros_like(gx)
                dom_x = (dx_t.abs().float() - wx) / (wx + 0.5) >= \
                    (dy_t.abs().float() - wy) / (wy + 0.5)

                def right4(qx, qy):
                    return t.where(dom_x, (qx == tx) & (tx != 0), (qy == ty) & (ty != 0))
                key_groups = ["all", f"class:{klass}", f"d{d}"]
                lines = {}
                lines["blocks"] = t.ones_like(outside)
                lines["outside"] = outside
                lines["edge_out"] = edge & outside
                lines["facing_out"] = facing & outside
                lines["edge_in"] = edge & ~outside
                lines["min8_out"] = outside & (px == tx) & (py == ty)
                lines["min4_out"] = outside & right4(px, py)
                lines["grad8_out"] = outside & (gx == tx) & (gy == ty)
                lines["grad4_out"] = outside & right4(gx, gy)
                lines["window_pos"] = t.full_like(s.float(), (2 * wx + 1) * (2 * wy + 1))
                for reading in ("tile", "step"):
                    s2, _, _, p2, k2 = walk(m, ccy, ccx, wy, wx, reading, t)
                    reached = s2.float() <= wide.float() + margin
                    lines[f"{reading}_reached_out"] = outside & reached
                    lines[f"{reading}_pos_out"] = p2 * outside
                    lines[f"{reading}_tiles_out"] = k2 * outside
                    lines[f"{reading}_pos_in"] = p2 * ~outside
                    lines[f"{reading}_tiles_in"] = k2 * ~outside
                    lines[f"{reading}_one_tile_out"] = outside & reached & (k2 == 1)
                    # Led away: walked and stopped short of the wide answer.
                    lines[f"{reading}_led_away"] = outside & ~reached & (k2 > 0)
                for g in key_groups:
                    tab = out.setdefault(f"{level}|{wname}|{g}", {})
                    for k_, v in lines.items():
                        tab[k_] = tab.get(k_, 0.0) + float(v.float().sum())
        del level_maps


def print_table(out: dict, group: str) -> None:
    print(f"{'level':5s} {'window':11s} {'group':18s} {'out%':>5s} {'edge|out':>8s} "
          f"{'face|out':>8s} {'edge|in':>7s} {'min8':>5s} {'min4':>5s} {'grd8':>5s} "
          f"{'grd4':>5s} {'tile reach':>10s} {'tiles':>5s} {'pos':>6s} {'step reach':>10s} "
          f"{'pos':>6s} {'led':>5s}")
    for key in sorted(out):
        level, wname, g = key.split("|")
        if group != "*" and g != group:
            continue
        L = out[key]
        n, no = L["blocks"], max(L["outside"], 1)
        ni = max(n - L["outside"], 1)
        print(f"{level:5s} {wname:11s} {g:18s} {100 * L['outside'] / n:5.1f} "
              f"{100 * L['edge_out'] / no:8.1f} {100 * L['facing_out'] / no:8.1f} "
              f"{100 * L['edge_in'] / ni:7.1f} {100 * L['min8_out'] / no:5.1f} "
              f"{100 * L['min4_out'] / no:5.1f} {100 * L['grad8_out'] / no:5.1f} "
              f"{100 * L['grad4_out'] / no:5.1f} {100 * L['tile_reached_out'] / no:10.1f} "
              f"{L['tile_tiles_out'] / no:5.2f} {L['tile_pos_out'] / no:6.0f} "
              f"{100 * L['step_reached_out'] / no:10.1f} {L['step_pos_out'] / no:6.0f} "
              f"{100 * L['tile_led_away'] / no:5.1f}")


def run(a) -> None:
    import torch
    torch.set_num_threads(1)
    if a.device.startswith("cuda"):
        torch.cuda.set_per_process_memory_fraction(cl.GPU_MEMORY)
    names = sorted(p.name[:-len(".oracle.npz")] for p in a.oracle_dir.glob("*.oracle.npz"))
    if a.clips:
        names = [n for n in names if n in a.clips]
    state = json.loads(a.json.read_text()) if a.json and a.json.exists() else {}
    out, done = state.get("tables", {}), set(state.get("clips", []))
    with torch.no_grad():
        for name in names:
            if name in done:
                continue
            frame_tables(name, a, torch, out)
            done.add(name)
            print(f"{name}: done", flush=True)
            if a.json:
                # Saved after every clip: a partial run reports, a restart resumes.
                a.json.write_text(json.dumps({"tables": out, "clips": sorted(done)}))
            if a.device.startswith("cuda"):
                torch.cuda.empty_cache()
    for g in ("all", "d1", "d2", "d4"):
        print_table(out, g)
    print_table(out, "*")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("--oracle-dir", type=Path, default=cl.DATASET / "oracle")
    r.add_argument("--records-dir", type=Path, default=cl.DATASET / "records")
    r.add_argument("--clip-dir", type=Path, default=cl.CLIP_DIR)
    r.add_argument("--clips", type=lambda s: s.split(","))
    r.add_argument("--device", default="cuda")
    r.add_argument("--json", type=Path)
    q = sub.add_parser("report")
    q.add_argument("json", type=Path)
    a = p.parse_args(argv)
    if a.command == "run":
        run(a)
    else:
        state = json.loads(a.json.read_text())
        out = state["tables"]
        print(f"{len(state['clips'])} clips")
        for g in ("all", "d1", "d2", "d4"):
            print_table(out, g)
        print_table(out, "*")


if __name__ == "__main__":
    main()
