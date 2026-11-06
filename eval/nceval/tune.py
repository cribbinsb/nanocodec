"""Multi-objective tuning of the encoder's heuristic parameters.

The thresholds and multipliers in the encoder interact (tuning one at a time
misses the joint optimum), and different speed/quality trade-offs want
different value sets. This module searches a chosen subset of the
registered parameters (`nanocodec params`) with Optuna's multi-objective
TPE sampler and reports the Pareto front of

  1. BD-rate (PSNR-YUV, our own reconstruction) against the encoder's
     *default* parameters — negative is better compression;
  2. CPU time against the default parameters — below 1 is faster. Every
     tenth trial re-runs the defaults, and cost is normalised by their
     median, so concurrent load affects both sides alike. CPU time stays an
     estimate: chosen presets are re-timed sequentially in `validate`.

Held-out discipline (Mark, 2026-11-06), strictly:

  - The search objective uses TRAIN clips of `clips/main.json` only: a
    class-balanced proxy subset, a short prefix of each clip, 4 quantisers.
  - Presets are chosen from the Pareto front, then their BD-rate is measured
    on the VAL clips at full length (`validate`); that is the honest number,
    reported beside the train (proxy) number so overfitting shows.
  - The TEST split is sealed: never used in tuning or selection (it is run by
    the coordinator at milestones only).
  - VAL is slightly contaminated: the daily quick suite contains
    `bodycam_airport` (a VAL clip) and hand-tuning has looked at it. Treat
    VAL as an optimistic estimate; TEST stays pristine for that reason.

Cost and safety:

  - Each trial encodes the proxy set sequentially, pinned with `taskset` to a
    core of its own, so CPU times of concurrent trials do not mix; at most
    `--workers` trials run at once (≤8 by project rule).
  - Reconstructions are deleted as soon as PSNR is computed; the trimmed
    proxy references are cached once under the tuning directory.
  - Trials are stored in an Optuna SQLite study, so a search resumes where it
    stopped and every trial is kept.
  - Proxy trials skip the conformance gate (the default parameters are gated
    by the main harness); `validate` gates one stream per preset with the two
    standard decoders before any number is reported.

Usage (from eval/):

    python3 -m nceval.tune search --codec hevc --binary BIN \\
        --params planner.lambda_scale,planner.split_rate_factor --trials 100
    python3 -m nceval.tune front --codec hevc --study NAME
    python3 -m nceval.tune write-presets --codec hevc --study NAME --trials 12,37
    python3 -m nceval.tune validate --codec hevc --binary BIN \\
        --preset-files presets/hevc-fast.toml,presets/hevc-better.toml
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import queue
import resource
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path

import optuna

from .bdrate import bd_rate
from .codecs import Codec
from .config import load_paths
from .conformance import check_stream
from .metrics import psnr
from .yuv import YuvFormat

REPO_ROOT = Path(__file__).resolve().parents[2]
TUNING_DIR = load_paths().data_root / "tuning"

# Class-balanced proxy subset of the TRAIN split (one clip per class; widths
# that every codec accepts without padding quirks).
PROXY_CLIPS = ("static_meva_hospital", "crowd_pp22_027", "pan_jaad_0223",
               "bodycam_bc1", "lowlight_city_night")
PROXY_FRAMES = 60
# Native quantisers spanning roughly 150-800 kbps at 720p30.
QUANTIZERS = {Codec.H264: (24, 28, 32, 36), Codec.HEVC: (26, 31, 36, 41),
              Codec.AV1: (100, 140, 180, 220)}
VALIDATE_QUANTIZERS = {Codec.H264: (22, 26, 30, 34, 38, 42), Codec.HEVC: (24, 28, 32, 36, 40, 44),
                       Codec.AV1: (80, 110, 140, 170, 200, 230)}
SUFFIX = {Codec.H264: ".264", Codec.HEVC: ".hevc", Codec.AV1: ".ivf"}
# Trials run on distinct physical cores (on this 16-core/32-thread machine
# CPUs n and n+16 are SMT siblings), the upper half, clear of interactive use.
USABLE_CORES = [c for c in sorted(os.sched_getaffinity(0)) if 8 <= c < 16]
# Every this-many trials is a default-parameter trial: CPU time is noisy under
# concurrent load, so cost is reported relative to defaults measured in the
# same conditions during the search.
DEFAULT_EVERY = 10
INTRA_PERIOD_SECONDS = 10


@dataclass(frozen=True)
class ClipRef:
    name: str
    yuv: Path
    width: int
    height: int
    fps: float
    frames: int
    content_class: str
    split: str

    @property
    def fmt(self) -> YuvFormat:
        return YuvFormat(self.width, self.height)


def load_clips(split: str) -> list[ClipRef]:
    """Clips of one split of main.json. Refuses the sealed TEST split."""
    if split == "test":
        raise SystemExit("the TEST split is sealed: never tune or select on it")
    data_root = load_paths().data_root
    raw = json.loads((data_root / "clips" / "main.json").read_text())
    return [ClipRef(c["name"], data_root / c["yuv"], c["width"], c["height"], float(c["fps"]),
                    c["frames"], c["content_class"], c["split"])
            for c in raw["clips"] if c["split"] == split]


def proxy_clips() -> list[ClipRef]:
    by_name = {c.name: c for c in load_clips("train")}
    return [by_name[n] for n in PROXY_CLIPS]


# ----------------------------------------------------------------- encoding


def parse_fps_arg(fps: float) -> str:
    return f"{fps:g}"


def encode(binary: Path, codec: Codec, clip: ClipRef, quantizer: int, frames: int,
           overrides: dict[str, float], extra_args: list[str], core: int,
           out_dir: Path) -> tuple[int, float, Path]:
    """Encode one point pinned to `core`; return (bytes, CPU seconds, recon path)."""
    stream = out_dir / f"{clip.name}_q{quantizer}{SUFFIX[codec]}"
    recon = out_dir / f"{clip.name}_q{quantizer}.yuv"
    cmd = ["taskset", "-c", str(core), str(binary), "encode", "--codec", codec.value,
           "--input", str(clip.yuv), "--width", str(clip.width), "--height", str(clip.height),
           "--fps", parse_fps_arg(clip.fps), "--qp", str(quantizer), "--frames", str(frames),
           "--intra-period", str(round(clip.fps * INTRA_PERIOD_SECONDS)),
           "--output", str(stream), "--recon", str(recon), *extra_args]
    for name, value in sorted(overrides.items()):
        cmd += ["--param", f"{name}={value!r}"]
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    if proc.returncode:
        raise RuntimeError(f"encode failed: {' '.join(cmd)}\n{proc.stderr.strip()}")
    cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    size = stream.stat().st_size
    return size, cpu, recon


def trimmed_reference(clip: ClipRef, frames: int) -> Path:
    """First `frames` frames of a clip, cached under the tuning directory."""
    path = TUNING_DIR / "refs" / f"{clip.name}_{frames}f.yuv"
    if not path.is_file():
        path.parent.mkdir(parents=True, exist_ok=True)
        with clip.yuv.open("rb") as src, path.open("wb") as dst:
            dst.write(src.read(frames * clip.fmt.frame_size))
    return path


@dataclass
class Curve:
    kbps: list[float]
    psnr: list[float]
    cpu: float


def measure_curve(binary: Path, codec: Codec, clip: ClipRef, frames: int,
                  quantizers: tuple[int, ...], overrides: dict[str, float],
                  extra_args: list[str], core: int, work: Path) -> Curve:
    """Encode `clip` at every quantiser; PSNR-YUV from our reconstruction."""
    reference = clip.yuv if frames == clip.frames else trimmed_reference(clip, frames)
    curve = Curve([], [], 0.0)
    for q in quantizers:
        size, cpu, recon = encode(binary, codec, clip, q, frames, overrides, extra_args, core,
                                  work)
        try:
            quality = psnr(reference, recon, clip.fmt).summary["psnr_yuv"]
        finally:
            recon.unlink(missing_ok=True)
        curve.kbps.append(size * 8 / 1000 / (frames / clip.fps))
        curve.psnr.append(quality)
        curve.cpu += cpu
    return curve


def mean_bd(test: dict[str, Curve], anchor: dict[str, Curve]) -> tuple[float, dict[str, float]]:
    """Mean BD-rate (%) over clips; clips with unreliable overlap count as-is
    but are reported."""
    per_clip = {}
    for name, a in anchor.items():
        t = test[name]
        r = bd_rate(a.kbps, a.psnr, t.kbps, t.psnr)
        per_clip[name] = r.bd_rate_percent if r.bd_rate_percent is not None else float("nan")
    values = [v for v in per_clip.values() if v == v]
    return (sum(values) / len(values) if values else float("nan")), per_clip


# ------------------------------------------------------------------ search


class CorePool:
    """Hands each concurrent trial a core of its own (thread-safe)."""

    def __init__(self, workers: int):
        self._q: queue.Queue[int] = queue.Queue()
        for c in USABLE_CORES[-workers:]:
            self._q.put(c)

    @contextlib.contextmanager
    def core(self):
        core = self._q.get()
        try:
            yield core
        finally:
            self._q.put(core)


def run_proxy(binary: Path, codec: Codec, overrides: dict[str, float], extra_args: list[str],
              core: int) -> dict[str, Curve]:
    work = TUNING_DIR / "work" / f"core{core}"
    work.mkdir(parents=True, exist_ok=True)
    try:
        return {c.name: measure_curve(binary, codec, c, PROXY_FRAMES, QUANTIZERS[codec],
                                      overrides, extra_args, core, work)
                for c in proxy_clips()}
    finally:
        for f in work.iterdir():
            f.unlink(missing_ok=True)


def specs_of(binary: Path) -> dict[str, tuple[float, float, float]]:
    """name -> (default, min, max), from `nanocodec params`."""
    out = subprocess.run([str(binary), "params"], capture_output=True, text=True, check=True)
    specs = {}
    for line in out.stdout.splitlines():
        if line.startswith("#") or not line.strip():
            continue
        name, default, rng = line.split("  ")[:3]
        lo, hi = rng.strip("[]").split(", ")
        specs[name] = (float(default), float(lo), float(hi))
    return specs


def anchor_path(study: str) -> Path:
    return TUNING_DIR / f"{study}.anchor.json"


def search(args: argparse.Namespace) -> None:
    codec = Codec(args.codec)
    binary = Path(args.binary).resolve()
    specs = specs_of(binary)
    names = args.params.split(",")
    for n in names:
        if n not in specs:
            raise SystemExit(f"unknown parameter {n}")
    TUNING_DIR.mkdir(parents=True, exist_ok=True)
    study_name = args.study or f"{codec.value}-{int(time.time())}"
    extra = args.extra_args.split() if args.extra_args else []

    # The anchor: default parameters, measured twice to see the CPU noise.
    anchor_file = anchor_path(study_name)
    if anchor_file.is_file():
        anchor_data = json.loads(anchor_file.read_text())
    else:
        runs = [run_proxy(binary, codec, {}, extra, USABLE_CORES[-1]) for _ in range(2)]
        anchor_data = {"curves": {k: v.__dict__ for k, v in runs[0].items()},
                       "cpu": [sum(c.cpu for c in r.values()) for r in runs],
                       "binary": str(binary), "params": names, "extra_args": extra}
        anchor_file.write_text(json.dumps(anchor_data, indent=1))
    anchor = {k: Curve(**v) for k, v in anchor_data["curves"].items()}
    print(f"anchor (defaults, alone) CPU {anchor_data['cpu']} s", flush=True)

    storage = f"sqlite:///{TUNING_DIR / (study_name + '.sqlite')}"
    study = optuna.create_study(
        study_name=study_name, storage=storage, load_if_exists=True,
        directions=["minimize", "minimize"],
        sampler=optuna.samplers.TPESampler(multivariate=True, seed=args.seed))
    defaults = {n: specs[n][0] for n in names}
    if len(study.trials) == 0:
        for _ in range(max(1, args.trials // DEFAULT_EVERY)):
            study.enqueue_trial(defaults, user_attrs={"default": True})
    pool = CorePool(args.workers)

    def objective(trial: optuna.Trial) -> tuple[float, float]:
        overrides = {n: trial.suggest_float(n, specs[n][1], specs[n][2]) for n in names}
        with pool.core() as core:
            curves = run_proxy(binary, codec, overrides, extra, core)
        bd, per_clip = mean_bd(curves, anchor)
        trial.set_user_attr("per_clip_bd", per_clip)
        return bd, sum(c.cpu for c in curves.values())

    optuna.logging.set_verbosity(optuna.logging.WARNING)
    completed = sum(t.state == optuna.trial.TrialState.COMPLETE for t in study.trials)
    remaining = max(0, args.trials - completed)
    # A failing trial (e.g. an encoder crash at an extreme setting) is
    # recorded as failed; the search carries on.
    study.optimize(objective, n_trials=remaining, n_jobs=args.workers,
                   catch=(RuntimeError, ValueError))
    print_front(study)


def default_cpu(study: optuna.Study) -> float:
    """Median CPU seconds of the default-parameter trials."""
    cpus = sorted(t.values[1] for t in study.trials
                  if t.user_attrs.get("default") and t.values is not None)
    return cpus[len(cpus) // 2]


def print_front(study: optuna.Study) -> None:
    base = default_cpu(study)
    done = [t for t in study.trials if t.values is not None]
    spread = [t.values[1] / base for t in done if t.user_attrs.get("default")]
    print(f"study {study.study_name}: {len(done)} trials; default-trial CPU spread "
          f"x{min(spread):.3f}..x{max(spread):.3f}; Pareto front (train proxy, vs default):")
    for t in sorted(study.best_trials, key=lambda t: t.values[1]):
        params = ", ".join(f"{k}={v:.4g}" for k, v in sorted(t.params.items()))
        print(f"  #{t.number:3d}  BD {t.values[0]:+6.2f}%  CPU x{t.values[1] / base:.3f}  "
              f"{params}")


def front(args: argparse.Namespace) -> None:
    storage = f"sqlite:///{TUNING_DIR / (args.study + '.sqlite')}"
    print_front(optuna.load_study(study_name=args.study, storage=storage))


def write_presets(args: argparse.Namespace) -> None:
    storage = f"sqlite:///{TUNING_DIR / (args.study + '.sqlite')}"
    study = optuna.load_study(study_name=args.study, storage=storage)
    for spec in args.trials.split(","):
        number, _, name = spec.partition(":")
        trial = study.trials[int(number)]
        path = REPO_ROOT / "presets" / f"{args.codec}-{name or 'trial' + number}.toml"
        lines = [f"# {args.codec} preset from tuning study {args.study}, trial {number}.",
                 f"# Train proxy vs default parameters: BD {trial.values[0]:+.2f}%, "
                 f"CPU x{trial.values[1] / default_cpu(study):.3f}. "
                 f"Validate on VAL before use (nceval.tune validate)."]
        lines += [f"{k} = {v:.6g}" for k, v in sorted(trial.params.items())]
        path.write_text("\n".join(lines) + "\n")
        print(f"wrote {path}")


# ---------------------------------------------------------------- validate


def read_preset(path: Path) -> dict[str, float]:
    overrides = {}
    for line in path.read_text().splitlines():
        line = line.split("#")[0].strip()
        if line:
            k, v = line.split("=")
            overrides[k.strip()] = float(v)
    return overrides


def validate(args: argparse.Namespace) -> None:
    """Full-length VAL clips: BD-rate and CPU of each preset vs the defaults,
    with one conformance-gated stream per preset."""
    codec = Codec(args.codec)
    binary = Path(args.binary).resolve()
    extra = args.extra_args.split() if args.extra_args else []
    clips = [c for c in load_clips("val") if c.content_class != "synthetic_noise"
             and c.width % 8 == 0 and c.height % 8 == 0]
    presets = {"default": {}} | {Path(p).stem: read_preset(Path(p))
                                 for p in args.preset_files.split(",") if p}
    work = TUNING_DIR / "work" / "validate"
    work.mkdir(parents=True, exist_ok=True)
    results: dict[str, dict[str, Curve]] = {}
    for name, overrides in presets.items():
        results[name] = {}
        for clip in clips:
            results[name][clip.name] = measure_curve(
                binary, codec, clip, clip.frames, VALIDATE_QUANTIZERS[codec], overrides, extra,
                USABLE_CORES[-1], work)
        gate_clip = clips[0]
        q = VALIDATE_QUANTIZERS[codec][2]
        _, _, recon = encode(binary, codec, gate_clip, q, gate_clip.frames, overrides, extra,
                             USABLE_CORES[-1], work)
        stream = work / f"{gate_clip.name}_q{q}{SUFFIX[codec]}"
        gate = check_stream(stream, codec, gate_clip.fmt, gate_clip.frames, work / "decoded",
                            load_paths(), recon_yuv=recon)
        for f in work.rglob("*.yuv"):
            f.unlink()
        print(f"{name}: conformance {'pass' if gate.passed else 'FAIL ' + gate.reason}",
              flush=True)
    base = results["default"]
    base_cpu = sum(c.cpu for c in base.values())
    print(f"VAL ({len(clips)} clips, full length, {len(VALIDATE_QUANTIZERS[codec])} QPs), "
          f"vs default parameters:")
    for name, curves in results.items():
        if name == "default":
            continue
        bd, per_clip = mean_bd(curves, base)
        cpu = sum(c.cpu for c in curves.values()) / base_cpu
        detail = ", ".join(f"{k}:{v:+.1f}" for k, v in per_clip.items())
        print(f"  {name}: BD {bd:+.2f}%  CPU x{cpu:.3f}   [{detail}]")
    for f in work.iterdir():
        if f.is_file():
            f.unlink()


def main() -> None:
    parser = argparse.ArgumentParser(prog="nceval.tune", description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    s = sub.add_parser("search")
    s.add_argument("--codec", required=True, choices=[c.value for c in Codec])
    s.add_argument("--binary", required=True)
    s.add_argument("--params", required=True, help="comma-separated parameter names")
    s.add_argument("--trials", type=int, default=100)
    s.add_argument("--workers", type=int, default=8)
    s.add_argument("--study")
    s.add_argument("--seed", type=int, default=1)
    s.add_argument("--extra-args", default="", help="extra encoder flags, e.g. --block 64")
    s.set_defaults(func=search)
    f = sub.add_parser("front")
    f.add_argument("--study", required=True)
    f.set_defaults(func=front)
    w = sub.add_parser("write-presets")
    w.add_argument("--codec", required=True)
    w.add_argument("--study", required=True)
    w.add_argument("--trials", required=True, help="trial[:name],... e.g. 12:fast,37:better")
    w.set_defaults(func=write_presets)
    v = sub.add_parser("validate")
    v.add_argument("--codec", required=True, choices=[c.value for c in Codec])
    v.add_argument("--binary", required=True)
    v.add_argument("--preset-files", required=True)
    v.add_argument("--extra-args", default="")
    v.set_defaults(func=validate)
    args = parser.parse_args()
    if getattr(args, "workers", 1) > 8:
        raise SystemExit("at most 8 workers (project rule)")
    args.func(args)


if __name__ == "__main__":
    main()
