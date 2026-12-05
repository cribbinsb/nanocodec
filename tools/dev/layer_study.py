#!/usr/bin/env python3
"""The layer-decision feature study's tables (docs/handoff/layer-decision-model.md, "Feature
study"): mini-GOP-aligned labels for every arm against a reference arm, and decision-time
features from the encoder capture (`layer_capture.py`), the source features
(`layer_source_features.py`) and the structure/rate logs.

    python3 tools/dev/layer_study.py labels DATASET/CODEC-PRESET --ref F --arms L,T2,... --out FILE
    python3 tools/dev/layer_study.py features CAPTURE_DIR/ARM SOURCE.parquet JOBS.json --out FILE

**Alignment.** In an adaptive stream the key's mini-GOP spans frames 0-1 and the layered T0
frames sit at frame % 4 == 2 (checked on every L-arm encode: 0 0 0 2 1 2 0 2 1 2 ...). So
mini-GOP m is frames 4m+2 .. 4m+5 and its decision is taken at frame 4m+2 with what the encoder
held after frame 4m+1. (layer_fit.py's windows 4w..4w+3 straddle two mini-GOPs.) Decisions
start at m = 1 (the rule and the model wait for the first observation); a block of B mini-GOPs
is m = 1+B b .. B+B b.

**Labels** (per clip, rung, mini-GOP and arm X against the reference arm R): layer_fit's
linearised rate-equivalent gain g (R's local RD slopes), the CPU share cpu and the cost
c = -g + k cpu (k the rung's front slope), negative where X moves the front forward.

**Features** (per decision): for every per-frame column, its value at the last frame and its
means over the last 4, 8, 16 and 32 frames and since the key, the p10/p50/p90/max over the last
16 and the trend (last 4 minus last 16). Columns: `src_` source features at distance 1, 2, 4 and
their growth ratios (the same in every arm); `e1_` the encoder capture over distance-1 frames
only (present whatever structure runs); `ea_` the capture over every frame (depends on the
running structure: leak-prone by construction); `st_` the structure log (the current model's
inputs); `rs_` rate control's state (leak-prone, analysis only); context: bpp, log_pixels, fps.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

REPO = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / "tools" / "dev"), str(REPO / "tools" / "bench")]
import layer_fit  # noqa: E402

PHASE = 2
GOP = 4
SPANS = (4, 8, 16, 32)
QSPAN = 16
#: Capture columns that describe the frame's coding context rather than its content.
CONTEXT = {"frame", "key", "temporal_layer", "width", "height", "sb_log2", "key_distance",
           "ref_distance", "grid", "n_sb"}
#: Rate control's state in the capture (leak-prone: where an arm's bits fell).
RATE_STATE = {"quantizer", "step", "lambda_", "rate_fullness", "rate_budget", "rate_level_q",
              "rate_cadence"}
STRUCT = ["t_camera", "t_compensable", "t_still", "t_repeat", "t_static", "t_still_motion",
          "t_jitter", "camera", "compensable", "still", "static", "still_motion"]
EVIDENCE = ["ev_moving", "ev_support", "ev_competitive", "ev_isolated", "ev_sad_gain"]


def minigop(frame):
    return (np.asarray(frame) - PHASE) // GOP


# --- labels -------------------------------------------------------------------------------------

def labels(a) -> None:
    ds = Path(a.dataset)
    codec, preset = ds.name.split("-", 1)
    k = layer_fit.front_k(codec, preset)
    ref = layer_fit.frame_metrics(pd.read_parquet(ds / f"frames-{a.ref}.parquet"))
    sl = layer_fit.slopes(ref)
    parts = []
    for arm in a.arms.split(","):
        x = layer_fit.frame_metrics(pd.read_parquet(ds / f"frames-{arm}.parquet"))
        m = ref.merge(x, on=["clip", "rung", "frame"], suffixes=("_f", "_x")).merge(
            sl, on=["clip", "rung"])
        n = m.groupby(["clip", "rung"]).frame.transform("count")
        tot_b = m.groupby(["clip", "rung"]).bytes_f.transform("sum")
        tot_i = m.groupby(["clip", "rung"]).instr_f.transform("sum")
        q = sum((m[f"{q}_x"] - m[f"{q}_f"]) / (n * m[f"s_{q}"]) for q in layer_fit.METRICS) / 3
        m["g"] = 100 * (q - (m.bytes_x - m.bytes_f) / tot_b)
        m["cpu"] = 100 * (m.instr_x - m.instr_f) / tot_i
        m["mg"] = minigop(m.frame)
        w = m.groupby(["clip", "rung", "mg"]).agg(g=("g", "sum"), cpu=("cpu", "sum"),
                                                  cls=("class_f", "first")).reset_index()
        w["c"] = -w.g + k * w.cpu
        w["arm"] = arm
        parts.append(w)
        clip = w.groupby(["clip", "rung"]).c.sum().groupby(level=0).mean()
        print(f"{arm} vs {a.ref}: {w["clip"].nunique()} clips, whole-clip cost {clip.mean():+.2f}")
    out = pd.concat(parts, ignore_index=True)
    out["k"] = k
    out.to_parquet(a.out)
    print(f"-> {a.out}")


# --- features ----------------------------------------------------------------------------------

def source_derived(s: pd.DataFrame) -> pd.DataFrame:
    """Growth ratios across distances and the scene-change sums (per frame)."""
    s = s.copy()
    eps = 0.05
    for kind in ("best", "zero", "best_tex", "zero_tex", "best_p90"):
        b1 = s[f"s1_{kind}"] + eps
        s[f"r21_{kind}"] = (s[f"s2_{kind}"] + eps) / b1
        s[f"r41_{kind}"] = (s[f"s4_{kind}"] + eps) / b1
        s[f"lin4_{kind}"] = (s[f"s4_{kind}"] + eps) / (4 * b1)
    for d in (1, 2, 4):
        s[f"s{d}_best_noise"] = s[f"s{d}_best"] / s.noise_sigma_src.clip(lower=0.25)
        s[f"s{d}_zero_noise"] = s[f"s{d}_zero"] / s.noise_sigma_src.clip(lower=0.25)
    s["gain_41"] = s.s4_gain - s.s1_gain
    s["edge_41"] = s.s4_mv_edge - s.s1_mv_edge
    s["agree_41"] = s.s4_mv_agree - s.s1_mv_agree
    g = s.groupby("clip").s1_zero
    sum2 = g.transform(lambda v: v.rolling(2).sum())
    sum4 = g.transform(lambda v: v.rolling(4).sum())
    s["scsum2_ratio"] = (s.s2_zero + eps) / (sum2 + eps)
    s["scsum4_ratio"] = (s.s4_zero + eps) / (sum4 + eps)
    return s


def aggregate(frame: pd.DataFrame, cols: list[str], prefix: str, at: np.ndarray) -> dict:
    """Decision-time aggregates (module doc) of `cols` taken after frames `at` (inclusive)."""
    x = frame[cols].astype(float)
    out = {}
    pos = np.searchsorted(frame.frame.values, at)
    valid = (pos < len(frame)) & (frame.frame.values[np.minimum(pos, len(frame) - 1)] == at)
    pos = np.minimum(pos, len(frame) - 1)

    def pick(df, tag):
        v = df.values[pos]
        v[~valid] = np.nan
        for i, c in enumerate(cols):
            out[f"{prefix}{c}__{tag}"] = v[:, i]

    pick(x.ffill(), "last")
    for span in SPANS:
        pick(x.rolling(span, min_periods=1).mean(), f"m{span}")
    pick(x.expanding().mean(), "mkey")
    roll = x.rolling(QSPAN, min_periods=2)
    for q in (0.1, 0.5, 0.9):
        pick(roll.quantile(q), f"q{int(q * 100)}")
    pick(roll.max(), "max16")
    pick(x.rolling(4, min_periods=1).mean() - x.rolling(16, min_periods=1).mean(), "trend")
    return out


def structure_history(e: pd.DataFrame, at: np.ndarray) -> dict:
    """The running structure at each decision (on-policy inputs: the encoder knows them): per
    mini-GOP whether it was layered (a frame above T0 in it), the current state, how many
    mini-GOPs it has held, the changes and layered share over the last 4, 8 and 16 mini-GOPs
    and since the key, and the frames since the key."""
    layer = e.set_index("frame").temporal_layer
    n_mg = int((at.max() + 1 - PHASE) // GOP)
    mg_layered = np.array([float((layer.reindex(range(GOP * m + PHASE, GOP * m + PHASE + GOP))
                                  .fillna(0) > 0).any()) for m in range(n_mg)])
    out = {k: [] for k in ("hist_layered_now", "hist_held", "hist_changes4", "hist_changes8",
                           "hist_changes16", "hist_changes_key", "hist_layered4",
                           "hist_layered8", "hist_layered16", "hist_layered_key",
                           "hist_frames_since_key")}
    for f in at:
        m = int((f + 1 - PHASE) // GOP)  # decision for mini-GOP m: mini-GOPs < m are known
        past = mg_layered[:m]
        if len(past) == 0:
            past = np.zeros(1)
        ch = np.abs(np.diff(past)) if len(past) > 1 else np.zeros(1)
        now = past[-1]
        held = 1
        while held < len(past) and past[-held - 1] == now:
            held += 1
        out["hist_layered_now"].append(now)
        out["hist_held"].append(held)
        for span in (4, 8, 16):
            out[f"hist_changes{span}"].append(ch[-span:].sum())
            out[f"hist_layered{span}"].append(past[-span:].mean())
        out["hist_changes_key"].append(ch.sum())
        out["hist_layered_key"].append(past.mean())
        out["hist_frames_since_key"].append(f + 1)
    return {k: np.array(v, float) for k, v in out.items()}


def rate_context(out: dict) -> dict:
    """The rate operating point against the content's difficulty: bits per pixel over the
    source's distance-1 prediction error and over its gradient energy (m16 means), the log of
    the coded step and the step over the source noise (rate state from the running stream:
    analysis only, `rs_`)."""
    eps = 1e-3
    bpp = out["bpp"]
    r = {"rc_bpp_over_sad1": bpp / (out["src_s1_best__m16"] + eps),
         "rc_bpp_over_sad4": bpp / (out["src_s4_best__m16"] + eps),
         "rc_bpp_over_grad": bpp / (out["src_grad_q__m16"] + eps),
         "rc_log_bpp": np.log(bpp) * np.ones_like(out["src_grad_q__m16"])}
    r["rs_log_step"] = np.log(np.maximum(out["rs_step__m16"], eps))
    r["rs_step_over_noise"] = out["rs_step__m16"] / np.maximum(out["src_noise_sigma_src__m16"], 0.25)
    return r


def structure_rows(sdir: Path, name: str) -> pd.DataFrame | None:
    s = sdir / f"{name}.structure.csv"
    if not s.exists():
        return None
    d = pd.read_csv(s)
    for c in (c for c in EVIDENCE if c in d):
        seen = d[c].dropna()
        d[f"{c}_avg"] = seen.rolling(4, min_periods=1).mean().reindex(d.index).ffill()
    return d


def features(a) -> None:
    cap = Path(a.capture)
    src = source_derived(pd.read_parquet(a.source))
    src_cols = [c for c in src.columns if c not in ("clip", "frame")]
    jobs = {(j["input"], j["rung"]): j for j in json.loads(Path(a.jobs).read_text())}
    import fit_gate
    meta = {c["name"]: c for c in fit_gate.clip_entries(None)}
    rows = []
    files = sorted(cap.glob("*.frames.csv"))
    for i, f in enumerate(files):
        name = f.name[: -len(".frames.csv")]
        _, _, clip, rung = name.split("__")
        rung = int(rung[3:])
        # a few encodes (8 of 684 at H.264 veryfast) record a frame index twice (re-coded or
        # held frames); the last record is the kept coding
        e = pd.read_csv(f).drop_duplicates("frame", keep="last").sort_values("frame") \
            .reset_index(drop=True)
        n = int(e.frame.max()) + 1
        at = np.array([GOP * m + PHASE - 1 for m in range(1, (n - PHASE) // GOP)])
        ecols = [c for c in e.columns if c not in CONTEXT and c not in RATE_STATE]
        inter = e.key == 0
        ea = e.copy()
        ea.loc[~inter, ecols] = np.nan
        e1 = ea.copy()
        e1.loc[e1.ref_distance != 1, ecols] = np.nan
        out = {"clip": clip, "rung": rung, "mg": (at + 1 - PHASE) // GOP}
        out.update(aggregate(e1, ecols, "e1_", at))
        out.update(aggregate(ea, ecols, "ea_", at))
        rs = e[["frame", "quantizer", "step", "rate_fullness", "rate_level_q"]].copy()
        out.update(aggregate(rs, ["quantizer", "step", "rate_fullness", "rate_level_q"], "rs_", at))
        out.update(structure_history(e, at))
        s = structure_rows(cap, name)
        if s is not None:
            cols = [c for c in STRUCT + [f"{c}_avg" for c in EVIDENCE] if c in s]
            out.update(aggregate(s, cols, "st_", at))
        sc = src[src["clip"] == clip].sort_values("frame").reset_index(drop=True)
        out.update(aggregate(sc, src_cols, "src_", at))
        job, m = jobs[(clip, rung)], meta[clip]
        out["bpp"] = job["kbps"] * 1000 / (m["width"] * m["height"] * m["fps"])
        out["log_pixels"] = np.log(m["width"] * m["height"])
        out["fps"] = m["fps"]
        out.update(rate_context(out))
        out["family"] = m["family"]
        out["cls"] = job.get("class", "")
        rows.append(pd.DataFrame(out))
        if i % 100 == 0:
            print(f"{i}/{len(files)}", flush=True)
    t = pd.concat(rows, ignore_index=True)
    num = t.select_dtypes("float64").columns
    t[num] = t[num].astype("float32")
    t.to_parquet(a.out)
    print(f"{len(t)} decision rows x {t.shape[1]} columns -> {a.out}")


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    lb = sub.add_parser("labels")
    lb.add_argument("dataset")
    lb.add_argument("--ref", default="F")
    lb.add_argument("--arms", required=True)
    lb.add_argument("--out", required=True)
    ft = sub.add_parser("features")
    ft.add_argument("capture")
    ft.add_argument("source")
    ft.add_argument("jobs")
    ft.add_argument("--out", required=True)
    a = p.parse_args()
    {"labels": labels, "features": features}[a.command](a)


if __name__ == "__main__":
    main()
