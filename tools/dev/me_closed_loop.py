#!/usr/bin/env python3
"""Closed-loop replay of the analysis motion-search policies on real pixels: each 16x16 block
is decided in raster dependency order (anti-diagonal waves), its spatial predictors and its
vector predictor are the policy's OWN earlier results, and a block that fell back to today's
search hands today's vector on to its neighbours. Evidence for the analysis + skip redesign
(docs/analysis/analysis-skip-holistic-2026-12-03.md section 6); it changes nothing.

    python3 tools/dev/me_closed_loop.py run [ORACLE_DIR] [--records-dir D] [--recon-dir D]
        [--clip-dir DIR] [--json OUT] [--device cuda] [--clips a,b]

Inputs default to the dataset `DATASET` (`oracle/`, `records/`, `recon/`: `mv_range.py`
outputs, README there); the sources are `--clip-dir/NAME.yuv.zst`. For every oracle frame the 8x8 whole-sample SAD of
every position within +-`WINDOW_X` x +-`WINDOW_Y` (fixed, every distance) against the
reference's reconstruction is computed once on the GPU; 16x16, 32x32 and 64x64 SADs are its
sums. A position outside the window is clamped to its edge (the window is the replay's
limit: at distance 4 the oracle's best lies outside it for some blocks, counted in
`outside`).

Per block a policy (`Policy`):
1. free stage: SADs at zero (pre-analysis', already paid), co-located, camera (last
   frame's model), and the policy's own left, top and top-right vectors; the best is p*.
   The co-located predictor is the policy's OWN field of the previous inter frame, scaled
   to this frame's distance: every inter frame of the record is replayed, so the replay is
   closed in space and in time; the oracle's classes exist on its frames only;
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
#: The 2026-12-03 dataset (`mv_range.py` records, oracle and reconstructions; README there).
DATASET = Path("/mldata/nanocodec-datasets/mv-oracle-2026-12-03")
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
    #: The search prices vector bits (J); False compares SADs only, as today's analysis
    #: does, to separate the pricing's share of a gain from the structure's.
    priced: bool = True
    #: Upward (slow-end) options. `start_steps` > 0: a descent of that many moves from EVERY
    #: distinct free predictor, not only the best; `fb_walk`: a descent from the fallback's
    #: result; `second`: a second pass offering each block its finished right, bottom-left,
    #: bottom and bottom-right neighbours' vectors (the raster pass could not see them).
    start_steps: int = 0
    fb_walk: int = 0
    second: bool = False


#: Trigger 0: recover on every block (spend the budget everywhere).
ALWAYS = 0.0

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
    Policy("med-walk-unpriced", 0, 1.25, 4.0, "walk", 4, True, priced=False),
    Policy("slow-walk-unpriced", 1, 1.25, 4.0, "walk", 8, True, priced=False),
    Policy("up-walk16-scaled", 1, 1.25, 4.0, "walk", 16, True, True),
    Policy("up-always8", 1, ALWAYS, 4.0, "walk", 8, False),
    Policy("up-multi4", 1, 1.25, 4.0, "walk", 8, True, start_steps=4),
    Policy("up-multi4-2nd", 1, 1.25, 4.0, "walk", 8, True, start_steps=4, second=True),
    Policy("up-always8-2nd", 1, ALWAYS, 4.0, "walk", 8, False, True, start_steps=4,
           second=True),
    Policy("up-today-walk", 1, 1.25, 4.0, "walk", 8, True, fb_walk=4),
    Policy("up-always-today", 1, ALWAYS, 4.0, "walk", 8, True, True, start_steps=4,
           fb_walk=4, second=True),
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
        """SAD of `blocks` (flat indices, any shape) at vectors `mv` [..., 2] (clamped to the
        window)."""
        x = mv[..., 0].clamp(-WINDOW_X, WINDOW_X) + WINDOW_X
        y = mv[..., 1].clamp(-WINDOW_Y, WINDOW_Y) + WINDOW_Y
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
#: Device tensors made once (a host-to-device copy per wave or per call cost a third of the
#: replay's time): the waves of each frame size and the 3x3 ring.
_CACHE: dict = {}


def device_waves(rows: int, cols: int, device, t) -> list:
    key = ("waves", rows, cols, str(device))
    if key not in _CACHE:
        _CACHE[key] = [t.as_tensor(w, device=device) for w in waves(rows, cols)]
    return _CACHE[key]


def ring(device, t):
    key = ("ring", str(device))
    if key not in _CACHE:
        _CACHE[key] = t.tensor(NEIGHBOURS_8, device=device)[:, None, None, :]
    return _CACHE[key]


class Pricing:
    """J of candidate vectors: SAD + sqrt(lambda) x H.264 mvd bins against a predictor. The
    search itself prices vector bits (today's analysis is distortion only): without it a
    closed loop drifts to noise vectors that cost bits and break the neighbours' predictor."""

    def __init__(self, sl, device, t):
        # A scalar, or one value a policy ([P, 1]: broadcast over blocks).
        self.sl = sl
        self.t = t
        self.table = t.as_tensor(mp.mvd_bins(np.arange(4 * 2048 + 1)), device=device,
                                 dtype=t.float32)

    def bits(self, mv, pred):
        top = self.table.numel() - 1
        d = ((mv - pred) * mp.QUARTER).abs().clamp(max=top)
        return self.table[d[..., 0]] + self.table[d[..., 1]]

    def j(self, sad, mv, pred):
        return sad.float() + self.sl * self.bits(mv, pred)


def best_of(frame, blocks, mvs, pred, price, t, allowed=None):
    """Among candidate vectors `mvs` [k, P, n, 2] the lowest J against `pred` [P, n, 2]
    (`allowed` [k, P, n] masks candidates out): (mv, sad, j)."""
    sads = frame.sad(blocks[None, None].expand(mvs.shape[:-1]), mvs)
    js = price.j(sads, mvs, pred[None])
    if allowed is not None:
        js = t.where(allowed, js, float("inf"))
    i = js.argmin(dim=0, keepdim=True)
    mv = mvs.gather(0, i[..., None].expand(1, *mvs.shape[1:]))[0]
    return mv, sads.gather(0, i)[0], js.gather(0, i)[0]


def descent(frame, blocks, mv, sad, j, moves, pred, price, t):
    """Up to `moves` [P, n] moves of the 3x3 descent (in J); positions spent [P, n]."""
    active = moves > 0
    cost = t.zeros(moves.shape, device=mv.device)
    offs = ring(mv.device, t)
    limit = int(moves.max().item()) if moves.numel() else 0
    for step in range(limit):
        if not active.any():
            break
        new_mv, new_sad, new_j = best_of(frame, blocks, mv[None] + offs, pred, price, t)
        cost += active * (8.0 if step == 0 else 5.0)
        better = active & (new_j < j)
        mv = t.where(better[..., None], new_mv, mv)
        sad = t.where(better, new_sad, sad)
        j = t.where(better, new_j, j)
        active = better & (moves > step + 1)
    return mv, sad, j, cost


def line(frame, blocks, mv, sad, j, direction, steps, pred, price, t):
    """Doubling steps from `mv` along `direction` while J improves, then a 2-move descent:
    the owner's walk in the direction of motion. `steps` [P, n] (0: not walking)."""
    walking = steps > 0
    active = walking & (direction != 0).any(dim=-1)
    cost = t.zeros(steps.shape, device=mv.device)
    step = t.ones(steps.shape, dtype=mv.dtype, device=mv.device)
    limit = int(steps.max().item()) if steps.numel() else 0
    for k in range(limit):
        if not active.any():
            break
        cand = mv + direction * step[..., None]
        s = frame.sad(blocks[None].expand(steps.shape), cand)
        cj = price.j(s, cand, pred)
        cost += active
        better = active & (cj < j)
        mv = t.where(better[..., None], cand, mv)
        sad = t.where(better, s, sad)
        j = t.where(better, cj, j)
        step = step * 2
        active = better & (steps > k + 1)
    mv, sad, j, c = descent(frame, blocks, mv, sad, j, walking * 2, pred, price, t)
    return mv, sad, j, cost + c


RECOVERY = ("none", "square", "walk", "line")


def replay(frame, policies, cands, distance: int, today_mv, today_cost, price, t) -> dict:
    """One frame under every policy at once (leading dimension P): per block vector, SAD,
    positions, recovered, fell back. `cands` [P, n, 8, 2] (each policy's own co-located)."""
    dev = cands.device
    P, n = len(policies), frame.rows * frame.cols
    par = lambda f, dtype=t.float32: t.tensor([f(p) for p in policies], device=dev, dtype=dtype)
    refine = par(lambda p: p.refine, t.long)
    trigger, floor = par(lambda p: p.trigger), par(lambda p: p.floor)
    kind = par(lambda p: RECOVERY.index(p.recover), t.long)
    steps = par(lambda p: p.steps * (distance if p.scaled else 1), t.long)
    fallback = par(lambda p: p.fallback, t.bool)
    starts = par(lambda p: p.start_steps, t.long)
    fb_walk = par(lambda p: p.fb_walk, t.long)
    second = par(lambda p: p.second, t.bool)
    price = Pricing(par(lambda p: price.sl if p.priced else 0.0)[:, None], dev, t)
    mv = t.zeros((P, n, 2), dtype=t.long, device=dev)
    sad = t.zeros((P, n), dtype=t.long, device=dev)
    cost = t.zeros((P, n), device=dev)
    fb_charged = t.zeros((P, n), device=dev)
    recovered = t.zeros((P, n), dtype=t.bool, device=dev)
    fell = t.zeros((P, n), dtype=t.bool, device=dev)
    cols = frame.cols
    r_max = int(refine.max().item())
    ref_offs = t.tensor([(dx, dy) for dy in range(-r_max, r_max + 1)
                         for dx in range(-r_max, r_max + 1)], device=dev)
    ref_ok = ref_offs.abs().max(dim=1).values[:, None] <= refine[None]          # [k, P]
    sq_max = int(min(16, steps[kind == 1].max().item())) if (kind == 1).any() else 0
    sq_offs = t.tensor([(dx, dy) for dy in range(-sq_max, sq_max + 1)
                        for dx in range(-sq_max, sq_max + 1)], device=dev)
    sq_r = t.where(kind == 1, steps.clamp(max=16), -1)
    sq_ok = sq_offs.abs().max(dim=1).values[:, None] <= sq_r[None]               # [k, P]
    for b in device_waves(frame.rows, frame.cols, dev, t):
        nb = b.numel()
        x, y = b % cols, b // cols
        spatial, nsad = [], []
        for ok, i in ((x > 0, b - 1), (y > 0, b - cols),
                      ((y > 0) & (x < cols - 1), b - cols + 1)):
            i = t.where(ok, i, b)
            spatial.append(t.where(ok[None, :, None], mv[:, i], 0))
            nsad.append(t.where(ok[None], sad[:, i], -1))
        pred = median3(*spatial, t)
        zero = t.zeros_like(spatial[0])
        free = t.stack([zero, cands[:, b, mp.COLOCATED], cands[:, b, mp.CAMERA], *spatial])
        # The zero vector's SAD against the reconstruction is a full-resolution position:
        # pre-analysis' zero SAD is a half-level scene SAD, a different quantity
        # (`zero_sads.rs`), so it is charged (review F2).
        c = t.ones((P, nb), device=dev)
        for k in range(1, free.shape[0]):
            dup = (free[k] == 0).all(-1)
            for j_ in range(1, k):
                dup |= (free[k] == free[j_]).all(-1)
            c += ~dup
        best_mv, best_sad, best_j = best_of(frame, b, free, pred, price, t)
        if starts.any():
            for k in range(free.shape[0]):
                dup = t.zeros((P, nb), dtype=t.bool, device=dev)
                for j_ in range(k):
                    dup |= (free[k] == free[j_]).all(-1)
                moves = t.where(dup, 0, starts[:, None].expand(P, nb))
                s0 = frame.sad(b[None].expand(P, -1), free[k])
                m1, s1, j1, c1 = descent(frame, b, free[k], s0, price.j(s0, free[k], pred),
                                          moves, pred, price, t)
                c += c1
                gain = j1 < best_j
                best_mv = t.where(gain[..., None], m1, best_mv)
                best_sad = t.where(gain, s1, best_sad)
                best_j = t.where(gain, j1, best_j)
        if r_max:
            cand = best_mv[None] + ref_offs[:, None, None, :]
            allowed = ref_ok[:, :, None].expand(-1, -1, nb)
            best_mv, best_sad, best_j = best_of(frame, b, cand, pred, price, t, allowed)
            c += ((2 * refine + 1) ** 2 - 1)[:, None]
        known = t.stack(nsad).float()
        valid = known >= 0
        med = t.where(valid, known, 0)
        cnt = valid.sum(0)
        expected = t.where(cnt == 3, median3(*med, t), med.sum(0) / cnt.clamp(min=1))
        expected = t.maximum(expected, (floor * 256)[:, None])
        bad = best_sad > trigger[:, None] * expected
        recovered[:, b] = bad & (kind != 0)[:, None]
        if (bad & (kind != 0)[:, None]).any():
            m0, s0, j0 = best_mv, best_sad, best_j
            sq = bad & (kind == 1)[:, None]
            if sq.any():
                cand = m0[None] + sq_offs[:, None, None, :]
                allowed = sq_ok[:, :, None].expand(-1, -1, nb)
                m1, s1, j1 = best_of(frame, b, cand, pred, price, t, allowed)
                gain = sq & (j1 < best_j)
                best_mv = t.where(gain[..., None], m1, best_mv)
                best_sad = t.where(gain, s1, best_sad)
                best_j = t.where(gain, j1, best_j)
                c += sq * ((2 * sq_r.clamp(min=0) + 1) ** 2 - (2 * refine + 1) ** 2)[:, None]
            wk = bad & (kind == 2)[:, None]
            if wk.any():
                m1, s1, j1, c1 = descent(frame, b, m0, s0, j0, wk * steps[:, None], pred,
                                          price, t)
                best_mv = t.where(wk[..., None], m1, best_mv)
                best_sad = t.where(wk, s1, best_sad)
                best_j = t.where(wk, j1, best_j)
                c += c1
            ln = bad & (kind == 3)[:, None]
            if ln.any():
                direction = m0.sign()
                none = ln & (direction == 0).all(-1)
                if none.any():
                    offs = ring(dev, t)
                    nm, _, _ = best_of(frame, b, m0[None] + offs, pred, price, t)
                    direction = t.where(none[..., None], (nm - m0).sign(), direction)
                    c += none * 8.0
                m1, s1, j1, c1 = line(frame, b, m0, s0, j0, direction, ln * steps[:, None],
                                      pred, price, t)
                best_mv = t.where(ln[..., None], m1, best_mv)
                best_sad = t.where(ln, s1, best_sad)
                best_j = t.where(ln, j1, best_j)
                c += c1
            bad = bad & (best_sad > trigger[:, None] * expected)
        fb = bad & fallback[:, None]
        if fb.any():
            # The last rung's vector and cost: one for every policy ([n, 2], [n]) or one
            # a policy ([P, n, 2], [P, n]).
            if today_mv.dim() == 3:
                tm, tc = today_mv[:, b], today_cost[:, b]
            else:
                tm, tc = today_mv[b][None].expand(P, -1, -1), today_cost[b][None]
            ts = frame.sad(b[None].expand(P, -1), tm)
            tj = price.j(ts, tm, pred)
            c += fb * tc
            fb_charged[:, b] = fb * tc
            take = fb & (tj < best_j)
            best_mv = t.where(take[..., None], tm, best_mv)
            best_sad = t.where(take, ts, best_sad)
            best_j = t.where(take, tj, best_j)
            fell[:, b] = fb
            if fb_walk.any():
                m1, s1, j1, c1 = descent(frame, b, tm, ts, tj, fb * fb_walk[:, None], pred,
                                          price, t)
                c += c1
                gain = fb & (j1 < best_j)
                best_mv = t.where(gain[..., None], m1, best_mv)
                best_sad = t.where(gain, s1, best_sad)
        mv[:, b], sad[:, b], cost[:, b] = best_mv, best_sad, c
    if second.any():
        mv, sad, cost = second_pass(frame, mv, sad, cost, second, price, t)
    cost = per_superblock_fallback(cost, fb_charged, fell, today_cost, frame, t)
    return {"mv": mv, "sad": sad, "cost": cost, "recovered": recovered, "fell": fell}


def per_superblock_fallback(cost, charged, fell, last_cost, frame, t):
    """Re-charge fallbacks per 64x64 superblock (review F2): the last rung is a superblock
    search, so a superblock with any block falling back pays the whole search (its blocks'
    shares summed), once, spread over its blocks; the per-block shares charged during the
    replay are taken back."""
    rows, cols = frame.rows, frame.cols
    dev = cost.device
    P, n = cost.shape
    sr, sc = (rows + 3) // 4, (cols + 3) // 4
    sb = ((t.arange(rows, device=dev)[:, None] // 4) * sc
          + t.arange(cols, device=dev)[None, :] // 4).reshape(-1)
    share = last_cost if last_cost.dim() == 2 else last_cost[None].expand(P, -1)
    whole = t.zeros((P, sr * sc), device=dev).index_add_(1, sb, share.float())
    blocks = t.zeros(sr * sc, device=dev).index_add_(0, sb, t.ones(n, device=dev))
    any_fb = t.zeros((P, sr * sc), device=dev).index_add_(1, sb, fell.float()) > 0
    spread = t.where(any_fb, whole / blocks.clamp(min=1), 0.0)[:, sb]
    return cost - charged + spread


def second_pass(frame, mv, sad, cost, on, price, t):
    """Offer each block its finished right, bottom-left, bottom and bottom-right neighbours'
    vectors (policies where `on`), priced against its pass-one predictor."""
    rows, cols = frame.rows, frame.cols
    P, n = sad.shape
    dev = mv.device
    b = t.arange(n, device=dev)
    x, y = b % cols, b // cols
    pred = mvp_of(mv, rows, cols, t)
    j = price.j(sad, mv, pred)
    for ok, i in ((x < cols - 1, b + 1), ((y < rows - 1) & (x > 0), b + cols - 1),
                  (y < rows - 1, b + cols), ((y < rows - 1) & (x < cols - 1), b + cols + 1)):
        i = t.where(ok, i, b)
        cand = mv[:, i]
        new = on[:, None] & ok[None] & (cand != mv).any(-1)
        s = frame.sad(b[None].expand(P, -1), cand)
        cj = price.j(s, cand, pred)
        cost = cost + new
        better = new & (cj < j)
        mv = t.where(better[..., None], cand, mv)
        sad = t.where(better, s, sad)
        j = t.where(better, cj, j)
    return mv, sad, cost


def mvp_of(mv, rows, cols, t):
    """H.264's median predictor of each block from its left, top and top-right vectors
    (`mv` [..., n, 2])."""
    g = mv.reshape(*mv.shape[:-2], rows, cols, 2)
    z = t.zeros_like(g)
    left, top, right = z.clone(), z.clone(), z.clone()
    left[..., :, 1:, :] = g[..., :, :-1, :]
    top[..., 1:, :, :] = g[..., :-1, :, :]
    right[..., 1:, :-1, :] = g[..., :-1, 1:, :]
    return median3(left, top, right, t).reshape(mv.shape)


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


def grid(rec: dict, frame: int, rows: int, cols: int, key: str, fill=0) -> np.ndarray:
    """A per-macroblock column of the record (`leaf_*`, or `sb_*`: the record repeats its
    superblock's values on each macroblock row) at `frame`, as [rows, cols, ...]."""
    table = "sb" if key.startswith("sb_") else "leaf"
    at = rec[f"{table}_frame"] == frame
    values = rec[key][at]
    out = np.full((rows, cols, *values.shape[1:]), fill, values.dtype)
    x, y = rec[f"{table}_x"][at] // MB, rec[f"{table}_y"][at] // MB
    keep = (x < cols) & (y < rows)
    out[y[keep], x[keep]] = values[keep]
    return out


def run_clip(name: str, a, torch) -> dict:
    """Every inter frame of the record in coding order; each policy's co-located predictor is
    its own field of the previous inter frame, scaled to this frame's distance (closed in
    space and time). Classes exist on the oracle's frames only."""
    t = torch
    rec = dict(np.load(a.records_dir / f"{name}.npz", allow_pickle=True))
    o = mp.load_one(a.directory / f"{name}.oracle.npz")
    w, h = int(rec["width"]), int(rec["height"])
    index, key = rec["frame_index"], rec["frame_key"].astype(bool)
    dist, layer = rec["frame_reference_distance"], rec["frame_temporal_layer"]
    inter = [i for i in range(index.size) if not key[i] and dist[i] > 0]
    frames = [int(index[i]) for i in inter]
    src = read_luma(a.clip_dir / f"{name}.yuv.zst", w, h,
                    sorted(set(frames) | {int(index[i] - dist[i]) for i in inter}))
    recon = read_luma(a.recon_dir / f"{name}.recon.yuv.zst", w, h,
                      sorted({int(index[i] - dist[i]) for i in inter}))
    oracle_at = {int(f): n for n, f in enumerate(o["frame"][:, 0, 0])}
    cls = mp.classify(o)
    out: dict = {}
    sl = a.sqrt_lambda
    h16, w16 = h // MB * MB, w // MB * MB
    rows, cols = h16 // MB, w16 // MB
    own_mv, own_d = None, 1
    price = Pricing(sl, a.device, t)
    hier_prev: dict[str, object] = {}
    hier_own: dict[str, object] = {}
    fb_policies = [p for p in POLICIES if p.name in HIER_FALLBACK_POLICIES]
    previous = None
    top_layer = int(layer.max())
    for i in inter[:a.max_frames or None]:
        f, d = int(index[i]), int(dist[i])
        s_src = t.as_tensor(src[f][:h16, :w16].astype(np.int16), device=a.device)
        s_ref = t.as_tensor(recon[f - d][:h16, :w16].astype(np.int16), device=a.device)
        s8 = surface(s_src, s_ref, t)
        s16 = merge4(s8, t)
        del s8
        frame = Frame(s16, t)
        n = rows * cols
        today = grid(rec, f, rows, cols, "leaf_static_analysis_mv").astype(np.int64) // mp.QUARTER
        today_mv = t.as_tensor(today.reshape(n, 2), device=a.device)
        sbs = grid(rec, f, rows, cols, "sb_analysis_search", -1)
        gated = grid(rec, f, rows, cols, "sb_gated_per_pixel", np.nan)
        cands = t.zeros((n, 8, 2), dtype=t.long, device=a.device)
        if previous is not None:
            camera = grid(rec, previous[0], rows, cols, "sb_analysis_search", -1)[..., [6, 7]]
            cands[:, mp.CAMERA] = t.as_tensor(camera.reshape(n, 2).astype(np.int64),
                                              device=a.device)
        tcost = mp.today_cost(sbs[..., 0], mp.SEARCHES["medium"])
        today_own = t.as_tensor(tcost.reshape(-1), device=a.device, dtype=t.float32)
        # A fallback searches as today's hierarchical path does, also where today bypassed.
        tcost = np.where(tcost == 0, mp.SEARCHES["medium"].hierarchical(), tcost)
        today_cost = t.as_tensor(tcost.reshape(-1), device=a.device, dtype=t.float32)
        vf_cost = mp.today_cost(mp.today_path({"analysis": sbs, "gated": gated},
                                              mp.SEARCHES["veryfast"]),
                                mp.SEARCHES["veryfast"]).reshape(-1)
        all_b = t.arange(n, device=a.device)
        inside = (today_mv[:, 0].abs() <= WINDOW_X) & (today_mv[:, 1].abs() <= WINDOW_Y)
        t_pred = mvp_of(today_mv, rows, cols, t)
        t_sad = frame.sad(all_b, today_mv).float()
        t_j = price.j(t_sad, today_mv, t_pred)
        oj, _ = j_oracle(frame, t_pred, sl, t)
        best = frame.flat.min(dim=1).values.float()
        groups = {"all": inside}
        on = oracle_at.get(f)
        if on is not None:
            groups["oracle_frames"] = inside
            c = t.as_tensor(cls[on].reshape(-1), device=a.device)
            for k, cname in enumerate(mp.CLASSES):
                groups[cname] = inside & (c == k)
        top = top_layer > 0 and int(layer[i]) == top_layer
        cad = f"d{d}" + ("/top" if top else "")

        def add(key_, mask, **vals):
            # Sums stay on the device until the clip ends (one transfer, not one a value).
            keys = [key_] + ([key_.replace("|all", f"|cad:{cad}")] if key_.endswith("|all") else [])
            for g in keys:
                line = out.setdefault(g, {})
                line["blocks"] = line.get("blocks", 0) + mask.sum()
                for k, v in vals.items():
                    line[k] = line.get(k, 0) + (v.float() * mask).sum()

        sad_miss = t_sad > best + t.clamp(0.02 * best, min=16)
        j_miss = t_j > oj + t.clamp(0.02 * oj, min=16)
        for gname, m in groups.items():
            add(f"today|{gname}", m, cost=today_own, j=t_j, oj=oj, sad=t_sad, best=best,
                sad_miss=sad_miss, j_miss=j_miss, noise=sad_miss & ~j_miss,
                vf_cost=t.as_tensor(vf_cost, device=a.device))
        add("outside|all", ~inside)
        pc = cands[None].repeat(len(a.policies), 1, 1, 1)
        if own_mv is not None:
            pc[:, :, mp.COLOCATED] = t.round(own_mv.double() * d / max(own_d, 1)).long()
            # The camera predictor from the policy's own previous field (its median vector,
            # scaled), not today's camera model (review F3).
            pc[:, :, mp.CAMERA] = t.round(own_mv.double().median(dim=1).values[:, None, :]
                                          * d / max(own_d, 1)).long()
        else:
            pc[:, :, mp.CAMERA] = 0
        r = replay(frame, a.policies, pc, d, today_mv, today_cost, price, t)
        own_mv, own_d = r["mv"], d
        pred = mvp_of(r["mv"], rows, cols, t)
        j = price.j(r["sad"], r["mv"], pred)
        for k, p in enumerate(a.policies):
            for gname, m in groups.items():
                add(f"{p.name}|{gname}", m, cost=r["cost"][k], j=j[k], oj=oj, tj=t_j,
                    recovered=r["recovered"][k], fell=r["fell"][k])
            for size in (32, 64):
                ps, ob = aggregate(s16, r["mv"][k], rows, cols, size, t)
                ts_, _ = aggregate(s16, today_mv, rows, cols, size, t)
                line = out.setdefault(f"{p.name}|size{size}", {})
                line["blocks"] = line.get("blocks", 0) + ps.numel()
                line["sad"] = line.get("sad", 0) + ps.float().sum()
                line["today_sad"] = line.get("today_sad", 0) + ts_.float().sum()
                line["oracle_sad"] = line.get("oracle_sad", 0) + ob.float().sum()
        if a.hier:
            run_hier(locals(), t)
        previous = (f, d)
        del frame, s16
    lines = {g: {k: float(v) for k, v in line.items()} for g, line in out.items()}
    return {"clip": name, "class": str(rec["content_class"]), "lines": lines}


#: The policies replayed again with each emulated hierarchical search as their last rung.
HIER_FALLBACK_POLICIES = ("vf", "med-walk", "slow-walk")


def run_hier(v: dict, t) -> None:
    """The hierarchical variants (`me_hier.VARIANTS`) on this frame: each alone (its own J
    and positions) and as the last rung of `HIER_FALLBACK_POLICIES` (their co-located
    predictor their own, per variant)."""
    import me_hier
    a, f, d, rows, cols, n = v["a"], v["f"], v["d"], v["rows"], v["cols"], v["n"]
    frame, s16, price, add, groups = v["frame"], v["s16"], v["price"], v["add"], v["groups"]
    rec, previous, src = v["rec"], v["previous"], v["src"]
    h16, w16 = v["h16"], v["w16"]
    cmap = me_hier.coarse_map(src[f][:h16, :w16], src[f - d][:h16, :w16], t, a.device)
    sr, sc = cmap.shape[:2]
    camera = t.zeros((sr, sc, 2), dtype=t.long, device=a.device)
    if previous is not None:
        g = grid(rec, previous[0], rows, cols, "sb_analysis_search", 0)[::4, ::4, 6:8]
        camera[:g.shape[0], :g.shape[1]] = t.as_tensor(g[:sr, :sc].astype(np.int64),
                                                       device=a.device)
    all_b = t.arange(n, device=a.device)
    pols = v["fb_policies"]
    fb_mv, fb_cost, labels = [], [], []
    for hv in me_hier.VARIANTS:
        last = hier_prev_of(v, hv.name, sr, sc, d, t)
        centres = t.stack([t.zeros_like(camera), camera, last], 2).reshape(sr * sc, 3, 2)
        mv, cost, cmv = me_hier.search(hv, cmap, s16, centres, t, (WINDOW_X, WINDOW_Y))
        v["hier_prev"][hv.name] = (cmv.reshape(sr, sc, 2), d)
        sad = frame.sad(all_b, mv)
        j = price.j(sad, mv, mvp_of(mv, rows, cols, t))
        for gname, m in groups.items():
            add(f"{hv.name}|{gname}", m, cost=cost, j=j, oj=v["oj"], tj=v["t_j"],
                recovered=t.zeros_like(m), fell=t.zeros_like(m))
        for p in pols:
            fb_mv.append(mv)
            fb_cost.append(cost)
            labels.append((p, hv.name))
    # The oracle selector's last rung: per block the variant whose vector has the lowest J
    # (against today's predictor), at that variant's cost: the bound on what choosing a
    # recovery per block can buy over the best single one.
    cand_mv = t.stack(fb_mv[::len(pols)])
    cand_cost = t.stack(fb_cost[::len(pols)])
    cj = price.j(frame.sad(all_b[None].expand(cand_mv.shape[0], -1), cand_mv), cand_mv,
                 v["t_pred"][None])
    pick = cj.argmin(0)
    sel_mv = cand_mv.gather(0, pick[None, :, None].expand(1, -1, 2))[0]
    sel_cost = cand_cost.gather(0, pick[None])[0]
    for p in pols:
        fb_mv.append(sel_mv)
        fb_cost.append(sel_cost)
        labels.append((p, "select-oracle"))
    for k_, hv in enumerate(me_hier.VARIANTS):
        for gname, m in groups.items():
            add(f"picked:{hv.name}|{gname}", m, n=(pick == k_))
    # Every (variant, policy) pair in one batched replay; each keeps its own co-located field.
    batch = [p for p, _ in labels]
    pc = v["cands"][None].repeat(len(batch), 1, 1, 1)
    own = v["hier_own"].get("all")
    if own is not None:
        pc[:, :, mp.COLOCATED] = t.round(own[0].double() * d / max(own[1], 1)).long()
        pc[:, :, mp.CAMERA] = t.round(own[0].double().median(dim=1).values[:, None, :]
                                      * d / max(own[1], 1)).long()
    else:
        pc[:, :, mp.CAMERA] = 0
    r = replay(frame, batch, pc, d, t.stack(fb_mv), t.stack(fb_cost), price, t)
    v["hier_own"]["all"] = (r["mv"], d)
    jj = price.j(r["sad"], r["mv"], mvp_of(r["mv"], rows, cols, t))
    for k, (p, hname) in enumerate(labels):
        for gname, m in groups.items():
            add(f"{p.name}+{hname}|{gname}", m, cost=r["cost"][k], j=jj[k], oj=v["oj"],
                tj=v["t_j"], recovered=r["recovered"][k], fell=r["fell"][k])


def hier_prev_of(v: dict, name: str, sr: int, sc: int, d: int, t):
    """Last frame's coarse result of variant `name`, scaled to this distance (zero at first)."""
    prev = v["hier_prev"].get(name)
    if prev is None:
        return t.zeros((sr, sc, 2), dtype=t.long, device=v["a"].device)
    mv, pd = prev
    return t.round(mv.double() * d / max(pd, 1)).long()


def timed_screen_running() -> bool:
    """Whether a PC-timed screen (`nceval.quick --local`) is running: this replay's driving
    core shares the L3 with the timing cores, so it waits (coordinator, 2026-12-03)."""
    done = subprocess.run(["pgrep", "-f", "nceval.quick .*--local"], capture_output=True)
    return done.returncode == 0


def landing_scorer_running() -> bool:
    """Whether a `pool_ab.py run --priority landing` is scoring: it has the GPU first
    (coordinator, 2026-12-03); the replay waits between clips."""
    done = subprocess.run(["pgrep", "-af", "pool_ab.py run"], capture_output=True, text=True)
    return "--priority landing" in done.stdout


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
            while (a.polite and timed_screen_running()) or landing_scorer_running():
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
    ran = [Policy(k[:-4], 0, 0, 0, "none", 0, False) for k in sorted(t)
           if k.endswith("|all") and "cost" in t[k] and k.split("|")[0] != "today"]
    picked = {k: L for k, L in t.items() if k.startswith("picked:") and k.endswith("|all")}
    if picked:
        total = sum(L["n"] for L in picked.values())
        print("oracle selector: share of blocks each recovery wins")
        for k, L in sorted(picked.items()):
            print(f"  {k[7:-4]:20s} {100 * L['n'] / max(total, 1):5.1f} %")
    for p in ran:
        for g in groups:
            L = t[f"{p.name}|{g}"]
            n = L["blocks"]
            print(f"  {p.name:20s} {g:8s} {L['cost'] / n:6.2f} {100 * (L['j'] / L['oj'] - 1):+6.2f} % "
                  f"{100 * (L['j'] / L['tj'] - 1):+6.2f} % {100 * L['recovered'] / n:5.1f} "
                  f"{100 * L['fell'] / n:5.1f}")
        for size in (32, 64):
            if f"{p.name}|size{size}" not in t:
                continue
            L = t[f"{p.name}|size{size}"]
            print(f"  {p.name:20s} {size}x{size}: SAD over oracle {100 * (L['sad'] / L['oracle_sad'] - 1):+.2f} %"
                  f", today's children {100 * (L['today_sad'] / L['oracle_sad'] - 1):+.2f} %")
    cads = sorted({g.split("|")[1] for g in t if "|cad:" in g})
    print("by cadence: positions / J over J-oracle / J against today")
    for c in cads:
        L = t[f"today|{c}"]
        print(f"  {c:10s} today {L['cost'] / L['blocks']:6.2f} {100 * (L['j'] / L['oj'] - 1):+6.2f} %")
        for p in ran:
            L = t[f"{p.name}|{c}"]
            print(f"  {c:10s} {p.name:20s} {L['cost'] / L['blocks']:6.2f} "
                  f"{100 * (L['j'] / L['oj'] - 1):+6.2f} % {100 * (L['j'] / L['tj'] - 1):+6.2f} %")


def worst_clips(done: dict, policy: str, count: int = 8) -> None:
    """Per clip J of `policy` against today's, worst first, and per content class."""
    rows = []
    by_class: dict = {}
    for name, clip in done.items():
        L, T = clip["lines"][f"{policy}|all"], clip["lines"]["today|all"]
        rows.append((100 * (L["j"] / L["tj"] - 1), name, clip["class"],
                     L["cost"] / max(L["blocks"], 1), T["cost"] / max(T["blocks"], 1)))
        c = by_class.setdefault(clip["class"] or "-", [0.0, 0.0, 0.0, 0.0])
        c[0] += L["j"]; c[1] += L["tj"]; c[2] += L["cost"]; c[3] += T["cost"]
    rows.sort(reverse=True)
    worse = sum(r[0] > 0 for r in rows)
    print(f"{policy}: {worse} of {len(rows)} clips worse in J than today; worst:")
    for r in rows[:count]:
        print(f"  {r[0]:+6.2f} %  {r[1]} [{r[2]}]  positions {r[3]:.1f} against {r[4]:.1f}")
    for k, c in sorted(by_class.items()):
        print(f"  class {k:10s} J {100 * (c[0] / c[1] - 1):+6.2f} %  positions "
              f"{100 * c[2] / max(c[3], 1):5.0f} % of today's")


#: Instructions per 16x16 block of a whole H.264 encode, per rung (T0 frames, 720p): medium
#: 101.8 M a frame (engine-cpu.md "ME kernels", crowd), veryfast 33-42 M (engine-cpu.md
#: "Disposable frames", vidyo1 and crowd: 37 M), slow scaled from medium by the benchmark's
#: speed ratio (front_k.json fps 137.95 / 104.37): estimates for converting positions.
IR_PER_BLOCK = {"veryfast": 37.4e6 / 3600, "medium": 101.8e6 / 3600,
                "slow": 101.8e6 * 137.95 / 104.37 / 3600}
FRONT_K = Path(__file__).resolve().parents[2] / "eval" / "configs" / "front_k.json"


def score(done: dict, conversion: float) -> None:
    """Per rung and group, each policy's score against today: `conversion` x the analysis
    J change (%) + k x dCPU (%), dCPU from the positions saved at `me_policy.IR_PER_POSITION`
    over the rung's instructions a block. The analysis J is not the benchmark's J: its
    `conversion` to benchmark dJ is unknown until a real encode pair calibrates it."""
    k_of = {r: v["k"] for r, v in json.loads(FRONT_K.read_text())["rungs"]["h264"].items()}
    groups: dict = {}
    for clip in done.values():
        for g in ["all", "cad:d4", f"class:{clip['class'] or '-'}"]:
            key = g if not g.startswith("cad") else "cad:d4"
            src = clip["lines"]
            names = [k.split("|")[0] for k in src if k.endswith("|all") and "|" in k]
            for name in names:
                line = src.get(f"{name}|{'all' if g.startswith('class') else g}")
                if line is None:
                    continue
                d = groups.setdefault(key, {}).setdefault(name, {})
                for kk, v in line.items():
                    d[kk] = d.get(kk, 0) + v
    for rung in ("veryfast", "medium", "slow"):
        k = k_of[rung]
        print(f"{rung} (k {k}, {IR_PER_BLOCK[rung]:.0f} Ir a block, conversion {conversion}):")
        for g in ["all", "cad:d4", *sorted(x for x in groups if x.startswith("class:"))]:
            T = groups[g]["today"]
            tpos = (T["vf_cost"] if rung == "veryfast" else T["cost"]) / T["blocks"]
            rows = []
            for name, L in groups[g].items():
                if name in ("today", "outside") or "tj" not in L:
                    continue
                dj = 100 * (L["j"] / L["tj"] - 1)
                dcpu = 100 * (L["cost"] / L["blocks"] - tpos) * mp.IR_PER_POSITION \
                    / IR_PER_BLOCK[rung]
                rows.append((conversion * dj + k * dcpu, name, dj, dcpu))
            rows.sort()
            best = rows[0]
            print(f"  {g:16s} best {best[1]:20s} score {best[0]:+6.2f} (dJ {best[2]:+.2f} %, "
                  f"dCPU {best[3]:+.2f} %); "
                  + ", ".join(f"{n} {sc:+.2f}" for sc, n, _, _ in rows[1:4]))


def half_of(name: str) -> str:
    """A clip's fixed half of the pool: 'fit' or 'held' (by a hash of its name)."""
    import hashlib
    return "fit" if hashlib.sha1(name.encode()).digest()[0] % 2 == 0 else "held"


def merged(paths: list[Path]) -> dict:
    """Several runs' clips, their lines merged (each run may hold other policies)."""
    done: dict = {}
    for path in paths:
        for name, clip in json.loads(path.read_text()).items():
            have = done.setdefault(name, {"clip": name, "class": clip["class"], "lines": {}})
            have["lines"].update(clip["lines"])
    return done


def points(done: dict, clips: set[str], group: str) -> dict[str, tuple[float, float]]:
    """{policy or today: (positions a block, J against today's in %)} over `clips`."""
    tot: dict = {}
    for name in clips:
        for key, line in done[name]["lines"].items():
            if key.endswith(f"|{group}"):
                d = tot.setdefault(key.split("|")[0], {})
                for k, v in line.items():
                    d[k] = d.get(k, 0) + v
    out = {}
    if "today" in tot:
        T = tot["today"]
        out["today medium"] = (T["cost"] / T["blocks"], 0.0)
        out["today veryfast*"] = (T["vf_cost"] / T["blocks"], 0.0)
    for name, L in tot.items():
        if "tj" in L and L["blocks"]:
            out[name] = (L["cost"] / L["blocks"], 100 * (L["j"] / L["tj"] - 1))
    return out


def envelope(pts: dict[str, tuple[float, float]]) -> list[str]:
    """Names on the lower-left front of (positions, J): each strictly better in J than every
    cheaper one."""
    keep, best = [], float("inf")
    for name, (c, j) in sorted(pts.items(), key=lambda kv: (kv[1][0], kv[1][1])):
        if j < best:
            keep.append(name)
            best = j
    return keep


def front(done: dict) -> None:
    """The front chosen on the fitted half and read on both halves, pooled, on distance-4
    frames and per content class."""
    halves = {h: {n for n in done if half_of(n) == h} for h in ("fit", "held")}
    classes = sorted({c["class"] or "-" for c in done.values()})
    for label, group, select in [("pooled", "all", None), ("distance 4", "cad:d4", None),
                                 *[(f"class {c}", "all", c) for c in classes]]:
        sets = {h: {n for n in names if select is None or (done[n]["class"] or "-") == select}
                for h, names in halves.items()}
        fit = points(done, sets["fit"], group)
        held = points(done, sets["held"], group)
        if not fit:
            continue
        chosen = envelope(fit)
        print(f"{label}: front chosen on the fitted half ({len(sets['fit'])} clips), read on "
              f"both (held {len(sets['held'])}): positions / J against today, %")
        for name in chosen:
            f, h = fit[name], held.get(name, (float("nan"), float("nan")))
            print(f"  {name:22s} fit {f[0]:6.2f} {f[1]:+6.2f}   held {h[0]:6.2f} {h[1]:+6.2f}")
        held_front = envelope(held)
        if held_front != chosen:
            print(f"  (the held half's own front: {', '.join(held_front)})")


def main(argv: list[str] | None = None) -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    r = sub.add_parser("run")
    r.add_argument("directory", type=Path, nargs="?", default=DATASET / "oracle",
                   help="NAME.oracle.npz")
    r.add_argument("--records-dir", type=Path, default=DATASET / "records", help="NAME.npz")
    r.add_argument("--recon-dir", type=Path, default=DATASET / "recon",
                   help="NAME.recon.yuv.zst")
    r.add_argument("--clip-dir", type=Path, default=CLIP_DIR)
    r.add_argument("--json", type=Path)
    r.add_argument("--device", default="cuda")
    r.add_argument("--clips", type=lambda s: s.split(","))
    r.add_argument("--sqrt-lambda", type=float, default=mp.SQRT_LAMBDA)
    r.add_argument("--max-frames", type=int, default=0,
                   help="replay only the first N inter frames of each clip (profiling)")
    r.add_argument("--hier", action="store_true",
                   help="also the emulated hierarchical searches (me_hier.VARIANTS)")
    r.add_argument("--policies", type=lambda v: v.split(","),
                   help="names (default: every policy)")
    r.add_argument("--polite", action="store_true",
                   help="before each clip, wait while a PC-timed screen runs")
    q = sub.add_parser("report", help="the tables of finished (or partial) runs")
    q.add_argument("json", type=Path, nargs="+")
    q.add_argument("--worst", default="vf,med-walk,slow-walk")
    q.add_argument("--conversion", type=float, default=1.0,
                   help="benchmark dJ per analysis-J %% (unknown; 1 = read them as equal)")
    a = p.parse_args(argv)
    if a.command == "run":
        a.policies = [p for p in POLICIES if not a.policies or p.name in a.policies]
    if a.command == "report":
        done = merged(a.json)
        report(done)
        front(done)
        for policy in a.worst.split(","):
            worst_clips(done, policy)
        score(done, a.conversion)
        return
    run(a)


if __name__ == "__main__":
    main()
