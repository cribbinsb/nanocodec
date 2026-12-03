#!/usr/bin/env python3
"""Closed-loop replay of the analysis motion-search policies on real pixels: each 16x16 block
is decided in raster dependency order (anti-diagonal waves), its spatial predictors and its
vector predictor are the policy's OWN earlier results, and a block that fell back to today's
search hands today's vector on to its neighbours. Evidence for the analysis + skip redesign
(docs/analysis/analysis-skip-holistic-2026-12-03.md section 6); it changes nothing.

    python3 tools/dev/me_closed_loop.py run ORACLE_DIR [--clip-dir DIR] [--json OUT]
        [--device cuda] [--clips a,b]

ORACLE_DIR holds `mv_range.py` outputs (`NAME.oracle.npz`, `NAME.recon.yuv.zst`); the
sources are `--clip-dir/NAME.yuv.zst`. For every oracle frame the 8x8 whole-sample SAD of
every position within +-`WINDOW_X` x +-`WINDOW_Y` (fixed, every distance) against the
reference's reconstruction is computed once on the GPU; 16x16, 32x32 and 64x64 SADs are its
sums. A position outside the window is clamped to its edge (the window is the replay's
limit: at distance 4 the oracle's best lies outside it for some blocks, counted in
`outside`).

Per block a policy (`Policy`):
1. free stage: SADs at zero (pre-analysis', already paid), co-located (last frame's field,
   today's: the replay is closed in space, open in time), camera, and the policy's own left,
   top and top-right vectors; the best is p*;
2. dense refinement radius `refine` around p*;
3. recovery where the SAD exceeds `trigger` x the median of the policy's own neighbours'
   SADs (at least `floor` per sample): `square` (window radius `steps`), `walk` (descent:
   the 3x3 around the best, moving while it improves, up to `steps` moves), or `line` (the
   owner's walk in the direction of motion: doubling steps along p*'s direction, or the best
   neighbour's where p* is zero, while it improves, then a descent of 2 moves);
   `scaled` multiplies `steps` by the reference distance;
4. `fallback` "today": where still over the trigger, today's search (its recorded vector, at
   today's cost for the block's recorded path).

J = SAD + sqrt(lambda) x H.264 mvd bins against the median of the policy's own left, top and
top-right vectors (today's: against today's). The J-oracle is the window's minimum of
SAD + sqrt(lambda) x bits against today's predictor: a block whose SAD-oracle beats today but
whose J-oracle does not is the exhaustive search fitting noise, not a miss.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import me_policy as mp  # noqa: E402

#: The replay's window, luma samples either side (every distance).
WINDOW_X, WINDOW_Y = 96, 48
#: Block sides.
MB, CELL = 16, 8
#: Rows of positions per GPU batch (memory: rows x width x (2 WINDOW_X + 1) int16).
BATCH_ROWS = 4
#: Default clip directory (`fit_gate.DEV_CLIPS`).
CLIP_DIR = Path.home() / "nanocodec-data" / "bench" / "devscreen" / "clips"
GPU_MEMORY = 0.33


@dataclass(frozen=True)
class Policy:
    name: str
    refine: int
    trigger: float
    floor: float
    recover: str          # "none" | "square" | "walk" | "line"
    steps: int
    fallback: bool
    scaled: bool = False


POLICIES = (
    Policy("vf", 0, 1.5, 4.0, "none", 0, True),
    Policy("vf-walk", 0, 1.5, 4.0, "walk", 3, True),
    Policy("vf-line", 0, 1.5, 4.0, "line", 4, True),
    Policy("med-square", 0, 1.25, 4.0, "square", 2, True),
    Policy("med-walk", 0, 1.25, 4.0, "walk", 4, True),
    Policy("med-line", 0, 1.25, 4.0, "line", 5, True),
    Policy("med-walk-scaled", 0, 1.25, 4.0, "walk", 4, True, True),
    Policy("med-walk-nofb", 0, 1.25, 4.0, "walk", 4, False),
    Policy("slow-square", 1, 1.25, 4.0, "square", 4, True),
    Policy("slow-square-scaled", 1, 1.25, 4.0, "square", 4, True, True),
    Policy("slow-walk", 1, 1.25, 4.0, "walk", 8, True),
    Policy("slow-line", 1, 1.25, 4.0, "line", 6, True),
    Policy("slow-line-scaled", 1, 1.25, 4.0, "line", 6, True, True),
    Policy("slow-walk-nofb", 1, 1.25, 4.0, "walk", 8, False),
)


def read_luma(path: Path, w: int, h: int, frames: list[int]) -> dict[int, np.ndarray]:
    raw = subprocess.run(["zstd", "-dcq", str(path)], capture_output=True, check=True).stdout
    size = w * h * 3 // 2
    return {f: np.frombuffer(raw, np.uint8, w * h, f * size).reshape(h, w) for f in frames}


def surface(src, ref, torch):
    """8x8 SADs of every position, [rows8, cols8, 2 WINDOW_Y + 1, 2 WINDOW_X + 1] int32."""
    h, w = src.shape
    pad = torch.nn.functional.pad(ref[None, None].float(), (WINDOW_X, WINDOW_X, WINDOW_Y,
                                                            WINDOW_Y), mode="replicate")
    pad = pad[0, 0].to(torch.int16)
    rows, cols, nx = h // CELL, w // CELL, 2 * WINDOW_X + 1
    out = torch.empty((rows, cols, 2 * WINDOW_Y + 1, nx), dtype=torch.int32, device=src.device)
    for y0 in range(0, 2 * WINDOW_Y + 1, BATCH_ROWS):
        for dy in range(y0, min(y0 + BATCH_ROWS, 2 * WINDOW_Y + 1)):
            band = pad[dy:dy + h]
            windows = band.unfold(1, w, 1)                    # [h, nx, w]
            diff = (src[:, None, :] - windows).abs().to(torch.int32)
            out[:, :, dy, :] = diff.reshape(rows, CELL, nx, cols, CELL).sum(dim=(1, 4)) \
                .permute(0, 2, 1)
            del diff
    return out


def merge4(s, torch):
    """A surface of blocks twice the side: the sum of each 2x2 of children."""
    r, c = s.shape[0] // 2 * 2, s.shape[1] // 2 * 2
    s = s[:r, :c]
    return s[0::2, 0::2] + s[1::2, 0::2] + s[0::2, 1::2] + s[1::2, 1::2]


class Frame:
    """One frame's 16x16 surface, flat over blocks, and the lookups the replay makes."""

    def __init__(self, s16, torch):
        self.t = torch
        self.rows, self.cols = s16.shape[:2]
        self.ny, self.nx = s16.shape[2:]
        self.flat = s16.reshape(self.rows * self.cols, -1)

    def sad(self, blocks, mv):
        """SAD of `blocks` (flat indices) at vectors `mv` [n, 2] (clamped to the window)."""
        x = mv[:, 0].clamp(-WINDOW_X, WINDOW_X) + WINDOW_X
        y = mv[:, 1].clamp(-WINDOW_Y, WINDOW_Y) + WINDOW_Y
        return self.flat[blocks, y * self.nx + x].long()


