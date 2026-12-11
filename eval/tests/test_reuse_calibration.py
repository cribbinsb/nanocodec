"""tools/dev/reuse_calibration.py: realised reuse follows carried cells through frames, and
refresh counts the frames until a cell is coded again."""
import sys
from pathlib import Path

from types import SimpleNamespace

import numpy as np

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import reuse_calibration as rc  # noqa: E402


def leaves(frames, carried, mv=(0, 0)):
    """One 16x16 leaf (2x2 cells) per frame at the origin."""
    n = len(frames)
    return {"frame": np.asarray(frames, np.uint32), "x": np.zeros(n, np.uint32),
            "y": np.zeros(n, np.uint32), "log2": np.full((n, 2), 4, np.uint8),
            "mode": np.asarray([1 if c else 0 for c in carried], np.uint8),
            "skip": np.asarray(carried, bool), "mv": np.tile(np.asarray(mv, np.int16), (n, 1))}


def test_a_still_block_is_carried_by_every_later_frame_until_it_is_coded():
    frames = np.arange(4)
    frame = {"temporal_layer": np.zeros(4, np.uint8), "key": np.array([1, 0, 0, 0], np.uint8),
             "reference_distance": np.ones(4, np.uint32), "index": frames}
    # frames 1 and 2 copy, frame 3 codes a residual
    survived, coded, shift, _ = rc.cell_maps(leaves(frames, [False, True, True, False]), frames, 2, 2)
    truth = rc.realised(frame, survived, coded, shift)
    first = list(truth["base"]).index(0)
    # frame 0's cells: carried by frames 1 and 2 (of 3 later frames) to the end
    assert np.allclose(truth["end"][first].astype(float), 2 / 3, atol=1e-3)  # float16
    # its period ends at the next base frame (every frame is base on a flat stream)
    assert np.allclose(truth["period"][first].astype(float), 0)
    assert (truth["refresh"][first] == 3).all()


def test_a_carried_cell_follows_its_vector_into_the_reference():
    frames = np.arange(2)
    # one cell to the right (8 samples = 32 quarter samples)
    survived, _, shift, _ = rc.cell_maps(leaves(frames, [False, True], mv=(32, 0)), frames, 2, 2)
    assert survived[1].all() and (shift[1, :, :, 0] == 1).all()


def synthetic_record(path, forecast_scale):
    """Two base frames of four cells, realised reuse = the forecast scaled."""
    frames = np.array([0, 1])
    forecast = np.array([0.1, 0.4, 0.7, 1.0, 0.2, 0.5, 0.8, 0.9], np.float16)
    prop = np.stack([forecast, forecast, np.full(8, 100)], axis=1).astype(np.float16)
    np.savez(path, clip=path.stem, content_class="static", base_frames=frames,
             frame_index=frames, frame_reference_distance=np.ones(2, np.uint32),
             cell_frame=np.repeat(frames, 4), cell_propagation=prop,
             cell_reuse=np.zeros((8, 8), np.float16), cell_still=np.zeros((8, 2), np.float16),
             realised_h4=(forecast.reshape(2, 4) * forecast_scale).astype(np.float16),
             realised_period=np.zeros((2, 4), np.float16), refresh=np.zeros((2, 4), np.int16))


def test_the_fit_learns_a_scaled_forecast_and_pack_keeps_new_forecasts(tmp_path):
    for name in ("a", "b"):
        synthetic_record(tmp_path / f"{name}.npz", 0.5)
    out = rc.fit(SimpleNamespace(directory=tmp_path, target="h4", json=None))
    assert out["fitted"]["mae"] < out["today"]["mae"]
    rc.pack(SimpleNamespace(directory=tmp_path, out=tmp_path / "packed"))
    packed = np.load(tmp_path / "packed" / "a.npz")
    assert list(packed["base_frames"]) == [0, 1]  # both forecasts are new
