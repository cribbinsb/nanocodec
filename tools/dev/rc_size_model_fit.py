#!/usr/bin/env python3
"""Offline refit of the plugged rate controllers' picture-size model from captured statistics
(owner rule, 2026-12-03): capture per-picture data on dev clips, then compare model forms by
held-out forecast error. Re-run after encoder changes that move picture sizes.

  rc_size_model_fit.py gen --binary BIN [--controllers 0] [--out DIR]   # capture: ~280 encodes per controller
  rc_size_model_fit.py fit [--out DIR]                # compare forms: a table, ~10 s

gen: the checker's full-tier dev clips plus 8 more from its dev sets (never rated or sealed
clips), H.264 / AV1 / VP9 medium, flat and L1T3, two rungs, each plugged `rate.controller` of --controllers
(default 0, the default controller, the only one built in since 2026-12-11), 150 frames, the benchmark's CBR conditions. Each run keeps its `--rate-log`
(runs/<name>.rate.csv: the plugged controllers' trace, whose last columns are each picture's
cadence place, repeat flag, reference step, complexity means and every attempt's bits, step and
effective step; `rate_control/traced.rs` CSV_HEADER) and runs/<name>.meta (width height).
A capture is published (its .meta and a .key binding it to the binary's content and the
arguments) only once its log holds every frame; gen resumes from published captures, lists this
run's complete captures in generation.json and exits nonzero if any is missing. fit reads only
the captures generation.json lists, so another build's or controller's leftovers in the same
directory never enter.

fit: split by clip (half fit, half scored); every form is updated online and causally as a
controller would (per stream and slot: the first observation sets the log coefficient, later
ones move it by an EWMA whose weight is chosen on the fitting half; a slot not yet seen starts
from the fitting clips' median for its codec). Scored on the first coding of every inter picture
that is not a repeat: median |log2(actual / forecast)| and the shares off by more than 2x and
4x; the oracle column fits each stream's constant coefficients on the stream itself (the floor
of that form). The 2026-12-06 table chose RoleAllocator's model (work/rc-roles, `rate_control/role_rc.rs`).
"""
import argparse
import collections
import concurrent.futures as cf
import csv
import hashlib
import json
import math
import os
import statistics
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "dev"))
import rc_stability as t  # noqa: E402

FRAMES = 150
DEFAULT_OUT = Path.home() / "nanocodec-data" / "scratch" / "rc-size-model"
#: The file listing the last gen's complete captures and their keys; fit reads only these.
GENERATION = "generation.json"


def binary_digest(binary: Path) -> str:
    """What a capture is bound to besides its arguments: the encoder binary's content."""
    return hashlib.sha256(binary.read_bytes()).hexdigest()


def rows_in(log: Path) -> int:
    try:
        with open(log) as f:
            return sum(1 for _ in csv.DictReader(f))
    except OSError:
        return -1


def captured(stem: Path, key: str, frames: int) -> bool:
    """Whether `stem` holds a complete capture made with `key` (binary and arguments)."""
    try:
        if Path(f"{stem}.key").read_text() != key or not Path(f"{stem}.meta").exists():
            return False
    except OSError:
        return False
    return rows_in(Path(f"{stem}.rate.csv")) == frames


def capture(binary: Path, digest: str, stem: Path, argv: list[str], clip: dict,
            frames: int) -> str | None:
    """Run one encode keeping its rate log; its key when the log holds `frames` rows, else None.
    A failed or short capture leaves no log, key or meta file, so it is redone next time and
    never read."""
    key = hashlib.sha256(json.dumps([digest, argv]).encode()).hexdigest()
    if captured(stem, key, frames):
        return key
    for suffix in (".key", ".meta"):
        Path(f"{stem}{suffix}").unlink(missing_ok=True)
    done = subprocess.run([str(binary), *argv], capture_output=True, text=True)
    log = Path(f"{stem}.rate.csv")
    if done.returncode != 0 or rows_in(log) != frames:
        log.unlink(missing_ok=True)
        return None
    # Published only once the capture is known complete.
    Path(f"{stem}.meta").write_text(f"{clip['width']} {clip['height']}\n")
    Path(f"{stem}.key").write_text(key)
    return key