def median3(a, b, c, t):
    return t.maximum(t.minimum(a, b), t.minimum(t.maximum(a, b), c))


def waves(rows: int, cols: int) -> list[np.ndarray]:
    """Blocks in dependency order: wave x + 2y holds every block whose left, top and
    top-right neighbours are in earlier waves."""
    y, x = np.mgrid[0:rows, 0:cols]
    key = (x + 2 * y).ravel()
    return [np.flatnonzero(key == k) for k in range(key.max() + 1)]


NEIGHBOURS_8 = [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]


def best_of(frame, blocks, mvs, t):
    """The lowest SAD among candidate vectors `mvs` [k, n, 2]: (mv, sad)."""
    sads = t.stack([frame.sad(blocks, m) for m in mvs])
    i = sads.argmin(dim=0)
    idx = t.arange(blocks.numel(), device=blocks.device)
    return t.stack(list(mvs))[i, idx], sads[i, idx]


def descent(frame, blocks, mv, sad, moves, t):
    """Up to `moves` (tensor [n] or int) moves of the 3x3 descent; positions spent per block."""
    n = blocks.numel()
    moves = t.as_tensor(moves, device=blocks.device).expand(n)
    active = moves > 0
    cost = t.zeros(n, device=blocks.device)
    first = True
    for step in range(int(moves.max().item()) if n else 0):
        if not active.any():
            break
        offs = t.tensor(NEIGHBOURS_8, device=blocks.device)
        cand = mv[None] + offs[:, None, :]
        new_mv, new_sad = best_of(frame, blocks, cand, t)
        cost += active * (8.0 if first else 5.0)
        first = False
        better = active & (new_sad < sad)
        mv = t.where(better[:, None], new_mv, mv)
        sad = t.where(better, new_sad, sad)
        active = better & (moves > step + 1)
    return mv, sad, cost


