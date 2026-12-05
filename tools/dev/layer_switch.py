#!/usr/bin/env python3
"""Switch experiments: the real marginal value of one temporal-layer decision, carry-over
included (docs/handoff/layer-decision-model.md, "Switch experiments").

    python3 tools/dev/layer_switch.py plan --name NAME [--binary BIN]
    python3 tools/dev/layer_switch.py run --name NAME [--expect-minutes 6]
    python3 tools/dev/layer_switch.py analyse --name NAME --dataset DIR

**Design.** On a stratified set of graded pool clips (CLIPS: the coordinator's named clips
plus a seeded draw per content class), the adaptive encoder (main's rule) codes every clip on
the screens' 4-rung ladder as usual, except that the mini-GOPs starting in frames t..t+4n-1
are forced flat (`layers.debug_force_layers=1`) in one stream and L1T3 (`=3`) in its twin.
The two streams are identical before frame t (checked) and differ only by that decision and
whatever it carries into the frames after the span (references, rate control's buffer and
quantizer, the rule's running averages). Switch points SWITCH_FRAMES, spans SPANS mini-GOPs.
The A stream (no force) is coded too, as the check that the build codes main's streams.

**Encodes and scores:** pool_ab's run layout, box coder and GPU scorer (the standard scorer:
per-frame PSNR-Y/U/V, VMAF v1, MS-SSIM and bytes); the run lives under pool_ab.ROOT.

**Label (analyse).** The window label of `layer_fit.py` (g, rate-equivalent gain %, the F
arm's local RD slope and total bytes from the dataset) summed over a frame range of the twin
pair: the span alone, the span plus M following mini-GOPs, and to the end of the clip. The
cheap open-loop label of the same span is the sum of the dataset's L-vs-F window labels
over it. The CPU term is local to the windows coded (no carry-over in instructions) and is
not re-measured here (the box cannot count).
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import pool_ab  # noqa: E402
from pool_ab import devscreen, fit_gate, localscreen  # noqa: E402

CODEC, PRESET, FRAMES = "h264", "veryfast", 150
#: First frame of the forced span (mini-GOP aligned; the key is frame 0).
SWITCH_FRAMES = (24, 64, 104)
#: Mini-GOPs forced (1: one decision; 4: a run of decisions, the usual hysteresis scale).
SPANS = (1, 4)
#: The forced patterns: flat and L1T3.
FORCED = {"F": 1, "L": 3}
WINDOW = 4
#: The coordinator's named clips (layering hurts on the first six; water texture, crowd,
#: pan, bodycam and videocall examples follow).
NAMED = ["pool_drone_rounda_roundabouthd_c004", "fit_static_otw283",
         "pool_fit_lowlight_pp22_093_540p", "pool_fit_lowlight_bdd_drive_360p",
         "static_otw_homes390",
         "vc1k_android_indoor_slowmotion_darklight_1280x720_30_3689555587",
         "pool_waterfall", "pool_midnight_sun", "pool_ducks_take_off_pristine",
         "pool_toddlerfountain_pristine"]
#: Further clips per class, drawn with a fixed seed (30 clips in all).
DRAW = {"crowd": 4, "pan": 4, "bodycam": 3, "videocall": 3, "static": 3, "lowlight": 2,
        "drone": 1}
SEED = 20261205


def choose_clips() -> list[dict]:
    """NAMED plus a seeded draw of DRAW clips per class from the rest of the graded pool."""
    import random
    entries = {c["name"]: c for c in pool_ab.pool_clips(FRAMES)}
    rng = random.Random(SEED)
    chosen = [entries[n] for n in NAMED]
    for cls, count in DRAW.items():
        rest = sorted(n for n, c in entries.items() if c.get("content_class") == cls and n not in NAMED)
        chosen += [entries[n] for n in rng.sample(rest, count)]
    return chosen


def variants() -> dict[str, list[str]]:
    """Family suffix -> the params of each twin (and A, unforced)."""
    out = {"A": []}
    for t in SWITCH_FRAMES:
        for n in SPANS:
            for arm, layers in FORCED.items():
                out[f"t{t}n{n}{arm}"] = [f"layers.debug_force_layers={layers}",
                                          f"layers.debug_force_from={t}",
                                          f"layers.debug_force_frames={WINDOW * n}"]
    return out


def plan(a) -> None:
    run = pool_ab.ROOT / a.name
    if run.exists():
        raise SystemExit(f"{run} exists: pick a fresh name (pool_ab's reuse trap)")
    clips = choose_clips()
    missing = [c for c in clips if not (fit_gate.DEV_CLIPS / f"{c['name']}.yuv.zst").exists()]
    if missing:
        devscreen.make_clips(missing)
    (run / "stage" / "clips").mkdir(parents=True)
    (run / "series" / localscreen.SERIES).mkdir(parents=True)
    (run / "bin").mkdir()
    name = f"nanocodec-{devscreen.fleet.sha256(a.binary)[:12]}"
    shutil.copy2(a.binary, run / "bin" / name)
    family = f"nanocodec-{CODEC}@{PRESET}"
    base = [j for j in devscreen.screen_jobs(CODEC, PRESET, [], [], clips)
            if not j["family"].endswith(devscreen.CAND_SUFFIX)]
    jobs = []
    for suffix, params in variants().items():
        for j in base:
            fam = f"{family}~{suffix}"
            jobs.append({**j, "family": fam,
                         "id": f"{a.name}/{j['id'].replace(family, fam, 1)}",
                         "argv": [f"{{BIN}}/{name}", *devscreen.with_params(j["argv"][1:], params)],
                         "binary_source": str(run / "bin" / name),
                         "binary_sha256": devscreen.fleet.sha256(run / "bin" / name)})
    (run / "jobs.json").write_text(json.dumps(jobs, indent=0) + "\n")
    for clip in clips:
        n = f"{clip['name']}.yuv.zst"
        (run / "stage" / "clips" / n).symlink_to(fit_gate.DEV_CLIPS / n)
    (run / "clips.json").write_text(json.dumps(clips, indent=0) + "\n")
    print(f"plan: {a.name}: {len(clips)} clips, {len(variants())} variants, {len(jobs)} encodes "
          f"(box about {pool_ab.box_minutes(PRESET, len(jobs)):.0f} min, GPU about "
          f"{len(jobs) * pool_ab.SCORE_S_PER_STREAM / 60:.0f} min)")


def run(a) -> None:
    run_dir = pool_ab.ROOT / a.name
    clips = json.loads((run_dir / "clips.json").read_text())
    pool_ab.encode_on_box(run_dir, clips, FRAMES, a.expect_minutes, "research")
    pool_ab.score(run_dir, "research")
    shutil.rmtree(run_dir / "series" / localscreen.SERIES / "streams", ignore_errors=True)
    shutil.rmtree(run_dir / "bin", ignore_errors=True)


def frames_table(run_dir: Path):
    """Per variant, clip, rung and frame: the scored metrics and bytes."""
    import pandas as pd
    jobs = {j["id"]: j for j in json.loads((run_dir / "jobs.json").read_text())}
    parts = []
    for r in localscreen.read_records(run_dir / "series" / localscreen.SERIES / "scores.jsonl"):
        if "refused" in r or "per_frame" not in r or r.get("id") not in jobs:
            continue
        job, pf = jobs[r["id"]], r["per_frame"]
        n = len(pf["psnr_y"])
        fb = (r.get("frame_bytes", []) + [0] * n)[:n]
        parts.append(pd.DataFrame({"variant": job["family"].split("~")[1], "clip": job["input"],
                                   "rung": job["rung"], "class": job.get("class", ""),
                                   "frame": range(n), "bytes": fb,
                                   **{k: pf[k] for k in ("psnr_y", "psnr_u", "psnr_v",
                                                         "vmaf_v1", "ms_ssim")}}))
    return pd.concat(parts, ignore_index=True)


def switch_labels(d, f_arm):
    """Per twin pair, the g of L-forced against F-forced summed over ranges (module doc)."""
    import numpy as np
    import pandas as pd
    import layer_fit
    d = layer_fit.frame_metrics(d)
    sl = layer_fit.slopes(layer_fit.frame_metrics(f_arm))
    tot = f_arm.groupby(["clip", "rung"]).bytes.sum().rename("tot_b").reset_index()
    rows = []
    for t in SWITCH_FRAMES:
        for n in SPANS:
            x = d[d.variant == f"t{t}n{n}L"]
            y = d[d.variant == f"t{t}n{n}F"]
            m = x.merge(y, on=["clip", "rung", "frame"], suffixes=("_x", "_f"))
            m = m.merge(sl, on=["clip", "rung"]).merge(tot, on=["clip", "rung"])
            q = sum((m[f"{k}_x"] - m[f"{k}_f"]) / (FRAMES * m[f"s_{k}"])
                    for k in layer_fit.METRICS) / len(layer_fit.METRICS)
            m["g"] = 100 * (q - (m.bytes_x - m.bytes_f) / m.tot_b)
            m["rel"] = m.frame - t
            pre = m[m.rel < 0].g.abs().groupby([m["clip"], m.rung]).max()
            for (clip, rung), c in m.groupby(["clip", "rung"]):
                row = {"clip": clip, "rung": rung, "t": t, "n": n, "class": c.class_x.iloc[0],
                       "pre_max": float(pre.get((clip, rung), 0.0)),
                       "span": float(c[(c.rel >= 0) & (c.rel < WINDOW * n)].g.sum()),
                       "end": float(c[c.rel >= 0].g.sum())}
                for extra in (2, 4, 8):
                    row[f"plus{extra}"] = float(c[(c.rel >= 0) &
                                                  (c.rel < WINDOW * (n + extra))].g.sum())
                rows.append(row)
    return pd.DataFrame(rows).replace([np.inf, -np.inf], np.nan)


def analyse(a) -> None:
    import numpy as np
    import pandas as pd
    run_dir = pool_ab.ROOT / a.name
    d = frames_table(run_dir)
    f_arm = pd.read_parquet(a.dataset / "frames-F.parquet")
    clips = set(d["clip"])
    f_arm = f_arm[f_arm["clip"].isin(clips)]
    s = switch_labels(d, f_arm)
    w = pd.read_parquet(a.dataset / "labels-L-vs-F.parquet")
    w = w[w["clip"].isin(clips)]
    s["cheap"] = [w[(w["clip"] == r.clip) & (w.rung == r.rung) & (w.window >= r.t // WINDOW) &
                    (w.window < r.t // WINDOW + r.n)].g.sum() for r in s.itertuples()]
    # rate-control state carried out of the span: the cheap label of the rest of the clip
    s["cheap_end"] = [w[(w["clip"] == r.clip) & (w.rung == r.rung) &
                        (w.window >= r.t // WINDOW)].g.sum() for r in s.itertuples()]
    s.to_csv(run_dir / "switch-labels.csv", index=False)
    print(f"{len(s)} twin pairs over {s["clip"].nunique()} clips; frames before the switch "
          f"identical in {np.mean(s.pre_max < 1e-9):.3f} of pairs")
    for n in SPANS:
        e = s[s.n == n]
        print(f"\nspan {n} mini-GOP(s): {len(e)} pairs")
        for col in ("span", "plus2", "plus4", "plus8", "end"):
            ok = e[["cheap", col]].dropna()
            r = np.corrcoef(ok.cheap, ok[col])[0, 1]
            slope = np.polyfit(ok.cheap, ok[col], 1)[0]
            sign = np.mean(np.sign(ok.cheap) == np.sign(ok[col]))
            print(f"  cheap vs switch[{col:5}]: pearson {r:+.3f}, slope {slope:+.3f}, sign "
                  f"agreement {sign:.3f}; means {ok.cheap.mean():+.3f} / {ok[col].mean():+.3f}")
        per_clip = e.groupby("clip")[["cheap", "end"]].mean()
        print(f"  per clip (mean over rungs and switch points): pearson "
              f"{np.corrcoef(per_clip.cheap, per_clip.end)[0, 1]:+.3f}")
        by = e.groupby("class")[["cheap", "span", "end"]].mean()
        print(by.to_string(float_format=lambda v: f"{v:+.3f}"))


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    pl = sub.add_parser("plan")
    pl.add_argument("--name", required=True)
    pl.add_argument("--binary", type=Path, default=pool_ab.GATE_BUILD)
    r = sub.add_parser("run")
    r.add_argument("--name", required=True)
    r.add_argument("--expect-minutes", type=int, default=6)
    an = sub.add_parser("analyse")
    an.add_argument("--name", required=True)
    an.add_argument("--dataset", type=Path, required=True)
    a = p.parse_args()
    {"plan": plan, "run": run, "analyse": analyse}[a.command](a)


if __name__ == "__main__":
    main()
