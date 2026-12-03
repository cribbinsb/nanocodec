"""tools/dev/me_hier.py: the emulated hierarchical search finds a smooth picture's motion,
with and without the coarse walk, from a zero centre."""
import sys
from pathlib import Path

import numpy as np
import pytest

torch = pytest.importorskip("torch")
REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import me_closed_loop as cl  # noqa: E402
import me_hier  # noqa: E402


def pictures(dx=24, dy=4, h=128, w=192):
    yy, xx = np.mgrid[0:h + 128, 0:w + 128]
    ref = (128 + 60 * np.sin(xx / 13.0) * np.cos(yy / 11.0) + 0.01 * (xx - 90) ** 2
           ).clip(0, 255).astype(np.uint8)
    src = ref[64 + dy:64 + dy + h, 64 + dx:64 + dx + w]
    return src.copy(), ref[64:64 + h, 64:64 + w].copy()


@pytest.mark.parametrize("variant", me_hier.VARIANTS, ids=lambda v: v.name)
def test_finds_the_shift(variant):
    src, ref = pictures()
    cmap = me_hier.coarse_map(src, ref, torch, "cpu")
    s16 = cl.merge4(cl.surface(torch.as_tensor(src.astype(np.int16)),
                               torch.as_tensor(ref.astype(np.int16)), torch), torch)
    sr, sc = cmap.shape[:2]
    centres = torch.zeros((sr * sc, 3, 2), dtype=torch.long)
    mv, cost, cmv = me_hier.search(variant, cmap, s16, centres, torch,
                                   (cl.WINDOW_X, cl.WINDOW_Y))
    rows, cols = s16.shape[:2]
    inner = mv.reshape(rows, cols, 2)[:rows - 2, :cols - 2].reshape(-1, 2)
    hit = (inner == torch.tensor([24, 4])).all(-1).float().mean().item()
    # 24 luma is 6 coarse samples: past a 9-wide window's reach, so only a walk (or the
    # 33x9 window) finds it.
    assert hit > 0.8, (variant.name, hit)
    assert (cost > 0).all()