def line(frame, blocks, mv, sad, direction, steps, t):
    """Doubling steps from `mv` along `direction` while the SAD improves, then a 2-move
    descent: the owner's walk in the direction of motion."""
    n = blocks.numel()
    cost = t.zeros(n, device=blocks.device)
    active = (direction != 0).any(dim=1)
    step = t.ones(n, dtype=mv.dtype, device=blocks.device)
    steps = t.as_tensor(steps, device=blocks.device).expand(n)
    for k in range(int(steps.max().item()) if n else 0):
        if not active.any():
            break
        cand = mv + direction * step[:, None]
        s = frame.sad(blocks, cand)
        cost += active
        better = active & (s < sad)
        mv = t.where(better[:, None], cand, mv)
        sad = t.where(better, s, sad)
        step = step * 2
        active = better & (steps > k + 1)
    mv, sad, c = descent(frame, blocks, mv, sad, 2, t)
    return mv, sad, cost + c


def replay(frame, p: Policy, cands, distance: int, today_mv, today_cost, t) -> dict:
    """One frame under policy `p`: per block vector, SAD, positions, recovered, fell back."""
    dev = cands.device
    n = frame.rows * frame.cols
    mv = t.zeros((n, 2), dtype=t.long, device=dev)
    sad = t.zeros(n, dtype=t.long, device=dev)
    cost = t.zeros(n, device=dev)
    recovered = t.zeros(n, dtype=t.bool, device=dev)
    fell = t.zeros(n, dtype=t.bool, device=dev)
    present = t.zeros(n, dtype=t.bool, device=dev)
    cols = frame.cols
    scale = distance if p.scaled else 1
    for wave in waves(frame.rows, frame.cols):
        b = t.as_tensor(wave, device=dev)
        x, y = b % cols, b // cols
        nb = {"left": (x > 0, b - 1), "top": (y > 0, b - cols),
              "top_right": ((y > 0) & (x < cols - 1), b - cols + 1)}
        spatial, nsad = [], []
        for ok, i in nb.values():
            i = t.where(ok, i, b)
            spatial.append(t.where(ok[:, None], mv[i], 0))
            nsad.append(t.where(ok & present[i], sad[i], -1))
        free = [t.zeros_like(spatial[0]), cands[b, mp.COLOCATED], cands[b, mp.CAMERA], *spatial]
        stack = t.stack(free)
        # Distinct non-zero positions beyond pre-analysis' zero.
        c = t.zeros(b.numel(), device=dev)
        for k in range(1, len(free)):
            dup = (stack[k] == 0).all(-1)
            for j in range(1, k):
                dup |= (stack[k] == stack[j]).all(-1)
            c += ~dup
        best_mv, best_sad = best_of(frame, b, stack, t)
        if p.refine:
            r = p.refine
            offs = t.tensor([(dx, dy) for dy in range(-r, r + 1) for dx in range(-r, r + 1)],
                            device=dev)
            best_mv, best_sad = best_of(frame, b, best_mv[None] + offs[:, None], t)
            c += (2 * r + 1) ** 2 - 1
        known = t.stack(nsad)
        valid = known >= 0
        med = t.where(valid, known, 0).float()
        cnt = valid.sum(0).clamp(min=1)
        # The median of the known neighbours (mean of two, the one alone, else the floor).
        expected = t.where(valid.sum(0) == 3, median3(*med, t),
                           med.sum(0) / cnt).clamp(min=p.floor * 256)
        bad = best_sad > p.trigger * expected
        if p.recover != "none" and bad.any():
            i = bad.nonzero().squeeze(1)
            bi, m0, s0 = b[i], best_mv[i], best_sad[i]
            steps = p.steps * scale
            if p.recover == "square":
                r = min(steps, 16)
                grid = t.stack(t.meshgrid(t.arange(-r, r + 1, device=dev),
                                          t.arange(-r, r + 1, device=dev), indexing="xy"),
                               -1).reshape(-1, 2)
                m1, s1 = best_of(frame, bi, m0[None] + grid[:, None], t)
                c1 = t.full((i.numel(),), float((2 * r + 1) ** 2 - (2 * p.refine + 1) ** 2),
                            device=dev)
            elif p.recover == "walk":
                m1, s1, c1 = descent(frame, bi, m0, s0, steps, t)
            else:
                direction = m0.sign()
                none = (direction == 0).all(-1)
                if none.any():
                    offs = t.tensor(NEIGHBOURS_8, device=dev)
                    nm, _ = best_of(frame, bi, m0[None] + offs[:, None], t)
                    direction = t.where(none[:, None], (nm - m0).sign(), direction)
                m1, s1, c1 = line(frame, bi, m0, s0, direction, steps, t)
                c1 = c1 + none * 8.0
            best_mv[i], best_sad[i] = m1, s1
            c[i] += c1
            recovered[b] = bad
            bad = bad & (best_sad > p.trigger * expected)
        if p.fallback and bad.any():
            i = bad.nonzero().squeeze(1)
            bi = b[i]
            tm = today_mv[bi]
            ts = frame.sad(bi, tm)
            c[i] += today_cost[bi]
            take = ts < best_sad[i]
            best_mv[i] = t.where(take[:, None], tm, best_mv[i])
            best_sad[i] = t.where(take, ts, best_sad[i])
            fell[b] = bad
        mv[b], sad[b], cost[b] = best_mv, best_sad, c
        present[b] = True
    return {"mv": mv, "sad": sad, "cost": cost, "recovered": recovered, "fell": fell}


