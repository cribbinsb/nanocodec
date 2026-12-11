"""Refit the learned size model (inter stage 1 + EMA + stage 2, and the key model) on the shared
representative capture, validate it with whole source groups held out against the shipped weights,
and export it.

    python3 eval/learned/size_model/refit.py cv TABLE --out DIR
    python3 eval/learned/size_model/refit.py export TABLE --out DIR

TABLE: tables.py's per-picture table of the structure-and-size capture
(/mldata/nanocodec-datasets/structure-size-capture-20261210, README there). One dataset for both
learned models (owner, 2026-12-10: "the size model to use the same data, for consistency and
simplicity of reasoning"): parts A, A2, B and D are fitted; part C (dev-B) is never fitted, it is
the confirmation. The legacy captures (rc-size-model-20261208: the old graded pool, which part D
re-captures as a stratum the same way as everything else) are not read. The small-picture and
synthetic coverage capture (rc-size-model-coverage-20261208) is not fitted either: it is scored as a
held-out stress check (pictures of 128x64 to 416x240, stills, synthetic texture).

Weights: every source carries the same total weight, spread over its pictures (a long, busy stream
is not worth more than a short one; a thousand near-identical pictures of one camera are one
source). The networks take no sample weights (sklearn's MLP), so the weights are realised by a
seeded weighted resample of FIT_ROWS rows.

Validation: folds are whole source groups (`folds.fold_of`, shared with the structure trainer): a
catalogue file is its own group, a camera campaign or collection directory one group. Errors are
e = ln(actual / forecast) of the first coding's bits at its step: median |e|, 90th percentile |e|,
share under-forecast by more than 2x, median e (+ = the forecast was low).
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path

import numpy as np
import pandas as pd
from joblib import Parallel, delayed

import spec
from folds import FOLDS, fold_of

COVERAGE = Path("/mldata/nanocodec-datasets/rc-size-model-coverage-20261208/cov-pictures.csv.gz")
SHIPPED = Path(__file__).resolve().parents[3] / "crates/nc-encoder/src/rate_control/size_model"
#: Rows of each weighted resample (the shipped fit had 1.2M unweighted rows).
FIT_ROWS = int(os.environ.get("NC_REFIT_ROWS", 1_000_000))
KEY_FIT_ROWS = 200_000
#: Folds fitted at once (one core and a copy of the table each).
WORKERS = int(os.environ.get("NC_REFIT_WORKERS", 3))
FITTED = "new"
CONFIRMATION_PART = "C"
STREAM_KEYS = ["cond", "clip", "codec", "preset", "T", "rung", "option"]


def load(table: Path, coverage: bool = True) -> pd.DataFrame:
    new = pd.read_csv(table, low_memory=False)
    new["origin"] = np.where(new["cond"] == CONFIRMATION_PART, "devB", FITTED)
    if not coverage:  # cross-validation reads only the fitted rows (memory: coverage is 2.6M rows)
        new = new[new.origin == FITTED]
    cov = pd.read_csv(COVERAGE, low_memory=False) if coverage else new.iloc[:0].copy()
    cov["rung"] = cov["kbps"]  # every coverage row has rung 0: the stream key needs the rate
    cov["origin"], cov["kind"], cov["set"], cov["source"] = "cov", "coverage", "coverage", cov["family"]
    d = pd.concat([new, cov], ignore_index=True)
    d["option"] = d["option"].fillna("")
    d = d.sort_values(STREAM_KEYS + ["frame"], kind="stable").reset_index(drop=True)
    d["sid"] = d.groupby(STREAM_KEYS, sort=False).ngroup()
    d["px"] = d.w * d.h
    d["y"] = np.log(d.first_bits.clip(lower=8) / d.px)
    d["fold"] = d["family"].astype(str).map(fold_of)
    return d


def inter_rows(d: pd.DataFrame) -> pd.DataFrame:
    inter = d[(d.type == "Inter") & (d.repeat == 0) & d.mcs.notna()].reset_index(drop=True)
    inter["slot"] = inter.t.astype(str) + inter.cadence.fillna("").str[:1]
    inter["inter_idx"] = inter.groupby("sid").cumcount()
    return inter


def weights(rows: pd.DataFrame) -> np.ndarray:
    """1 / (the source's pictures) on fitted rows, 0 elsewhere: every source weighs the same."""
    m = (rows.origin == FITTED).to_numpy()
    w = np.zeros(len(rows))
    src = rows.loc[m, "source"].astype(str)
    w[m] = 1.0 / src.map(src.value_counts()).to_numpy()
    return w


def resample(w: np.ndarray, size: int, seed: int) -> np.ndarray:
    return np.random.default_rng(seed).choice(len(w), size=size, replace=True, p=w / w.sum())


def stage1_monotone_net():
    """Stage 1 in its shipped form (16 ReLU units) made monotone in the step BY CONSTRUCTION
    (spec.stage1_signs: the step-carrying inputs' weights sign-constrained, the output layer's
    non-negative): the penalised form still rose on 39-47 % of rows over the step sweep at weights
    300-3000 (2026-12-10, two held-out folds), the unconstrained refit on 72 %."""
    return spec.DeepNet((16,), weight_decay=1e-4, signs=spec.stage1_signs())


def fit_inter(rows: pd.DataFrame, X1: np.ndarray, w: np.ndarray, seed: int):
    """Stage 1 on the weighted resample, the EMA over every row (stream order), then stage 2 on
    the same resample of its residuals. Returns (net1, net2, X2 of every row)."""
    idx = resample(w, FIT_ROWS, seed)
    y = rows.y.to_numpy()
    n1 = stage1_monotone_net().fit(X1[idx], y[idx])
    F = spec.ema_full(rows, n1.predict(X1))
    X2 = spec.stage2_inputs(rows, F, y - F)
    n2 = spec.stage2_net().fit(X2[idx], (y - F)[idx])
    return n1, n2, X2


def forecast(rows: pd.DataFrame, X1: np.ndarray, s1, s2) -> np.ndarray:
    """Stage 1 + EMA + stage 2 of networks (predict functions) over `rows`' own streams."""
    F = spec.ema_full(rows, s1(X1))
    return F + s2(spec.stage2_inputs(rows, F, rows.y.to_numpy() - F))


def shipped_nets():
    return spec.load_rs(SHIPPED / "weights.rs", "S1_"), spec.load_rs(SHIPPED / "weights.rs", "S2_")


def cv_inter(rows: pd.DataFrame, X1: np.ndarray) -> np.ndarray:
    """Held-out forecast of every fitted row: each fold's from networks fitted without its source
    groups (the EMA and stage 2 run over the fold's own streams, as the encoder runs them)."""
    w, fold = weights(rows), rows.fold.to_numpy()

    def one(k: int) -> np.ndarray:
        n1, n2, _ = fit_inter(rows, X1, np.where(fold != k, w, 0), seed=k)
        test = fold == k
        return forecast(rows[test].reset_index(drop=True), X1[test], n1.predict, n2.predict)

    out = np.full(len(rows), np.nan)
    for k, pred in enumerate(Parallel(n_jobs=WORKERS)(delayed(one)(k) for k in range(FOLDS))):
        out[fold == k] = pred
    return out


def first_keys(d: pd.DataFrame) -> pd.DataFrame:
    """First keys with the served cell sd (the key network forecasts first keys; a periodic key's
    forecast is the controller's other path, judged by its logged forecast only)."""
    return d[(d.type == "Key") & (d.pkind != "periodic_key") & d.cell_sd.notna()].reset_index(drop=True)


def slope_report(keys: pd.DataFrame, preds: dict[str, np.ndarray]) -> None:
    """The rate-against-step slope of the key forecasts: per content state coded at several steps
    (part K: one frame, one codec, three target rates), the forecast ln-bits difference between its
    highest and lowest step against the actual one, as a slope in ln bits per ln step."""
    state = keys["clip"].astype(str) + "|" + keys["codec"].astype(str) + "|" + keys["preset"].astype(str)
    ls = np.log(keys["first_step"].to_numpy())
    out = {n: [] for n in preds}
    actual = []
    for _, idx in keys.groupby(state).indices.items():
        if len(idx) < 2:
            continue
        lo, hi = idx[np.argmin(ls[idx])], idx[np.argmax(ls[idx])]
        span = ls[hi] - ls[lo]
        if span < 0.5:
            continue
        actual.append((keys.y.iat[hi] - keys.y.iat[lo]) / span)
        for n, p in preds.items():
            out[n].append((p[hi] - p[lo]) / span)
    a = np.array(actual)
    print(f"\nKEY SLOPE (ln bits per ln step, {len(a)} content states with a step span >= 0.5): actual median {np.median(a):+.3f}")
    for n, v in out.items():
        e = np.array(v) - a
        print(f"  {n:10s} median slope {np.median(v):+.3f}  median |slope error| {np.median(np.abs(e)):.3f}  "
              f"bias {np.median(e):+.3f}")


def stats(e: np.ndarray) -> dict:
    if len(e) == 0:
        return {"n": 0}
    a = np.abs(e)
    return {"n": int(len(e)), "med": float(np.median(a)), "p90": float(np.percentile(a, 90)),
            "under2x": float(100 * np.mean(e > np.log(2))), "bias": float(np.median(e))}


def table(frame: pd.DataFrame, preds: dict[str, np.ndarray], by: list[str]) -> list[dict]:
    """Errors per group of `by` for each prediction (e = y - forecast: ln actual / forecast)."""
    out, y = [], frame.y.to_numpy()
    for key, idx in frame.groupby(by, dropna=False).indices.items():
        row = {"group": key if isinstance(key, tuple) else (key,),
               "sources": int(frame.source.iloc[idx].nunique())}
        for name, p in preds.items():
            ok = idx[~np.isnan(p[idx])]
            row[name] = stats(y[ok] - p[ok])
        out.append(row)
    return out


def print_table(title: str, rows: list[dict], names: list[str]) -> None:
    print(f"\n{title}\n{'group':40s} {'src':>5s} " + "  ".join(f"{n:>30s}" for n in names))
    print(f"{'':40s} {'':5s} " + "  ".join(f"{'med  p90  >2x%  bias      n':>30s}" for _ in names))
    for r in rows:
        cells = [f"{r[n]['med']:.3f} {r[n]['p90']:.2f} {r[n]['under2x']:4.1f} {r[n]['bias']:+.3f} {r[n]['n']:7d}"
                 if r[n]["n"] else f"{'-':>30s}" for n in names]
        print(f"{'/'.join(map(str, r['group']))[:40]:40s} {r['sources']:5d} " + "  ".join(f"{c:>30s}" for c in cells))


def dataset_kind(frame: pd.DataFrame) -> np.ndarray:
    """dev-A/<ours | vc1k | aomctc>, extra/<collection>, old-pool (the old graded pool's sources,
    re-captured), dev-B/<kind>, or coverage."""
    kind = frame["kind"].fillna(frame["origin"]).astype(str)
    group = frame["set"].fillna(frame["origin"]).astype(str).str.replace("extra-D", "extra")
    return np.where(kind.str.startswith("old-pool"), "old-pool (re-captured)", group + "/" + kind)


def report(title: str, frame: pd.DataFrame, preds: dict[str, np.ndarray], splits: list[list[str]]) -> None:
    for by in splits:
        print_table(f"{title}: by {' x '.join(by)}", table(frame, preds, by), list(preds))


def coverage_report(cov: pd.DataFrame, preds: dict[str, np.ndarray]) -> None:
    """The stress check: small pictures, stills and synthetic texture, never fitted by the refit
    (the shipped model fitted half of these streams: its figures here are partly in sample)."""
    cov = cov.assign(size=cov.w.astype(str) + "x" + cov.h.astype(str),
                     content=np.where(cov.family.astype(str).str.startswith("synthetic"), "synthetic", "camera"))
    report("STRESS: coverage capture (refit never fitted it)", cov, preds, [["size"], ["content"], ["codec"]])


def cv(a) -> None:
    d = load(a.table, coverage=False)
    inter = inter_rows(d)
    fit = inter[(inter.origin == FITTED).to_numpy()].reset_index(drop=True)
    X1 = spec.stage1_inputs(fit)
    s1, s2 = shipped_nets()
    preds = {"shipped": forecast(fit, X1, s1, s2),
             "logged": np.log(fit.forecast.where(fit.forecast > 0) / fit.px).to_numpy(),
             "refit": cv_inter(fit, X1)}
    fit["dkind"] = dataset_kind(fit)
    report("INTER, fitted sources held out by source group", fit, preds,
           [["dkind"], ["codec"], ["pkind"], ["dkind", "pkind"]])
    print_table("INTER, all fitted sources", table(fit.assign(all="all"), preds, ["all"]), list(preds))
    keys = first_keys(d)
    keys = keys[keys.origin == FITTED].reset_index(drop=True)
    kx = spec.key_inputs(keys)
    kw = weights(keys)
    kp = np.full(len(keys), np.nan)
    for f in range(FOLDS):
        m = keys.fold.to_numpy() == f
        idx = resample(np.where(~m, kw, 0), KEY_FIT_ROWS, seed=100 + f)
        kp[m] = spec.key_net().fit(kx[idx], keys.y.to_numpy()[idx]).predict(kx[m])
    keys["dkind"] = dataset_kind(keys)
    kpreds = {"shipped": spec.load_rs(SHIPPED / "key_weights.rs", "KEY_")(kx),
              "logged": np.log(keys.forecast.where(keys.forecast > 0) / keys.px).to_numpy(), "refit": kp}
    report("FIRST KEYS, held out by source group", keys, kpreds, [["dkind"], ["codec"]])
    keys["size"] = np.where(keys["w"] * keys["h"] <= 416 * 240, "small (<= 416x240)", "encode size")
    report("FIRST KEYS by picture size", keys, kpreds, [["size", "codec"]])
    slope_report(keys, {n: v for n, v in kpreds.items() if n != "logged"})
    periodic = d[(d.type == "Key") & (d.pkind == "periodic_key") & (d.origin == FITTED)].reset_index(drop=True)
    periodic["dkind"] = dataset_kind(periodic)
    report("PERIODIC KEYS (the controller's own path; logged forecast only)", periodic,
           {"logged": np.log(periodic.forecast.where(periodic.forecast > 0) / periodic.px).to_numpy()},
           [["dkind"]])
    a.out.mkdir(parents=True, exist_ok=True)
    pd.DataFrame({"sid": fit.sid, "frame": fit.frame, **preds}).to_parquet(a.out / "cv_inter.parquet")


def export(a) -> None:
    d = load(a.table)
    inter = inter_rows(d)
    fit = inter[(inter.origin == FITTED).to_numpy()].reset_index(drop=True)
    X1 = spec.stage1_inputs(fit)
    w = weights(fit)
    n1, n2, X2 = fit_inter(fit, X1, w, seed=99)
    keys = first_keys(d)
    kfit = keys[keys.origin == FITTED].reset_index(drop=True)
    kx = spec.key_inputs(kfit)
    kidx = resample(weights(kfit), KEY_FIT_ROWS, seed=199)
    kn = spec.key_net().fit(kx[kidx], kfit.y.to_numpy()[kidx])
    out = a.out
    out.mkdir(parents=True, exist_ok=True)
    head = ["//! Generated by eval/learned/size_model/refit.py export from the structure-and-size capture",
            "//! (/mldata/nanocodec-datasets/structure-size-capture-20261210: dev-A, the extra sources and the",
            "//! old graded pool's sources, equal weight per source; dev-B never fitted). Stage 1 (S1_*): clamp,",
            "//! standardise, ReLU hidden, linear out on S1_INPUTS -> ln bpp; F = stage 1 + per-slot EMA",
            "//! (EMA_WEIGHT; a slot's first observation sets it at full weight). Stage 2 (S2_*): same form on",
            "//! S2_INPUTS -> correction g; forecast ln bpp = F + g.", "",
            "use super::network::Layer;", "",
            f"pub const EMA_WEIGHT: f32 = {spec.EMA_WEIGHT};", f"pub const PREV_SLOPE: f32 = {spec.PREV_SLOPE};", ""]
    (out / "weights.rs").write_text("\n".join(head + spec.rs_block("S1_", n1, spec.S1_NAMES)
                                               + spec.rs_block("S2_", n2, spec.S2_NAMES)))
    khead = ["//! Generated by eval/learned/size_model/refit.py export from the structure-and-size capture's",
             "//! first keys (the served cell sd), equal weight per source. Key picture: ln(first-coding bits /",
             "//! luma pixels) = KEY_B2 + KEY_W2 . relu(KEY_B1 + KEY_W1 . z), z the inputs clamped to",
             "//! [KEY_LO, KEY_HI] and standardised by KEY_MEAN / KEY_SCALE. ln_step = ln S (sample levels);",
             "//! ln_cell_sd = ln(1 + mean 8x8 luma cell sd); ln_pixels = ln(luma samples); codec_* one-hot.", "",
             "use super::network::Layer;", ""]
    (out / "key_weights.rs").write_text("\n".join(khead + spec.rs_block("KEY_", kn, spec.KEY_NAMES)))
    f = lambda name, v: f"pub const {name}: [f32; {len(v)}] = [{', '.join(f'{x:.7e}' for x in v)}];"  # noqa: E731
    (out / "train_range.rs").write_text(
        "//! Training ranges (min, max over the fitting rows) of the refit's stage-2 inputs (S2_INPUTS\n"
        "//! order, computed with the final stage 1 + EMA), read by stage 2's gate (`stage2.rs`), and of the\n"
        "//! key model's inputs, read by its margin (`learned.rs`). Written by\n"
        "//! eval/learned/size_model/refit.py export.\n\n"
        + f("S2_TRAIN_MIN", X2.min(0)) + "\n" + f("S2_TRAIN_MAX", X2.max(0)) + "\n"
        "/// The key model's inputs (KEY_INPUTS order).\n"
        + f("KEY_TRAIN_MIN", kx.min(0)) + "\n" + f("KEY_TRAIN_MAX", kx.max(0)) + "\n")
    rng = np.random.default_rng(0)
    with open(out / "test_vectors.txt", "w") as fh:
        fh.write(f"# {len(spec.S1_NAMES)} stage-1 inputs, stage-1 output, {len(spec.S2_NAMES)} stage-2 inputs, "
                 "stage-2 output\n")
        for i in rng.choice(len(fit), 200, replace=False):
            fh.write(" ".join(f"{v:.9g}" for v in X1[i]) + f" {n1.predict(X1[i:i + 1])[0]:.9g} "
                     + " ".join(f"{v:.9g}" for v in X2[i]) + f" {n2.predict(X2[i:i + 1])[0]:.9g}\n")
    with open(out / "key_test_vectors.txt", "w") as fh:
        fh.write(f"# {len(spec.KEY_NAMES)} inputs (KEY_INPUTS order) then ln bpp\n")
        for i in rng.choice(len(kfit), 200, replace=False):
            fh.write(" ".join(f"{v:.9g}" for v in kx[i]) + f" {kn.predict(kx[i:i + 1])[0]:.9g}\n")
    s1, s2 = shipped_nets()
    sk = spec.load_rs(SHIPPED / "key_weights.rs", "KEY_")
    # dev-B: the final networks against the shipped ones (confirmation; nothing here was fitted on it)
    a_families = set(d.loc[(d.origin == FITTED) & (d["set"] == "dev-A"), "family"].astype(str))
    devb = inter[(inter.origin == "devB").to_numpy()].reset_index(drop=True)
    if len(devb):
        Xb = spec.stage1_inputs(devb)
        devb["shared"] = np.where(devb.family.astype(str).isin(a_families), "shared-source", "new-source")
        devb["dkind"] = dataset_kind(devb)
        preds = {"shipped": forecast(devb, Xb, s1, s2), "refit": forecast(devb, Xb, n1.predict, n2.predict)}
        report("INTER, dev-B (confirmation, never fitted)", devb, preds, [["shared", "dkind"], ["pkind"], ["codec"]])
        kb = keys[keys.origin == "devB"].reset_index(drop=True)
        if len(kb):
            kbx = spec.key_inputs(kb)
            kb["shared"] = np.where(kb.family.astype(str).isin(a_families), "shared-source", "new-source")
            report("FIRST KEYS, dev-B", kb, {"shipped": sk(kbx), "refit": kn.predict(kbx)}, [["shared"]])
    cov = inter[(inter.origin == "cov").to_numpy()].reset_index(drop=True)
    Xc = spec.stage1_inputs(cov)
    coverage_report(cov, {"shipped": forecast(cov, Xc, s1, s2), "refit": forecast(cov, Xc, n1.predict, n2.predict)})
    kc = keys[keys.origin == "cov"].reset_index(drop=True)
    if len(kc):
        kcx = spec.key_inputs(kc)
        report("STRESS: coverage first keys", kc.assign(size=kc.w.astype(str) + "x" + kc.h.astype(str)),
               {"shipped": sk(kcx), "refit": kn.predict(kcx)}, [["size"]])
    (out / "fit.json").write_text(json.dumps({"inter_rows": int(len(fit)), "key_rows": int(len(kfit)),
                                              "sources": int(fit.source.nunique()), "fit_rows": FIT_ROWS},
                                             indent=1) + "\n")
    print("exported", out)


#: The exported key network's form: 64 x 32 ReLU units (the capacity study, 2026-12-10: the median
#: at the encode size plateaus from here, 0.062 -> 0.059 at 128 x 64 x 32; 2,656 multiply-adds, 24
#: evaluations per key), weight decay 1e-3.
KEY_FORM = (64, 32)
KEY_WEIGHT_DECAY = 1e-3


#: Monotonicity in the step: the fits penalise any rise of the forecast over the fitted step range
#: (spec.DeepNet `monotone`), and an export is refused where a sweep over the range on 2,000 rows
#: rises by more than MONOTONE_GATE ln anywhere: the level solve and the key retries invert the
#: forecast in the step (2026-12-10: the unconstrained refits rose on 40-70 % of rows).
MONOTONE_WEIGHT = 300.0
MONOTONE_GATE = 1e-3
SWEEP = np.linspace(0.69, 6.5, 60)


def key_rise(predict, X) -> float:
    """The largest rise of the key forecast between neighbouring steps of a sweep over the range."""
    P = []
    for g in SWEEP:
        Xg = X.copy()
        Xg[:, 0] = g
        P.append(predict(Xg))
    return float(np.diff(np.array(P).T, axis=1).max())


def export_key(a) -> None:
    """The key network alone (KEY_FORM), fitted on every fitted first key, written with its test
    vectors and its input ranges (appended to OUT/train_range.rs, which `export` wrote)."""
    d = load(a.table, coverage=False)
    keys = first_keys(d)
    keys = keys[keys.origin == FITTED].reset_index(drop=True)
    kx = spec.key_inputs(keys)
    idx = resample(weights(keys), KEY_FIT_ROWS, seed=199)
    kn = spec.DeepNet(KEY_FORM, weight_decay=KEY_WEIGHT_DECAY, monotone=spec.key_coarser,
                      monotone_weight=MONOTONE_WEIGHT).fit(kx[idx], keys.y.to_numpy()[idx])
    rise = key_rise(kn.predict, kx[np.random.default_rng(0).choice(len(kx), 2000, replace=False)])
    if rise > MONOTONE_GATE:
        raise SystemExit(f"refused: the key network rises {rise:.4f} ln with the step somewhere (gate {MONOTONE_GATE})")
    out = a.out
    khead = ["//! Generated by eval/learned/size_model/refit.py export-key from the structure-and-size capture's",
             "//! first keys (/mldata/nanocodec-datasets/structure-size-capture-20261210: stream first keys and the",
             "//! one-frame key arm, the served cell sd), equal weight per source. Key picture: ln(first-coding",
             f"//! bits / luma pixels), a {' x '.join(map(str, KEY_FORM))} ReLU network on the inputs clamped to",
             "//! [KEY_LO, KEY_HI] and standardised by KEY_MEAN / KEY_SCALE (network.rs). ln_step = ln S (sample",
             "//! levels); ln_cell_sd = ln(1 + mean 8x8 luma cell sd); ln_pixels = ln(luma samples); codec_* one-hot.",
             "", "use super::network::Layer;", ""]
    (out / "key_weights.rs").write_text("\n".join(khead + spec.rs_block("KEY_", kn, spec.KEY_NAMES)))
    rng = np.random.default_rng(0)
    with open(out / "key_test_vectors.txt", "w") as fh:
        fh.write(f"# {len(spec.KEY_NAMES)} inputs (KEY_INPUTS order) then ln bpp\n")
        for i in rng.choice(len(keys), 200, replace=False):
            fh.write(" ".join(f"{v:.9g}" for v in kx[i]) + f" {kn.predict(kx[i:i + 1])[0]:.9g}\n")
    f = lambda name, v: f"pub const {name}: [f32; {len(v)}] = [{', '.join(f'{x:.7e}' for x in v)}];"  # noqa: E731
    tr = (out / "train_range.rs").read_text()
    tr = tr[:tr.index("/// The key model's inputs")] if "/// The key model's inputs" in tr else tr
    (out / "train_range.rs").write_text(tr + "/// The key model's inputs (KEY_INPUTS order).\n"
                                        + f("KEY_TRAIN_MIN", kx.min(0)) + "\n" + f("KEY_TRAIN_MAX", kx.max(0)) + "\n")
    print("exported the key network", KEY_FORM, "to", out)


def main() -> None:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("cv", "export", "export-key"):
        p = sub.add_parser(name)
        p.add_argument("table", type=Path)
        p.add_argument("--out", type=Path, required=True)
    a = ap.parse_args()
    {"cv": cv, "export": export, "export-key": export_key}[a.cmd](a)


if __name__ == "__main__":
    main()
