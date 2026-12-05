#!/usr/bin/env python3
"""Pack one arm's reduced per-frame captures (`layer_capture.py`: *.frames.csv with the
structure logs) into one parquet per codec/preset, for models over the frame sequence:

    python3 tools/dev/layer_capture_pack.py CAPTURE_DIR/ARM OUT.parquet

Rows: clip, rung, frame and every capture column (float32), plus the structure log's columns
prefixed st_. A frame index logged twice keeps its last record (the kept coding).
"""
import sys
from pathlib import Path

import numpy as np
import pandas as pd


def main() -> None:
    src, out = Path(sys.argv[1]), Path(sys.argv[2])
    parts = []
    for f in sorted(src.glob("*.frames.csv")):
        name = f.name[: -len(".frames.csv")]
        _, _, clip, rung = name.split("__")
        e = pd.read_csv(f).drop_duplicates("frame", keep="last")
        s = pd.read_csv(src / f"{name}.structure.csv").drop_duplicates("frame", keep="last")
        s = s.add_prefix("st_").rename(columns={"st_frame": "frame"})
        d = e.merge(s, on="frame", how="left")
        d.insert(0, "rung", int(rung[3:]))
        d.insert(0, "clip", clip)
        parts.append(d)
    t = pd.concat(parts, ignore_index=True)
    num = t.select_dtypes("float64").columns
    t[num] = t[num].astype(np.float32)
    t.to_parquet(out)
    print(f"{len(parts)} encodes, {len(t)} frames x {t.shape[1]} -> {out}")


if __name__ == "__main__":
    main()