def mvp_of(mv, rows, cols, t):
    """H.264's median predictor of each block from its left, top and top-right vectors."""
    g = mv.reshape(rows, cols, 2)
    z = t.zeros_like(g)
    left, top, right = z.clone(), z.clone(), z.clone()
    left[:, 1:] = g[:, :-1]
    top[1:] = g[:-1]
    right[1:, :-1] = g[:-1, 1:]
    return median3(left, top, right, t).reshape(-1, 2)


def bits(mv, pred, t):
    d = ((mv - pred) * mp.QUARTER).abs().cpu().numpy()
    return t.as_tensor(mp.mvd_bins(d[:, 0]) + mp.mvd_bins(d[:, 1]), device=mv.device)


def j_oracle(frame, pred, sl, t):
    """Per block the window's minimum of SAD + sl x bits against `pred`, and its SAD."""
    xs = t.arange(-WINDOW_X, WINDOW_X + 1, device=pred.device)
    ys = t.arange(-WINDOW_Y, WINDOW_Y + 1, device=pred.device)
    table = t.as_tensor(mp.mvd_bins(np.arange(4 * 2048 + 1)),
                        device=pred.device, dtype=t.float32)
    best_j = t.full((pred.shape[0],), float("inf"), device=pred.device)
    best_s = t.zeros(pred.shape[0], device=pred.device)
    flat = frame.flat.reshape(-1, frame.ny, frame.nx)
    for chunk in range(0, pred.shape[0], 512):
        p = pred[chunk:chunk + 512]
        top = table.numel() - 1
        bx = table[((xs[None] - p[:, :1]) * mp.QUARTER).abs().clamp(max=top)]   # [n, nx]
        by = table[((ys[None] - p[:, 1:]) * mp.QUARTER).abs().clamp(max=top)]   # [n, ny]
        j = flat[chunk:chunk + 512].float() + sl * (by[:, :, None] + bx[:, None, :])
        v, at = j.reshape(j.shape[0], -1).min(dim=1)
        best_j[chunk:chunk + 512] = v
        best_s[chunk:chunk + 512] = flat[chunk:chunk + 512].reshape(j.shape[0], -1) \
            .gather(1, at[:, None]).squeeze(1).float()
    return best_j, best_s


def aggregate(s16, mv, rows, cols, size: int, t):
    """Per block of `size` (32 or 64): the best SAD among its 16x16 children's vectors (one
    vector for the whole block), from the merged surface; (sad, positions per 16x16)."""
    k = size // MB
    s = s16
    for _ in range(k.bit_length() - 1):
        s = merge4(s, t)
    r, c = s.shape[:2]
    g = mv.reshape(rows, cols, 2)[:r * k, :c * k].reshape(r, k, c, k, 2).permute(0, 2, 1, 3, 4) \
        .reshape(r * c, k * k, 2)
    flat = s.reshape(r * c, -1)
    g = g.long()
    x = g[..., 0].clamp(-WINDOW_X, WINDOW_X) + WINDOW_X
    y = g[..., 1].clamp(-WINDOW_Y, WINDOW_Y) + WINDOW_Y
    sads = flat.gather(1, y * (2 * WINDOW_X + 1) + x)
    return sads.min(dim=1).values, flat.min(dim=1).values


