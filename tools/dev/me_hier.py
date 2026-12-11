"""The hierarchical analysis search as the encoder runs it, emulated per 64x64 superblock for
the closed-loop replay (`me_closed_loop.py --hier`): a coarse (quarter-level, source against
the reference's source) window around the best of zero, last frame's result and the camera
vector; optionally the owner's coarse-space walk (rule E: while the coarse minimum lies on the
searched area's edge, add the adjacent coarse tile on that side, `coarse_walk.walk`); then the
full-pel window (x -4..3, y -1..1 luma) around the coarse vector against the reconstruction,
each 16x16 keeping its best of the superblock's positions, as today's grid does.

Not modelled (stated in the proposal): the half-level step (charged at its cost, its
refinement not credited), the neighbour superblocks' and last frame's 32x32 extra full-pel
positions, quadrants and mixed motion. The coarse range is cut to what the replay's luma
window holds (`me_closed_loop.WINDOW_X / Y`), +-88 x +-40 luma.
"""

from __future__ import annotations

from dataclasses import dataclass

import numpy as np

import coarse_walk as cw

#: Luma samples a coarse sample.
SCALE = cw.SCALE
#: The coarse range the replay can follow to full-pel (inside its +-96 x +-48 luma window).
RANGE_X, RANGE_Y = 22, 10
#: Today's full-pel window (`analysis.window_half_width` 4, height 1): x -4..3, y -1..1.
FULL_X, FULL_Y = range(-4, 4), range(-1, 2)
#: Positions a 16x16 block, in `me_policy` units (one 16x16 all-row SAD): a coarse superblock
#: position is a 16x16 coarse block on even rows (128 samples) shared by sixteen 16x16s; a
#: full-pel superblock position is 64x64 on even rows (2,048) shared by sixteen; the half
#: level's 24 positions of a 32x32 half block on even rows (512) shared by sixteen.
COARSE_UNIT = 128 / 256 / 16
FULL_UNIT = 2048 / 256 / 16
HALF_LEVEL = 24 * 512 / 256 / 16


@dataclass(frozen=True)
class Hier:
    name: str
    wx: int
    wy: int
    walk: str = ""        # "" (none) | "tile" | "step" | "grow" (the owner's rows / side blocks)
    max_tiles: int = 0
    #: Ties toward the window centre (True; every walk variant) or the raster-order first
    #: minimum (False), which today's SIMD scans keep.
    centre_ties: bool = False


VARIANTS = (
    Hier("hier-33x9", 16, 4),
    Hier("hier-33x9-centre", 16, 4, centre_ties=True),
    Hier("hier-9x3-E", 4, 1, "tile", 4),
    Hier("hier-9x5-E", 4, 2, "tile", 4),
    Hier("hier-17x5-E", 8, 2, "tile", 2),
    Hier("hier-9x3-grow", 4, 1, "grow", 12),
)


def coarse_map(src: np.ndarray, ref: np.ndarray, t, device):
    """Per superblock the coarse SAD of every position within the range:
    [sb rows, sb cols, 2 RANGE_Y + 1, 2 RANGE_X + 1]."""
    cur = cw.coarse(src)
    prv = cw.coarse(ref)
    hq, wq = cur.shape[0] // 16 * 16, cur.shape[1] // 16 * 16
    cur = t.as_tensor(cur[:hq, :wq].astype(np.int16), device=device)
    prv = t.as_tensor(prv[:hq, :wq].astype(np.int16), device=device)
    return cw.maps(cur, prv, RANGE_X, RANGE_Y, {"sb": 16}, t)["sb"]


def search(variant: Hier, cmap, s16, centres, t, window=(96, 48)):
    """Per 16x16 of the frame (rows x cols of `s16`): (vector [n, 2] luma, positions [n]),
    and per superblock its coarse vector in luma [sb, 2] (the next frame's centre)."""
    sr, sc = cmap.shape[:2]
    m = cmap.reshape(sr * sc, 2 * RANGE_Y + 1, 2 * RANGE_X + 1)
    dev = m.device
    b = t.arange(sr * sc, device=dev)[:, None]
    cx = (t.div(centres[..., 0], SCALE, rounding_mode="floor") + RANGE_X).clamp(0, 2 * RANGE_X)
    cy = (t.div(centres[..., 1], SCALE, rounding_mode="floor") + RANGE_Y).clamp(0, 2 * RANGE_Y)
    pick = m[b, cy, cx].argmin(1, keepdim=True)
    cx = cx.gather(1, pick)[:, 0].clamp(variant.wx, 2 * RANGE_X - variant.wx)
    cy = cy.gather(1, pick)[:, 0].clamp(variant.wy, 2 * RANGE_Y - variant.wy)
    k = centres.shape[1]
    coarse_pos = t.full((sr * sc,), float((2 * variant.wx + 1) * (2 * variant.wy + 1) + k),
                        device=dev)
    if variant.walk or variant.centre_ties:
        # The proposal's searches break ties toward the centre (`coarse_walk.tie_broken`);
        # today's window keeps the raster-order first minimum, as the encoder's scan does.
        m = cw.tie_broken(m, cy, cx, t)
    if variant.walk == "grow":
        _, by, bx, pos, _ = cw.grow(m, cy, cx, variant.wy, variant.wx, t, variant.max_tiles)
        coarse_pos = pos + k
    elif variant.walk:
        _, by, bx, pos, _ = cw.walk(m, cy, cx, variant.wy, variant.wx, variant.walk, t,
                                    variant.max_tiles)
        coarse_pos = pos + k
    else:
        _, by, bx = cw.window_min(m, cy, cx, variant.wy, variant.wx, t)
    coarse_mv = t.stack([(bx - RANGE_X) * SCALE, (by - RANGE_Y) * SCALE], -1)
    # Full-pel: the superblock's 24 positions; each 16x16 keeps its best.
    rows, cols = s16.shape[:2]
    nx = s16.shape[3]
    offs = t.tensor([(dx, dy) for dy in FULL_Y for dx in FULL_X], device=dev)
    sb_of = (t.arange(rows, device=dev)[:, None] // 4 * sc
             + t.arange(cols, device=dev)[None, :] // 4).clamp(max=sr * sc - 1).reshape(-1)
    cand = coarse_mv[sb_of][:, None, :] + offs[None]                       # [n, 24, 2]
    wxl, wyl = window
    x = cand[..., 0].clamp(-wxl, wxl) + wxl
    y = cand[..., 1].clamp(-wyl, wyl) + wyl
    flat = s16.reshape(rows * cols, -1)
    sads = flat.gather(1, y * nx + x)
    if variant.walk or variant.centre_ties:
        # Full-pel ties toward the coarse vector too.
        sads = sads.long() * cw.TIE + offs.abs().sum(1)[None]
    at = sads.argmin(1, keepdim=True)
    mv = cand.gather(1, at[..., None].expand(-1, 1, 2))[:, 0]
    cost = coarse_pos[sb_of] * COARSE_UNIT + HALF_LEVEL + len(offs) * FULL_UNIT
    return mv, cost, coarse_mv
