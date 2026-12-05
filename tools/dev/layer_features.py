#!/usr/bin/env python3
"""Decision-time features of the layer decision per mini-GOP window, from one arm's logs
(`layer_truth.py count`: `--structure-log` and `--rate-log`), joined to the window labels
(`layer_fit.py bounds`): docs/handoff/layer-decision-model.md.

    python3 tools/dev/layer_features.py LOGS_DIR/ARM DATASET_DIR

The decision for window w is taken at its T0 frame 4w, before that frame is analysed: its
inputs are what the logs held after frame 4w - 1 (the structure rule's running averages and
the last frame's raw signal; rate control's state: QP, buffer fullness, noise sigma, hints,
camera motion, compensable share), plus the rung's bits per pixel, the picture size, the
frame rate and the key distance.
"""
import sys
from pathlib import Path

import numpy as np
import pandas as pd

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "tools" / "bench")]
WINDOW = 4
STRUCT = ["t_camera", "t_compensable", "t_still", "t_repeat", "t_static", "t_still_motion",
          "t_jitter", "inheritance_loss", "t_quantizer", "camera", "compensable", "still",
          "static", "still_motion"]
#: The search's raw still evidence (sampled frames only): carried forward, and averaged over
#: the last EVIDENCE_SPAN observations, so every decision sees the latest readings.
EVIDENCE = ["ev_moving", "ev_support", "ev_competitive", "ev_isolated", "ev_sad_gain"]
EVIDENCE_SPAN = 4
RATE = ["qp", "buffer_fullness", "residual_sigma", "spatial_hint", "temporal_hint",
        "camera_motion", "compensable", "static_fraction", "level_q", "bytes"]


def main() -> None:
    logs, out = Path(sys.argv[1]), Path(sys.argv[2])
    import fit_gate
    meta = {c["name"]: c for c in fit_gate.clip_entries(None)}
    rows = []
    for log in sorted(logs.glob("*.structure.csv")):
        _, _, clip, rung = log.name[:-len(".structure.csv")].split("__")
        s = pd.read_csv(log)
        r = pd.read_csv(str(log).replace(".structure.csv", ".rate.csv"))
        r = r[["frame", *RATE, "temporal_layer"]].rename(columns={c: f"r_{c}" for c in RATE})
        d = s.merge(r, on="frame")
        for c in (c for c in EVIDENCE if c in d):
            seen = d[c].dropna()
            d[f"{c}_avg"] = seen.rolling(EVIDENCE_SPAN, min_periods=1).mean().reindex(
                d.index).ffill()
            d[c] = d[c].ffill()
        d["r_bytes_trend"] = d.r_bytes.rolling(8, min_periods=1).mean()
        m = meta[clip]
        d["clip"], d["rung"] = clip, int(rung[3:])
        d["bpp"] = d.rung * 1000 / (m["width"] * m["height"] * m["fps"])
        d["log_pixels"] = np.log(m["width"] * m["height"])
        d["fps"] = m["fps"]
        d["family"] = m["family"]
        d["window"] = (d.frame + 1) // WINDOW  # the row after frame 4w-1 decides window w
        d["layered_now"] = d.pattern_layers > 1
        rows.append(d[(d.frame + 1) % WINDOW == 0])
    f = pd.concat(rows, ignore_index=True)
    f["key_distance"] = f.window * WINDOW
    f.to_parquet(out / f"features-{logs.name}.parquet")
    print(f"{len(f)} decision rows, {f['clip'].nunique()} clips -> {out}")


if __name__ == "__main__":
    main()