def run_clip(name: str, a, torch) -> dict:
    t = torch
    o = mp.load_one(a.directory / f"{name}.oracle.npz")
    w, h = int(o["width"]), int(o["height"])
    frames = [int(f) for f in o["frame"][:, 0, 0]]
    dists = [int(d) for d in o["distance"][:, 0, 0]]
    src = read_luma(a.clip_dir / f"{name}.yuv.zst", w, h, frames)
    rec = read_luma(a.directory / f"{name}.recon.yuv.zst", w, h, [f - d for f, d in zip(frames, dists)])
    cls = mp.classify(o)
    out: dict = {}
    sl = a.sqrt_lambda
    for n, (f, d) in enumerate(zip(frames, dists)):
        h16, w16 = h // MB * MB, w // MB * MB
        s_src = t.as_tensor(src[f][:h16, :w16].astype(np.int16), device=a.device)
        s_ref = t.as_tensor(rec[f - d][:h16, :w16].astype(np.int16), device=a.device)
        s8 = surface(s_src, s_ref, t)
        s16 = merge4(s8, t)
        del s8
        frame = Frame(s16, t)
        rows, cols = frame.rows, frame.cols
        cands = t.as_tensor(o["candidates"][n].reshape(rows * cols, -1, 2), device=a.device,
                            dtype=t.long)
        today_mv = cands[:, mp.TODAY]
        path = o["analysis"][n]
        tcost = mp.today_cost(path, mp.SEARCHES["medium"])
        tcost = np.where(tcost == 0, mp.SEARCHES["medium"].hierarchical(), tcost)
        today_cost = t.as_tensor(tcost.reshape(-1), device=a.device, dtype=t.float32)
        all_b = t.arange(rows * cols, device=a.device)
        valid = t.as_tensor(o["valid"][n].reshape(-1), device=a.device)
        # Today: its vectors, J against its own predictor.
        t_pred = mvp_of(today_mv, rows, cols, t)
        t_sad = frame.sad(all_b, today_mv).float()
        t_j = t_sad + sl * bits(today_mv, t_pred, t)
        oj, os_ = j_oracle(frame, t_pred, sl, t)
        best = frame.flat.min(dim=1).values.float()
        groups = {"all": valid}
        c = t.as_tensor(cls[n].reshape(-1), device=a.device)
        for i, cname in enumerate(mp.CLASSES):
            groups[cname] = valid & (c == i)
        top = o["layer"].max() > 0 and o["layer"][n, 0, 0] == o["layer"].max()
        cad = f"d{d}" + ("/top" if top else "")
        today_vf_cost = mp.today_cost(mp.today_path({k: o[k][n] for k in ("analysis", "gated")},
                                                    mp.SEARCHES["veryfast"]),
                                      mp.SEARCHES["veryfast"]).reshape(-1)

        def add(key, mask, **vals):
            keys = [key] + ([key.replace("|all", f"|cad:{cad}")] if key.endswith("|all") else [])
            for g in keys:
                line = out.setdefault(g, {})
                line["blocks"] = line.get("blocks", 0) + int(mask.sum())
                for k, v in vals.items():
                    line[k] = line.get(k, 0.0) + float((v.float() * mask).sum())

        for gname, m in groups.items():
            # Noise fitting vs real misses: SAD-oracle beats today but J-oracle does not.
            sad_miss = t_sad > best + t.clamp(0.02 * best, min=16)
            j_miss = t_j > oj + t.clamp(0.02 * oj, min=16)
            add(f"today|{gname}", m, cost=today_cost, j=t_j, oj=oj,
                sad=t_sad, best=best, sad_miss=sad_miss, j_miss=j_miss,
                noise=sad_miss & ~j_miss,
                vf_cost=t.as_tensor(today_vf_cost, device=a.device))
        for p in POLICIES:
            r = replay(frame, p, cands, d, today_mv, today_cost, t)
            pred = mvp_of(r["mv"], rows, cols, t)
            j = r["sad"].float() + sl * bits(r["mv"], pred, t)
            for gname, m in groups.items():
                add(f"{p.name}|{gname}", m, cost=r["cost"], j=j, oj=oj, tj=t_j,
                    recovered=r["recovered"], fell=r["fell"])
            for size in (32, 64):
                ps, ob = aggregate(s16, r["mv"], rows, cols, size, t)
                ts_, _ = aggregate(s16, today_mv, rows, cols, size, t)
                for g in (f"{p.name}|size{size}",):
                    line = out.setdefault(g, {})
                    line["blocks"] = line.get("blocks", 0) + int(ps.numel())
                    line["sad"] = line.get("sad", 0.0) + float(ps.float().sum())
                    line["today_sad"] = line.get("today_sad", 0.0) + float(ts_.float().sum())
                    line["oracle_sad"] = line.get("oracle_sad", 0.0) + float(ob.float().sum())
        del frame, s16
    return {"clip": name, "class": str(o["content_class"]), "lines": out}