def gen(binary, out, controllers):
    """Capture every clip x codec x structure x rung x controller; resumes per successful
    capture (bound to the binary's content and the arguments) and exits nonzero when any
    capture is missing."""
    runs = out / "runs"; runs.mkdir(parents=True, exist_ok=True)
    digest = binary_digest(binary)
    m = t.manifest()
    clips = list(m.values()) if isinstance(m, dict) else list(m)
    names = [next((c["name"] for c in clips if c["name"].startswith(n)), None) for n in t.FULL_CLIPS]
    names = [n for n in names if n]
    extra = sorted(c["name"] for c in clips if c["name"] not in names)
    names += extra[:: max(1, len(extra) // 8)][: 24 - len(names)]
    missing, generation = [], {}
    for name in names:
        clip = next(c for c in clips if c["name"] == name)
        frames = min(FRAMES, clip["frames"]); yuv = out / "source.yuv"
        num, den = t.fps_of(clip)
        jobs = []
        for codec in ("h264", "av1", "vp9"):
            for st in ("flat", "l1t3"):
                for kbps in sorted({t.kbps_for(clip, r) for r in (300, 800)} - {None}):
                    for ctl in controllers:
                        stem = runs / f"{name[:40]}__{codec}-{st}-{kbps}-c{ctl}"
                        argv = ["encode", "--rate-log", f"{stem}.rate.csv", "--codec", codec,
                                "--input", str(yuv), "--width", str(clip["width"]),
                                "--height", str(clip["height"]), "--fps", f"{num}/{den}",
                                "--frames", str(frames), "--intra-period", str(t.KEY_INTERVAL),
                                "--output", os.devnull,
                                *t.fairness.own_mode(kbps, None, t.fairness.conditions()),
                                *t.STRUCTURES[st], "--param", f"rate.controller={ctl}"]
                        jobs.append((stem, argv))
        if not jobs:
            continue
        with open(yuv, "wb") as f:
            subprocess.run(t.decode_command(clip, frames), stdout=f, check=True)
        with cf.ThreadPoolExecutor(int(os.environ.get("W", "12"))) as pool:
            ok = list(pool.map(lambda job: capture(binary, digest, job[0], job[1], clip, frames), jobs))
        yuv.unlink()
        missing += [stem.name for (stem, _), key in zip(jobs, ok) if key is None]
        generation.update({stem.name: dict(key=key, frames=frames)
                           for (stem, _), key in zip(jobs, ok) if key is not None})
        print(name, len(jobs), "captures, missing:", ok.count(None), flush=True)
    # The generation fit reads: this run's complete captures only, never a leftover of another
    # build or controller in the same directory.
    (out / GENERATION).write_text(json.dumps(generation, indent=1))
    if missing:
        raise SystemExit(f"{len(missing)} captures missing (failed or short), e.g. {missing[:3]}")


def load(out):
    """The streams of the last generation's complete captures (GENERATION)."""
    runs = out / "runs"
    try:
        generation = json.loads((out / GENERATION).read_text())
    except OSError:
        raise SystemExit(f"{out / GENERATION} missing: run gen first") from None
    streams = []
    for stem in sorted(generation):
        if not captured(runs / stem, generation[stem]["key"], generation[stem]["frames"]):
            raise SystemExit(f"{stem}: capture changed since its generation; run gen again")
        f = runs / f"{stem}.rate.csv"
        w, h = map(int, Path(str(f)[: -len(".rate.csv")] + ".meta").read_text().split())
        clip, rest = f.name[: -len(".rate.csv")].split("__", 1)
        codec, structure, kbps, ctl = rest.lstrip("_").split("-")
        pics = []
        for row in csv.DictReader(open(f)):
            if row["type"] not in ("Key", "Inter") or not row["attempts"]:
                continue
            cadence = row["cadence"]
            crole, cpos, clen = -1, -1, -1
            if cadence:
                crole = int(cadence[0] == "b")
                cpos, clen = map(int, cadence[1:].split("/"))
            num = lambda v: float(v) if v else -1.
            steps = [float(e) for e in row["attempt_effective_steps"].split(";")]
            att = [(int(a.split("@")[0]), float(a.split("@")[1]), e)
                   for a, e in zip(row["attempts"].split(";"), steps)]
            pics.append(dict(key=row["type"] == "Key", t=int(row["temporal_layer"]), crole=crole,
                             cpos=cpos, clen=clen, repeat=row["repeat"] == "1",
                             ref=num(row["reference_step"]), var=num(row["intra_variance"]),
                             zms=num(row["zero_motion_sad"]), mcs=num(row["mc_sad"]),
                             scs=num(row["source_change_sad"]), lms=num(row["low_motion_share"]), att=att))
        streams.append(dict(clip=clip, codec=codec, structure=structure, px=w * h, pics=pics))
    return streams


def layer_role(p):
    if p["crole"] == 1: return 0
    if p["clen"] > 0 and p["t"] == 0: return 1 + (p["cpos"] % 2 == 1)  # flat ordinary: even/odd
    return 0 if p["t"] == 0 else (2 if p["t"] == 2 else 1)


# A form: (slot(p), x(p, px) -> content multiplier, exponent e(codec)) ; bits = m[slot] * x / step^e.
def form_a(cfield, e=1.1, beta=0.0):
    def x(p, px, step):
        c = p[cfield] if p[cfield] >= 0 else p["zms"]
        v = max(c, 0.05) * px
        if beta and p["ref"] > 0: v *= (p["ref"] / step) ** beta
        return v
    return lambda p: layer_role(p), x, (lambda codec: e)


def form_svt(cfield="mcs"):
    def x(p, px, step):
        c = p[cfield] if p[cfield] >= 0 else p["zms"]
        ref = p["ref"] if p["ref"] > 0 else step
        return max(c, 0.25) * math.sqrt(ref) * px
    return lambda p: (p["cpos"], p["clen"], p["t"]), x, (lambda codec: 2.0)


def form_svt_role(cfield="mcs", e=2.0, half=0.5):
    def x(p, px, step):
        c = p[cfield] if p[cfield] >= 0 else p["zms"]
        ref = p["ref"] if p["ref"] > 0 else step
        return max(c, 0.25) * ref ** half * px
    return lambda p: layer_role(p), x, (lambda codec: e)


def form_vpx():
    return lambda p: p["t"] if p["clen"] <= 0 or p["t"] > 0 else (0 if p["crole"] == 1 else 1), \
        (lambda p, px, step: px), (lambda codec: 1.0)


def observe(p):
    bits, step, eff = p["att"][0]
    return bits, eff


def coefficient(form, p, px, bits, step, codec):
    slot, x, e = form
    return math.log(max(bits, 1) * step ** e(codec) / x(p, px, step))


def priors(form, streams):
    vals = collections.defaultdict(list)
    for s in streams:
        for p in s["pics"]:
            if p["key"] or p["repeat"]: continue
            bits, step = observe(p)
            vals[(s["codec"], form[0](p))].append(coefficient(form, p, s["px"], bits, step, s["codec"]))
            vals[(s["codec"], None)].append(vals[(s["codec"], form[0](p))][-1])
    return {k: statistics.median(v) for k, v in vals.items()}


def score(form, streams, prior, weight, oracle=False):
    errs = []
    slot, x, e = form
    for s in streams:
        m = {}
        if oracle:  # per-stream, per-slot median coefficient: the floor of a constant-coefficient model
            vals = collections.defaultdict(list)
            for p in s["pics"]:
                if p["key"] or p["repeat"]: continue
                bits, step = observe(p)
                vals[slot(p)].append(coefficient(form, p, s["px"], bits, step, s["codec"]))
            m = {k: statistics.median(v) for k, v in vals.items()}
        for p in s["pics"]:
            if p["key"] or p["repeat"]: continue
            bits, step = observe(p)
            k = slot(p)
            lm = m.get(k, prior.get((s["codec"], k), prior.get((s["codec"], None), 0.)))
            forecast = math.exp(lm) * x(p, s["px"], step) / step ** e(s["codec"])
            errs.append(abs(math.log2(max(bits, 1) / max(forecast, 1e-9))))
            if not oracle:
                obs = coefficient(form, p, s["px"], bits, step, s["codec"])
                m[k] = obs if k not in m else m[k] + weight * (obs - m[k])
    errs.sort()
    n = len(errs)
    return statistics.median(errs), sum(v > 1 for v in errs) / n, sum(v > 2 for v in errs) / n, n


def fit(out):
    streams = load(out)
    clips = sorted({s["clip"] for s in streams})
    train_clips, test_clips = set(clips[0::2]), set(clips[1::2])
    train = [s for s in streams if s["clip"] in train_clips]
    test = [s for s in streams if s["clip"] in test_clips]
    print(f"{len(streams)} streams, {len(clips)} clips (train {len(train_clips)}, test {len(test_clips)}), "
          f"{sum(len(s['pics']) for s in test)} test pictures")
    forms = {
        "a  m[role]*mc_sad*px/step^1.1": form_a("mcs"),
        "a' m[role]*zms*px/step^1.1": form_a("zms"),
        "b  SVT rcf[pos]*max(mc,.25)*sqrt(ref)/step^2": form_svt("mcs"),
        "b' SVT with zms": form_svt("zms"),
        "c  libvpx rcf[layer]/step": form_vpx(),
        "b2 SVT form, slots = role": form_svt_role(),
        "b3 SVT form, role, ref^0.25/step^1.75": form_svt_role(e=1.75, half=0.25),
        "b4 SVT form, role, ref^0.75/step^2.25": form_svt_role(e=2.25, half=0.75),
        "b5 SVT form, role, ref^0.5/step^1.75": form_svt_role(e=1.75, half=0.5),
    }
    for beta in (0.25, 0.5, 1.0):
        forms[f"d  a + (ref/step)^{beta}"] = form_a("mcs", beta=beta)
        forms[f"d' a' + (ref/step)^{beta}"] = form_a("zms", beta=beta)
    # (e) exponent fitted per codec on the training clips, for form a and a'
    for sad in ("mcs", "zms"):
        best = {}
        for codec in ("h264", "av1", "vp9"):
            tr = [s for s in train if s["codec"] == codec]
            res = []
            for e in (0.8, 1.0, 1.2, 1.4, 1.7, 2.0, 2.4):
                f = form_a(sad, e=e)
                res.append((score(f, tr, priors(f, tr), 0.3)[0], e))
            best[codec] = min(res)[1]
        f = (lambda p: layer_role(p), form_a(sad)[1], (lambda codec, b=best: b[codec]))
        forms[f"e  {'a' if sad == 'mcs' else 'a`'} exponent per codec {best}"] = f
        for beta in (0.5, 1.0):
            g = form_a(sad, beta=beta)
            forms[f"e+d {'a' if sad == 'mcs' else 'a`'} exp/codec + (ref/step)^{beta}"] = (g[0], g[1], (lambda codec, b=best: b[codec]))
    print(f"{'form':58} {'w':>4} {'med|log2|':>9} {'>2x':>6} {'>4x':>6}   oracle: med >2x >4x")
    for name, f in forms.items():
        pr = priors(f, train)
        # The update weight is chosen on the training clips, then scored on the test clips.
        w = min((score(f, train, pr, w)[0], w) for w in (0.15, 0.3, 0.5, 0.8))[1]
        med, s2, s4, n = score(f, test, pr, w)
        om, o2, o4, _ = score(f, test, pr, 0, oracle=True)
        print(f"{name:58} {w:4.2f} {med:9.3f} {s2:6.1%} {s4:6.1%}   {om:.3f} {o2:6.1%} {o4:6.1%}")


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("gen"); g.add_argument("--binary", type=Path, required=True)
    g.add_argument("--out", type=Path, default=DEFAULT_OUT)
    g.add_argument("--controllers", default="0",
                   help="comma-separated rate.controller values")
    f = sub.add_parser("fit"); f.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = ap.parse_args()
    if args.cmd == "gen":
        gen(args.binary.resolve(), args.out, [int(c) for c in args.controllers.split(",")])
    else:
        fit(args.out)


if __name__ == "__main__":
    main()