def timed_screen_running() -> bool:
    """Whether a PC-timed screen (`nceval.quick --local`) is running: this replay's driving
    core shares the L3 with the timing cores, so it waits (coordinator, 2026-12-03)."""
    done = subprocess.run(["pgrep", "-f", "nceval.quick .*--local"], capture_output=True)
    return done.returncode == 0


def run(a) -> None:
    import time
    import torch
    torch.set_num_threads(1)
    if a.device.startswith("cuda"):
        torch.cuda.set_per_process_memory_fraction(GPU_MEMORY)
    names = sorted(p.name[:-len(".oracle.npz")] for p in a.directory.glob("*.oracle.npz"))
    if a.clips:
        names = [n for n in names if n in a.clips]
    done = {}
    if a.json and a.json.exists():
        done = json.loads(a.json.read_text())
    with torch.no_grad():
        for name in names:
            if name in done:
                continue
            while a.polite and timed_screen_running():
                time.sleep(30)
            done[name] = run_clip(name, a, torch)
            print(f"{name}: done", flush=True)
            if a.json:
                a.json.write_text(json.dumps(done))
            if a.device.startswith("cuda"):
                torch.cuda.empty_cache()
    report(done)


def report(done: dict) -> None:
    tot: dict = {}
    for clip in done.values():
        for g, line in clip["lines"].items():
            d = tot.setdefault(g, {})
            for k, v in line.items():
                d[k] = d.get(k, 0) + v
    groups = ["all", "static", "smooth", "complex"]
    t = tot
    print("today (medium vectors): positions / J over J-oracle; SAD misses that are noise")
    for g in groups:
        L = t[f"today|{g}"]
        n = L["blocks"]
        print(f"  {g:8s} pos med {L['cost'] / n:6.2f} vf {L['vf_cost'] / n:6.2f}  "
              f"J +{100 * (L['j'] / L['oj'] - 1):.2f} %  SAD-miss {100 * L['sad_miss'] / n:.1f} %"
              f"  J-miss {100 * L['j_miss'] / n:.1f} %  noise {100 * L['noise'] / n:.1f} %")
    print("policies, closed loop: positions / J over J-oracle / J against today / recovered / fell back")
    for p in POLICIES:
        for g in groups:
            L = t[f"{p.name}|{g}"]
            n = L["blocks"]
            print(f"  {p.name:20s} {g:8s} {L['cost'] / n:6.2f} {100 * (L['j'] / L['oj'] - 1):+6.2f} % "
                  f"{100 * (L['j'] / L['tj'] - 1):+6.2f} % {100 * L['recovered'] / n:5.1f} "
                  f"{100 * L['fell'] / n:5.1f}")
        for size in (32, 64):
            L = t[f"{p.name}|size{size}"]
            print(f"  {p.name:20s} {size}x{size}: SAD over oracle {100 * (L['sad'] / L['oracle_sad'] - 1):+.2f} %"
                  f", today's children {100 * (L['today_sad'] / L['oracle_sad'] - 1):+.2f} %")
    cads = sorted({g.split("|")[1] for g in t if "|cad:" in g})
    print("by cadence: positions / J over J-oracle / J against today")
    for c in cads:
        L = t[f"today|{c}"]
        print(f"  {c:10s} today {L['cost'] / L['blocks']:6.2f} {100 * (L['j'] / L['oj'] - 1):+6.2f} %")
        for p in POLICIES:
            L = t[f"{p.name}|{c}"]
            print(f"  {c:10s} {p.name:20s} {L['cost'] / L['blocks']:6.2f} "
                  f"{100 * (L['j'] / L['oj'] - 1):+6.2f} % {100 * (L['j'] / L['tj'] - 1):+6.2f} %")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("directory", type=Path)
    r.add_argument("--clip-dir", type=Path, default=CLIP_DIR)
    r.add_argument("--json", type=Path)
    r.add_argument("--device", default="cuda")
    r.add_argument("--clips", type=lambda s: s.split(","))
    r.add_argument("--sqrt-lambda", type=float, default=mp.SQRT_LAMBDA)
    r.add_argument("--polite", action="store_true",
                   help="before each clip, wait while a PC-timed screen runs")
    a = p.parse_args(argv)
    run(a)


if __name__ == "__main__":
    main()
